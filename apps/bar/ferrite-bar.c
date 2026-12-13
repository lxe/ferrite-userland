// ferrite-bar: Native fractional-scale Wayland taskbar + system tray for Ferrite OS.
// Uses wp_fractional_scale_v1 + wp_viewporter + zwlr_layer_shell_v1 +
// zwlr_foreign_toplevel_management_v1 for crisp 1:1 physical pixel rendering,
// live window management (click to minimize / restore, middle-click to close),
// and right-side system tray (Dictation, Volume + wheel, Thermal, Settings, Clock).
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <cairo/cairo.h>
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <ifaddrs.h>
#include <linux/input-event-codes.h>
#include <math.h>
#include <net/if.h>
#include <pango/pangocairo.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/inotify.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

#include "fractional-scale-v1-client-protocol.h"
#include "viewporter-client-protocol.h"
#include "wlr-foreign-toplevel-management-unstable-v1-client-protocol.h"
#include "wlr-layer-shell-unstable-v1-client-protocol.h"
#include "xdg-shell-client-protocol.h"
#include "sni_tray.h"

#define BAR_HEIGHT 39
#define MAX_WINDOWS 32
#define MAX_TRAY_ITEMS 10

typedef struct {
    struct zwlr_foreign_toplevel_handle_v1 *handle;
    char title[128];
    char app_id[64];
    bool activated;
    bool minimized;
    bool pending_activated;
    bool pending_minimized;
    double x, y, w, h;
    int32_t rect_x, rect_y, rect_w, rect_h;
    bool rect_sent;
} WindowItem;

typedef enum {
    TRAY_DICTATION = 0,
    TRAY_NETWORK,
    TRAY_BRIGHTNESS,
    TRAY_VOLUME,
    TRAY_SETTINGS,
    TRAY_THERMAL,
    TRAY_GPU_THERMAL,
    TRAY_CLOCK,
} TrayKind;

typedef struct {
    TrayKind kind;
    char text[64];
    double x, y, w, h;
    bool visible;
} TrayItem;

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct wl_pointer *pointer;
static struct zwlr_layer_shell_v1 *layer_shell;
static struct zwlr_foreign_toplevel_manager_v1 *toplevel_mgr;
static struct wp_viewporter *viewporter;
static struct wp_fractional_scale_manager_v1 *frac_mgr;
static struct xdg_wm_base *xdg_wm_base;

static struct wl_surface *surface;
static struct zwlr_layer_surface_v1 *layer_surface;
static struct wp_viewport *viewport;
static struct wp_fractional_scale_v1 *frac_scale;

// Native Wayland DBusMenu popup state
static struct wl_surface *popup_surface;
static struct wp_viewport *popup_viewport;
static struct xdg_surface *popup_xdg_surface;
static struct xdg_popup *popup_xdg_popup;
static bool popup_open = false;
static bool popup_configured = false;
static bool popup_needs_redraw = false;
static uint32_t popup_w = 200;
static uint32_t popup_h = 40;
static double popup_row_y[SNI_MAX_MENU_ITEMS + 1];
static double popup_row_h[SNI_MAX_MENU_ITEMS + 1];
static int popup_row_count = 0;
static int popup_hover_row = -1;
static SniMenu active_menu;

static WindowItem windows[MAX_WINDOWS];
static int n_windows = 0;

static double launcher_x = 0, launcher_y = 0, launcher_w = 0, launcher_h = 0;
static TrayItem tray[MAX_TRAY_ITEMS];
static int n_tray = 0;

static uint32_t logical_w = 0;
static uint32_t logical_h = BAR_HEIGHT;
static uint32_t scale120 = 120;
static struct wl_surface *ptr_surface = NULL;
static double ptr_x = -1, ptr_y = -1;
static uint32_t last_btn_serial = 0;
static bool configured = false;
static bool needs_redraw = false;
static bool running = true;

// Cached telemetry state (refreshed ~1 Hz)
static int cached_vol_pct = -1;
static int saved_unmute_vol = 80;
static bool cached_vol_muted = false;
static int cached_bright_pct = -1;
static bool cached_net_up = false;
static int cached_temp_c = -1;
static int cached_gpu_temp_c = -1;
static int cached_yy_state = 0; // 0=stopped, 1=running, 2=recording, 3=transcribing
static int inotify_fd = -1;
static uint64_t yy_anim_start_ms = 0;
static uint64_t last_anim_frame_ms = 0;
static int last_hover_target = -1;
static uint64_t last_hud_spawn_ms = 0;
static uint64_t last_ddc_bump_ms = 0;

// Hover-dwell state for sleek non-focus-stealing Sound / Brightness gauges
static int hover_tray_kind = -1;
static int hover_anchor_r = 160;
static uint64_t hover_enter_ms = 0;
static bool hover_pop_triggered = false;

static uint64_t now_monotonic_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000ULL + (uint64_t)(ts.tv_nsec / 1000000ULL);
}

static void notify_popover_ipc(const char *msg) {
    const char *rt = getenv("XDG_RUNTIME_DIR");
    int fd = socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0);
    if (fd < 0) return;
    struct sockaddr_un sa;
    memset(&sa, 0, sizeof(sa));
    sa.sun_family = AF_UNIX;
    if (rt && *rt) snprintf(sa.sun_path, sizeof(sa.sun_path), "%s/ferrite-popover.sock", rt);
    else snprintf(sa.sun_path, sizeof(sa.sun_path), "/tmp/ferrite-popover.sock");
    if (connect(fd, (struct sockaddr *)&sa, sizeof(sa)) == 0) {
        (void)write(fd, msg, strlen(msg));
    }
    close(fd);
}

static void spawn_cmd(const char *cmd) {
    pid_t pid = fork();
    if (pid == 0) {
        setsid();
        int fd = open("/dev/null", O_RDWR);
        if (fd >= 0) {
            dup2(fd, 0);
            dup2(fd, 1);
            dup2(fd, 2);
            if (fd > 2) close(fd);
        }
        execl("/bin/sh", "sh", "-c", cmd, (char *)NULL);
        _exit(127);
    }
}

static int create_shm_file(size_t size) {
    char path[64];
    snprintf(path, sizeof(path), "/tmp/ferrite-bar-%d-%u", (int)getpid(), (unsigned)rand());
    int fd = open(path, O_RDWR | O_CREAT | O_EXCL, 0600);
    if (fd < 0) return -1;
    unlink(path);
    if (ftruncate(fd, (off_t)size) < 0) {
        close(fd);
        return -1;
    }
    return fd;
}

static void squircle_path(cairo_t *cr, double x, double y, double w, double h, double r) {
    double p = r * 1.30;
    if (p > w * 0.5) p = w * 0.5;
    if (p > h * 0.5) p = h * 0.5;
    double k = p * 0.16;
    cairo_new_path(cr);
    cairo_move_to(cr, x + p, y);
    cairo_line_to(cr, x + w - p, y);
    cairo_curve_to(cr, x + w - k, y, x + w, y + k, x + w, y + p);
    cairo_line_to(cr, x + w, y + h - p);
    cairo_curve_to(cr, x + w, y + h - k, x + w - k, y + h, x + w - p, y + h);
    cairo_line_to(cr, x + p, y + h);
    cairo_curve_to(cr, x + k, y + h, x, y + h - k, x, y + h - p);
    cairo_line_to(cr, x, y + p);
    cairo_curve_to(cr, x, y + k, x + k, y, x + p, y);
    cairo_close_path(cr);
}

static bool hit_rect(double x, double y, double rx, double ry, double rw, double rh) {
    return rw > 0 && rh > 0 && x >= rx && x <= rx + rw && y >= ry && y <= ry + rh;
}

// ---------------- System Telemetry Probes ----------------

static void read_volume(void) {
    FILE *f = fopen("/proc/asound/mix_volume", "r");
    if (!f) {
        cached_vol_pct = -1;
        return;
    }
    char buf[64] = {0};
    if (fgets(buf, sizeof(buf), f)) {
        int pct = -1;
        char rest[32] = {0};
        if (sscanf(buf, "%d %31s", &pct, rest) >= 1 && pct >= 0 && pct <= 100) {
            cached_vol_pct = pct;
            cached_vol_muted = (strstr(buf, "muted") != NULL || strstr(buf, "off") != NULL || pct == 0);
        }
    }
    fclose(f);
}

static void bump_volume(int delta) {
    if (cached_vol_pct < 0) return;
    int nv = cached_vol_pct + delta;
    if (nv < 0) nv = 0;
    if (nv > 100) nv = 100;
    if (nv > 0) saved_unmute_vol = nv;
    FILE *f = fopen("/proc/asound/mix_volume", "w");
    if (f) {
        fprintf(f, "%d\n", nv);
        fclose(f);
        cached_vol_pct = nv;
        cached_vol_muted = (nv == 0);
        needs_redraw = true;
    }
}

static void toggle_mute_volume(void) {
    if (cached_vol_pct < 0) {
        read_volume();
        if (cached_vol_pct < 0) return;
    }
    int nv;
    if (cached_vol_muted || cached_vol_pct == 0) {
        nv = (saved_unmute_vol > 0 && saved_unmute_vol <= 100) ? saved_unmute_vol : 75;
    } else {
        saved_unmute_vol = cached_vol_pct;
        nv = 0;
    }
    FILE *f = fopen("/proc/asound/mix_volume", "w");
    if (f) {
        fprintf(f, "%d\n", nv);
        fclose(f);
        cached_vol_pct = nv;
        cached_vol_muted = (nv == 0);
        needs_redraw = true;
    }
}

static void read_cpu_temp(void) {
    DIR *d = opendir("/sys/class/hwmon");
    if (!d) {
        cached_temp_c = -1;
        return;
    }
    int best = -1;
    struct dirent *ent;
    while ((ent = readdir(d)) != NULL) {
        if (ent->d_name[0] == '.') continue;
        char p[320], name[64] = {0};
        snprintf(p, sizeof(p), "/sys/class/hwmon/%s/name", ent->d_name);
        FILE *nf = fopen(p, "r");
        if (!nf) continue;
        if (fgets(name, sizeof(name), nf)) {
            name[strcspn(name, "\r\n")] = 0;
        }
        fclose(nf);
        bool is_cpu = (strcmp(name, "coretemp") == 0 || strcmp(name, "k10temp") == 0 ||
                       strcmp(name, "zenpower") == 0);
        if (!is_cpu && best >= 0) continue;
        snprintf(p, sizeof(p), "/sys/class/hwmon/%s/temp1_input", ent->d_name);
        FILE *tf = fopen(p, "r");
        if (!tf) continue;
        long millic = 0;
        if (fscanf(tf, "%ld", &millic) == 1 && millic > 0 && millic < 150000) {
            best = (int)((millic + 500) / 1000);
            if (is_cpu) {
                fclose(tf);
                break;
            }
        }
        fclose(tf);
    }
    closedir(d);
    cached_temp_c = best;
}

// Runtime NVML loader for zero-fork GPU thermal monitoring (with hwmon fallback)
typedef int (*nvml_init_fn)(void);
typedef int (*nvml_shutdown_fn)(void);
typedef int (*nvml_get_handle_fn)(unsigned int, void **);
typedef int (*nvml_get_temp_fn)(void *, unsigned int, unsigned int *);

static bool nvml_probed = false;
static bool nvml_ready = false;
static void *nvml_lib = NULL;
static void *nvml_dev = NULL;
static nvml_get_temp_fn nvml_get_temp = NULL;
static nvml_shutdown_fn nvml_shutdown_cb = NULL;

static void read_gpu_temp(void) {
    if (!nvml_probed) {
        nvml_probed = true;
        nvml_lib = dlopen("libnvidia-ml.so.1", RTLD_LAZY);
        if (nvml_lib) {
            nvml_init_fn init_fn = (nvml_init_fn)dlsym(nvml_lib, "nvmlInit_v2");
            nvml_get_handle_fn handle_fn = (nvml_get_handle_fn)dlsym(nvml_lib, "nvmlDeviceGetHandleByIndex_v2");
            nvml_get_temp = (nvml_get_temp_fn)dlsym(nvml_lib, "nvmlDeviceGetTemperature");
            nvml_shutdown_cb = (nvml_shutdown_fn)dlsym(nvml_lib, "nvmlShutdown");
            if (init_fn && handle_fn && nvml_get_temp && init_fn() == 0 && handle_fn(0, &nvml_dev) == 0) {
                nvml_ready = true;
            }
        }
    }

    if (nvml_ready && nvml_get_temp && nvml_dev) {
        unsigned int t = 0;
        if (nvml_get_temp(nvml_dev, 0 /* NVML_TEMPERATURE_GPU */, &t) == 0 && t > 0 && t < 150) {
            cached_gpu_temp_c = (int)t;
            return;
        }
    }

    // Fallback: DRM / non-NVIDIA GPU hwmon sensors
    int best = -1;
    DIR *d = opendir("/sys/class/hwmon");
    if (d) {
        struct dirent *ent;
        while ((ent = readdir(d)) != NULL) {
            if (ent->d_name[0] == '.') continue;
            char p[320], name[64] = {0};
            snprintf(p, sizeof(p), "/sys/class/hwmon/%s/name", ent->d_name);
            FILE *nf = fopen(p, "r");
            if (!nf) continue;
            if (fgets(name, sizeof(name), nf)) name[strcspn(name, "\r\n")] = 0;
            fclose(nf);
            if (strcmp(name, "amdgpu") != 0 && strcmp(name, "nouveau") != 0 &&
                strcmp(name, "i915") != 0 && strcmp(name, "xe") != 0) continue;
            snprintf(p, sizeof(p), "/sys/class/hwmon/%s/temp1_input", ent->d_name);
            FILE *tf = fopen(p, "r");
            if (!tf) continue;
            long millic = 0;
            if (fscanf(tf, "%ld", &millic) == 1 && millic > 0 && millic < 150000) {
                best = (int)((millic + 500) / 1000);
                fclose(tf);
                break;
            }
            fclose(tf);
        }
        closedir(d);
    }
    cached_gpu_temp_c = best;
}

static void read_dictation_state(void) {
    const char *rt = getenv("XDG_RUNTIME_DIR");
    if (!rt || !*rt) rt = "/tmp";
    char pid_path[256], st_path[256];
    snprintf(pid_path, sizeof(pid_path), "%s/ferrite-yapyap.pid", rt);
    FILE *pf = fopen(pid_path, "r");
    int pid = 0;
    if (pf) {
        if (fscanf(pf, "%d", &pid) != 1) pid = 0;
        fclose(pf);
    }
    if (pid <= 1 || kill(pid, 0) != 0) {
        cached_yy_state = 0;
        return;
    }
    cached_yy_state = 1;
    snprintf(st_path, sizeof(st_path), "%s/yapyap-state-%u.json", rt, (unsigned)getuid());
    FILE *sf = fopen(st_path, "r");
    if (sf) {
        char buf[512] = {0};
        size_t n = fread(buf, 1, sizeof(buf) - 1, sf);
        buf[n] = 0;
        fclose(sf);
        if (strstr(buf, "\"recording\":true")) cached_yy_state = 2;
        else if (strstr(buf, "\"transcribing\":true")) cached_yy_state = 3;
    }
}

static void read_brightness(void) {
    const char *rt = getenv("XDG_RUNTIME_DIR");
    char path[256];
    if (rt && *rt) snprintf(path, sizeof(path), "%s/ferrite-ddc.state", rt);
    else snprintf(path, sizeof(path), "/tmp/ferrite-ddc.state");
    FILE *f = fopen(path, "r");
    if (!f) {
        cached_bright_pct = -1;
        return;
    }
    char line[128];
    int pct = -1;
    while (fgets(line, sizeof(line), f)) {
        if (strncmp(line, "pct=", 4) == 0) {
            int v = atoi(line + 4);
            if (v >= 0 && v <= 100) pct = v;
        }
    }
    fclose(f);
    cached_bright_pct = pct;
}

static void read_network(void) {
    bool up = false;

    // 1. Check /sys/class/net/* (standard Linux sysfs)
    DIR *d = opendir("/sys/class/net");
    if (d) {
        struct dirent *ent;
        while ((ent = readdir(d)) != NULL) {
            const char *name = ent->d_name;
            if (name[0] == '.' || strcmp(name, "lo") == 0) continue;
            if (strncmp(name, "docker", 6) == 0 || strncmp(name, "veth", 4) == 0 ||
                strncmp(name, "br-", 3) == 0 || strncmp(name, "virbr", 5) == 0) continue;
            char p[320], buf[32] = {0};
            bool this_up = false;
            snprintf(p, sizeof(p), "/sys/class/net/%s/operstate", name);
            FILE *of = fopen(p, "r");
            if (of) {
                if (fgets(buf, sizeof(buf), of)) {
                    buf[strcspn(buf, "\r\n")] = 0;
                    if (strcmp(buf, "up") == 0) this_up = true;
                }
                fclose(of);
            }
            if (!this_up) {
                snprintf(p, sizeof(p), "/sys/class/net/%s/carrier", name);
                FILE *cf = fopen(p, "r");
                if (cf) {
                    int c = 0;
                    if (fscanf(cf, "%d", &c) == 1 && c == 1) this_up = true;
                    fclose(cf);
                }
            }
            if (this_up) {
                up = true;
                break;
            }
        }
        closedir(d);
    }

    // 2. Fallback via getifaddrs() (Ferrite OS kernel exposes IPv4 interfaces directly)
    if (!up) {
        struct ifaddrs *ifap = NULL;
        if (getifaddrs(&ifap) == 0 && ifap) {
            for (struct ifaddrs *ifa = ifap; ifa; ifa = ifa->ifa_next) {
                if (!ifa->ifa_name || !ifa->ifa_addr) continue;
                if (strcmp(ifa->ifa_name, "lo") == 0) continue;
                if ((ifa->ifa_flags & IFF_LOOPBACK) != 0) continue;
                if (ifa->ifa_addr->sa_family == AF_INET) {
                    up = true;
                    break;
                }
            }
            freeifaddrs(ifap);
        }
    }

    cached_net_up = up;
}

static void refresh_telemetry(void) {
    read_volume();
    read_brightness();
    read_network();
    read_cpu_temp();
    read_gpu_temp();
    read_dictation_state();
}

// ---------------- Vector Icons (1.5px stroke, matching Ferrite-Icons) ----------------

static void draw_counter_logo(cairo_t *cr, double cx, double cy, double s) {
    // Stylized geometric 04-Counter two-piece isometric F mark
    cairo_save(cr);
    cairo_translate(cr, cx - s * 0.5, cy - s * 0.5);
    double u = s / 16.0;

    // Upper-left L-beam (porcelain)
    cairo_set_source_rgba(cr, 0.933, 0.941, 0.961, 0.94);
    cairo_new_path(cr);
    cairo_move_to(cr, 2.0 * u, 4.6 * u);
    cairo_line_to(cr, 8.0 * u, 1.3 * u);
    cairo_line_to(cr, 10.6 * u, 2.8 * u);
    cairo_line_to(cr, 5.2 * u, 5.8 * u);
    cairo_line_to(cr, 5.2 * u, 13.0 * u);
    cairo_line_to(cr, 2.0 * u, 11.2 * u);
    cairo_close_path(cr);
    cairo_fill(cr);

    // Lower-right counter hook (ember accent)
    cairo_set_source_rgba(cr, 0.922, 0.369, 0.157, 0.95);
    cairo_new_path(cr);
    cairo_move_to(cr, 7.6 * u, 7.4 * u);
    cairo_line_to(cr, 13.8 * u, 4.0 * u);
    cairo_line_to(cr, 13.8 * u, 11.4 * u);
    cairo_line_to(cr, 7.8 * u, 14.8 * u);
    cairo_line_to(cr, 7.8 * u, 11.8 * u);
    cairo_line_to(cr, 11.5 * u, 9.7 * u);
    cairo_line_to(cr, 11.5 * u, 7.6 * u);
    cairo_line_to(cr, 7.6 * u, 9.8 * u);
    cairo_close_path(cr);
    cairo_fill(cr);
    cairo_restore(cr);
}

static void draw_speaker_icon(cairo_t *cr, double x, double cy, int pct, bool muted) {
    cairo_save(cr);
    cairo_new_path(cr);
    cairo_set_line_width(cr, 1.35);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
    bool is_muted = (pct >= 0) && (muted || pct == 0);
    if (is_muted) cairo_set_source_rgba(cr, 0.984, 0.443, 0.522, 0.94);
    else if (pct < 0) cairo_set_source_rgba(cr, 0.557, 0.573, 0.612, 0.62);
    else cairo_set_source_rgba(cr, 0.776, 0.788, 0.816, 0.92);

    cairo_move_to(cr, x + 0.5, cy - 2.2);
    cairo_line_to(cr, x + 3.0, cy - 2.2);
    cairo_line_to(cr, x + 6.0, cy - 4.7);
    cairo_line_to(cr, x + 6.0, cy + 4.7);
    cairo_line_to(cr, x + 3.0, cy + 2.2);
    cairo_line_to(cr, x + 0.5, cy + 2.2);
    cairo_close_path(cr);
    cairo_stroke(cr);

    if (is_muted) {
        cairo_move_to(cr, x + 8.8, cy - 2.3);
        cairo_line_to(cr, x + 13.0, cy + 2.3);
        cairo_move_to(cr, x + 13.0, cy - 2.3);
        cairo_line_to(cr, x + 8.8, cy + 2.3);
        cairo_stroke(cr);
    } else if (pct >= 0) {
        int level = (pct <= 33) ? 1 : (pct <= 66 ? 2 : 3);
        double ax = x + 6.6;
        if (level >= 1) {
            cairo_new_sub_path(cr);
            cairo_arc(cr, ax, cy, 2.5, -0.72, 0.72);
            cairo_stroke(cr);
        }
        if (level >= 2) {
            cairo_new_sub_path(cr);
            cairo_arc(cr, ax, cy, 4.6, -0.76, 0.76);
            cairo_stroke(cr);
        }
        if (level >= 3) {
            cairo_new_sub_path(cr);
            cairo_arc(cr, ax, cy, 6.7, -0.78, 0.78);
            cairo_stroke(cr);
        }
    }
    cairo_restore(cr);
}

static void draw_sun_icon(cairo_t *cr, double cx, double cy, int pct) {
    cairo_save(cr);
    cairo_new_path(cr);
    cairo_set_line_width(cr, 1.35);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);

    if (pct < 0) {
        cairo_set_source_rgba(cr, 0.557, 0.573, 0.612, 0.60);
        cairo_arc(cr, cx, cy, 2.5, 0, 2 * M_PI);
        cairo_stroke(cr);
        for (int i = 0; i < 8; i++) {
            double a = i * (M_PI / 4.0);
            double ca = cos(a), sa = sin(a);
            cairo_move_to(cr, cx + ca * 4.4, cy + sa * 4.4);
            cairo_line_to(cr, cx + ca * 5.6, cy + sa * 5.6);
            cairo_stroke(cr);
        }
        cairo_restore(cr);
        return;
    }

    int level = (pct <= 33) ? 1 : (pct <= 66 ? 2 : 3);
    if (level == 1) {
        // Low brightness: hollow core + short subtle rays
        cairo_set_source_rgba(cr, 0.776, 0.788, 0.816, 0.72);
        cairo_arc(cr, cx, cy, 2.3, 0, 2 * M_PI);
        cairo_stroke(cr);
        for (int i = 0; i < 8; i++) {
            double a = i * (M_PI / 4.0);
            double ca = cos(a), sa = sin(a);
            cairo_move_to(cr, cx + ca * 4.2, cy + sa * 4.2);
            cairo_line_to(cr, cx + ca * 5.0, cy + sa * 5.0);
            cairo_stroke(cr);
        }
    } else if (level == 2) {
        // Medium brightness: half-filled core + medium rays
        cairo_set_source_rgba(cr, 0.776, 0.788, 0.816, 0.88);
        cairo_arc(cr, cx, cy, 2.6, 0, 2 * M_PI);
        cairo_stroke(cr);
        cairo_new_path(cr);
        cairo_arc(cr, cx, cy, 2.5, M_PI * 0.5, M_PI * 1.5);
        cairo_close_path(cr);
        cairo_fill(cr);
        for (int i = 0; i < 8; i++) {
            double a = i * (M_PI / 4.0);
            double ca = cos(a), sa = sin(a);
            cairo_move_to(cr, cx + ca * 4.4, cy + sa * 4.4);
            cairo_line_to(cr, cx + ca * 5.7, cy + sa * 5.7);
            cairo_stroke(cr);
        }
    } else {
        // High brightness: bright solid core + full rays
        cairo_set_source_rgba(cr, 0.88, 0.895, 0.93, 0.96);
        cairo_arc(cr, cx, cy, 2.7, 0, 2 * M_PI);
        cairo_fill_preserve(cr);
        cairo_stroke(cr);
        for (int i = 0; i < 8; i++) {
            double a = i * (M_PI / 4.0);
            double ca = cos(a), sa = sin(a);
            cairo_move_to(cr, cx + ca * 4.5, cy + sa * 4.5);
            cairo_line_to(cr, cx + ca * 6.3, cy + sa * 6.3);
            cairo_stroke(cr);
        }
    }
    cairo_restore(cr);
}

static void draw_network_icon(cairo_t *cr, double cx, double cy, bool up) {
    cairo_save(cr);
    cairo_new_path(cr);
    cairo_set_line_width(cr, 1.35);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
    if (up) cairo_set_source_rgba(cr, 0.776, 0.788, 0.816, 0.92);
    else cairo_set_source_rgba(cr, 0.557, 0.573, 0.612, 0.65);

    // Crisp wired/ethernet topology icon (two linked nodes + bus line)
    cairo_move_to(cr, cx - 5.5, cy + 1.5);
    cairo_line_to(cr, cx + 5.5, cy + 1.5);
    cairo_move_to(cr, cx, cy - 2.0);
    cairo_line_to(cr, cx, cy + 1.5);
    cairo_move_to(cr, cx - 3.6, cy + 1.5);
    cairo_line_to(cr, cx - 3.6, cy + 3.6);
    cairo_move_to(cr, cx + 3.6, cy + 1.5);
    cairo_line_to(cr, cx + 3.6, cy + 3.6);
    cairo_stroke(cr);

    // Top node
    cairo_rectangle(cr, cx - 2.2, cy - 5.6, 4.4, 3.6);
    cairo_stroke(cr);
    // Bottom-left & bottom-right nodes
    cairo_rectangle(cr, cx - 5.4, cy + 3.6, 3.6, 2.8);
    cairo_rectangle(cr, cx + 1.8, cy + 3.6, 3.6, 2.8);
    cairo_stroke(cr);

    // Status dot (top-right corner)
    cairo_new_path(cr);
    if (up) cairo_set_source_rgba(cr, 0.204, 0.827, 0.600, 0.95);
    else cairo_set_source_rgba(cr, 0.984, 0.443, 0.522, 0.90);
    cairo_arc(cr, cx + 5.5, cy - 4.2, 2.0, 0, 2 * M_PI);
    cairo_fill(cr);
    cairo_restore(cr);
}

static void draw_mic_icon(cairo_t *cr, double cx, double cy, int yy_state, double anim_sec) {
    cairo_save(cr);
    cairo_new_path(cr);
    cairo_set_line_width(cr, 1.35);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);

    if (yy_state == 3) {
        // Yellow processing animation: smooth spinning amber arc around the mic + pulsing mic glow
        double pulse = 0.5 + 0.5 * sin(anim_sec * 6.0);
        double start_a = fmod(anim_sec * 7.5, 2.0 * M_PI);
        cairo_save(cr);
        cairo_set_line_width(cr, 1.5);
        cairo_set_source_rgba(cr, 0.984, 0.749, 0.141, 0.20);
        cairo_arc(cr, cx, cy, 8.8, 0, 2.0 * M_PI);
        cairo_stroke(cr);
        cairo_set_source_rgba(cr, 0.984, 0.749, 0.141, 0.96);
        cairo_arc(cr, cx, cy, 8.8, start_a, start_a + 2.1);
        cairo_stroke(cr);
        cairo_restore(cr);
        cairo_set_source_rgba(cr, 0.984, 0.749, 0.141, 0.78 + 0.22 * pulse);
    } else if (yy_state == 2) {
        cairo_set_source_rgba(cr, 0.984, 0.34, 0.42, 1.0);
    } else if (yy_state == 1) {
        cairo_set_source_rgba(cr, 0.776, 0.788, 0.816, 0.92);
    } else {
        cairo_set_source_rgba(cr, 0.557, 0.573, 0.612, 0.58);
    }

    // Capsule (rounded vertical rect)
    double cw = 4.2, ch = 6.8;
    double x0 = cx - cw * 0.5, y0 = cy - 5.4;
    double r = cw * 0.5;
    cairo_new_sub_path(cr);
    cairo_arc(cr, cx, y0 + r, r, M_PI, 2 * M_PI);
    cairo_line_to(cr, x0 + cw, y0 + ch - r);
    cairo_arc(cr, cx, y0 + ch - r, r, 0, M_PI);
    cairo_close_path(cr);
    if (yy_state == 2) {
        cairo_fill_preserve(cr);
    }
    cairo_stroke(cr);

    // Cradle arc + stand
    cairo_new_path(cr);
    cairo_arc(cr, cx, cy - 0.6, 4.3, 0.15, M_PI - 0.15);
    cairo_stroke(cr);
    cairo_move_to(cr, cx, cy + 3.7);
    cairo_line_to(cr, cx, cy + 5.8);
    cairo_move_to(cr, cx - 2.6, cy + 5.8);
    cairo_line_to(cr, cx + 2.6, cy + 5.8);
    cairo_stroke(cr);
    cairo_restore(cr);
}

static void draw_sliders_icon(cairo_t *cr, double cx, double cy) {
    cairo_save(cr);
    cairo_new_path(cr);
    cairo_set_line_width(cr, 1.35);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_source_rgba(cr, 0.776, 0.788, 0.816, 0.92);
    // 3 crisp horizontal slider tracks with knobs
    double ys[3] = { cy - 4.0, cy, cy + 4.0 };
    double kx[3] = { cx - 2.2, cx + 2.4, cx - 0.8 };
    for (int i = 0; i < 3; i++) {
        cairo_move_to(cr, cx - 5.8, ys[i]);
        cairo_line_to(cr, kx[i] - 2.0, ys[i]);
        cairo_move_to(cr, kx[i] + 2.0, ys[i]);
        cairo_line_to(cr, cx + 5.8, ys[i]);
        cairo_stroke(cr);
        cairo_arc(cr, kx[i], ys[i], 1.7, 0, 2 * M_PI);
        cairo_stroke(cr);
    }
    cairo_restore(cr);
}

static double measure_text(PangoLayout *layout, PangoFontDescription *font, const char *s) {
    pango_layout_set_font_description(layout, font);
    pango_layout_set_single_paragraph_mode(layout, TRUE);
    pango_layout_set_width(layout, -1);
    pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_NONE);
    pango_layout_set_text(layout, s, -1);
    int tw = 0, th = 0;
    pango_layout_get_pixel_size(layout, &tw, &th);
    return (double)tw;
}

static void draw_text_ellip(cairo_t *cr, PangoLayout *layout, PangoFontDescription *font,
                            const char *s, double x, double cy, double max_w,
                            double r, double g, double b, double a) {
    pango_layout_set_font_description(layout, font);
    pango_layout_set_single_paragraph_mode(layout, TRUE);
    if (max_w > 0) {
        pango_layout_set_width(layout, (int)(max_w * PANGO_SCALE));
        pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_END);
    } else {
        pango_layout_set_width(layout, -1);
        pango_layout_set_ellipsize(layout, PANGO_ELLIPSIZE_NONE);
    }
    pango_layout_set_text(layout, s, -1);
    int tw = 0, th = 0;
    pango_layout_get_pixel_size(layout, &tw, &th);
    cairo_set_source_rgba(cr, r, g, b, a);
    cairo_move_to(cr, x, cy - th / 2.0);
    pango_cairo_show_layout(cr, layout);
}

// One fixed logical slot per sensor, including the unavailable state.
static const double thermal_width = 72.0;

static void draw_thermal(cairo_t *cr, PangoLayout *layout, PangoFontDescription *font,
                         TrayKind kind, int temp, double x, double y, double height) {
    double cy = y + height * 0.5;
    tray[n_tray++] = (TrayItem){ kind, "", x, y, thermal_width, height, true };
    if (ptr_surface == surface && hit_rect(ptr_x, ptr_y, x, y, thermal_width, height)) {
        squircle_path(cr, x, y, thermal_width, height, 8.0);
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.08);
        cairo_fill(cr);
    }

    cairo_save(cr);
    // Snap straight strokes to physical pixels, including at fractional scale.
    double cx = x + 17.0, center_y = cy, scale = 1.0, dy = 0.0;
    cairo_user_to_device(cr, &cx, &center_y);
    cairo_user_to_device_distance(cr, &scale, &dy);
    int stroke = (int)fmax(1.0, round(1.35 * scale));
    double offset = (stroke & 1) ? 0.5 : 0.0;
    cairo_identity_matrix(cr);
    cairo_translate(cr, floor(cx) + offset, floor(center_y) + offset);
    cairo_set_line_width(cr, stroke);
    double unit = scale * 0.75; // 18 px chip at 4/3 scale, including stroke
    double body = round(5 * unit), core = round(2 * unit);
    double outer = round(8 * unit), pitch = round(3 * unit);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
    if (temp < 0) cairo_set_source_rgb(cr, 0.557, 0.573, 0.612);
    else if (temp >= 85) cairo_set_source_rgb(cr, 1.0, 0.36, 0.38);
    else if (temp >= 70) cairo_set_source_rgb(cr, 0.99, 0.81, 0.22);
    else cairo_set_source_rgb(cr, 0.204, 0.827, 0.600);

    cairo_new_path(cr);
    if (kind == TRAY_THERMAL) {
        // CPU package, die and pins.
        cairo_rectangle(cr, -body, -body, 2 * body, 2 * body);
        cairo_rectangle(cr, -core, -core, 2 * core, 2 * core);
        for (int i = 0; i < 4; ++i) {
            for (int pin = -1; pin <= 1; ++pin) {
                cairo_move_to(cr, pin * pitch, -body);
                cairo_line_to(cr, pin * pitch, -outer);
            }
            cairo_rotate(cr, M_PI / 2);
        }
    } else {
        // Graphics card with a fan, rear bracket and PCIe contacts.
        double left = -round(7 * unit), right = round(9 * unit);
        double edge = round(8 * unit);
        cairo_rectangle(cr, left, -body, right - left, 2 * body);
        cairo_move_to(cr, -right, -edge);
        cairo_line_to(cr, left, -edge);
        cairo_line_to(cr, left, edge);
        cairo_new_sub_path(cr);
        cairo_arc(cr, pitch, 0, pitch, 0, 2 * M_PI);
        for (int i = -1; i <= 1; i += 2) {
            cairo_move_to(cr, -body, i * core);
            cairo_line_to(cr, -pitch, i * core);
        }
        cairo_move_to(cr, -pitch, edge);
        cairo_line_to(cr, pitch, edge);
    }
    cairo_stroke(cr);
    cairo_restore(cr);

    char value[24] = "—°C";
    if (temp >= 0) snprintf(value, sizeof(value), "%d°C", temp);
    double tx = x + thermal_width - 6.0 - measure_text(layout, font, value);
    draw_text_ellip(cr, layout, font, value, tx, cy, 0, 0.82, 0.84, 0.88, 0.98);
}

static const char *window_display_name(const WindowItem *w) {
    if (w->title[0]) return w->title;
    if (w->app_id[0]) return w->app_id;
    return "Window";
}

// ---------------- Render ----------------

static void buffer_release(void *data, struct wl_buffer *buf) {
    (void)data;
    wl_buffer_destroy(buf);
}

static const struct wl_buffer_listener buffer_listener = {
    .release = buffer_release,
};

typedef struct {
    struct wl_buffer *buf;
    void *data;
    size_t size;
    uint32_t phys_w;
    uint32_t phys_h;
    bool busy;
} BarShmSlot;

static BarShmSlot bar_slots[2];

static void bar_slot_release(void *data, struct wl_buffer *buf) {
    (void)buf;
    BarShmSlot *slot = (BarShmSlot *)data;
    if (slot) slot->busy = false;
}

static const struct wl_buffer_listener bar_slot_listener = {
    .release = bar_slot_release,
};

static BarShmSlot *acquire_bar_slot(uint32_t phys_w, uint32_t phys_h, int stride, size_t size) {
    BarShmSlot *slot = NULL;
    for (int i = 0; i < 2; i++) {
        if (!bar_slots[i].busy) {
            slot = &bar_slots[i];
            break;
        }
    }
    if (!slot) slot = &bar_slots[0];
    if (slot->buf && slot->phys_w == phys_w && slot->phys_h == phys_h && slot->size == size) {
        return slot;
    }
    if (slot->buf) { wl_buffer_destroy(slot->buf); slot->buf = NULL; }
    if (slot->data && slot->size > 0) { munmap(slot->data, slot->size); slot->data = NULL; }
    slot->size = 0;
    int fd = create_shm_file(size);
    if (fd < 0) return NULL;
    void *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (data == MAP_FAILED) {
        close(fd);
        return NULL;
    }
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)size);
    struct wl_buffer *buf = wl_shm_pool_create_buffer(
        pool, 0, (int32_t)phys_w, (int32_t)phys_h, stride, WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_buffer_add_listener(buf, &bar_slot_listener, slot);
    slot->buf = buf;
    slot->data = data;
    slot->size = size;
    slot->phys_w = phys_w;
    slot->phys_h = phys_h;
    slot->busy = false;
    return slot;
}

static void render(void) {
    if (!configured || logical_w == 0 || logical_h == 0 || !shm) return;
    needs_redraw = false;

    double scale = (double)scale120 / 120.0;
    uint32_t phys_w = (uint32_t)llround(logical_w * scale);
    uint32_t phys_h = (uint32_t)llround(logical_h * scale);
    if (phys_w == 0 || phys_h == 0) return;

    int stride = (int)phys_w * 4;
    size_t size = (size_t)stride * (size_t)phys_h;
    BarShmSlot *slot = acquire_bar_slot(phys_w, phys_h, stride, size);
    if (!slot) return;
    slot->busy = true;
    struct wl_buffer *buf = slot->buf;
    void *data = slot->data;

    cairo_surface_t *cs = cairo_image_surface_create_for_data(
        (unsigned char *)data, CAIRO_FORMAT_ARGB32, (int)phys_w, (int)phys_h, stride);
    cairo_t *cr = cairo_create(cs);

    cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
    cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, 0.0);
    cairo_paint(cr);
    cairo_set_operator(cr, CAIRO_OPERATOR_OVER);
    cairo_scale(cr, scale, scale);

    static cairo_font_options_t *fopt = NULL;
    static PangoFontDescription *f_win = NULL;
    static PangoFontDescription *f_tray = NULL;
    static PangoFontDescription *f_clock = NULL;
    if (!fopt) {
        fopt = cairo_font_options_create();
        cairo_font_options_set_antialias(fopt, CAIRO_ANTIALIAS_GRAY);
        cairo_font_options_set_hint_style(fopt, CAIRO_HINT_STYLE_SLIGHT);
        cairo_font_options_set_hint_metrics(fopt, CAIRO_HINT_METRICS_ON);
        f_win = pango_font_description_from_string("Inter Medium 9.5");
        f_tray = pango_font_description_from_string("Inter Medium 9.5");
        f_clock = pango_font_description_from_string("Inter SemiBold 9.5");
        // Proportional minutes would move every widget anchored to the clock.
        pango_font_description_set_features_static(f_clock, "tnum=1");
        pango_font_description_set_features_static(f_tray, "tnum=1");
    }
    cairo_set_font_options(cr, fopt);

    PangoLayout *layout = pango_cairo_create_layout(cr);
    pango_cairo_context_set_font_options(pango_layout_get_context(layout), fopt);

    double W = (double)logical_w;
    double H = (double)logical_h;
    double cy = H * 0.5;

    // Bar surface: #101218 (97% opaque) + crisp 1px top hairline
    cairo_set_source_rgba(cr, 0.063, 0.071, 0.094, 0.97);
    cairo_rectangle(cr, 0, 0, W, H);
    cairo_fill(cr);
    cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.065);
    cairo_rectangle(cr, 0, 0, W, 1.0);
    cairo_fill(cr);

    // ---- 1. Left: 04-Counter Launcher Button ----
    launcher_x = 10.0;
    launcher_y = 5.0;
    launcher_w = 32.0;
    launcher_h = H - 10.0;
    bool l_hov = (ptr_surface == surface) && hit_rect(ptr_x, ptr_y, launcher_x, launcher_y, launcher_w, launcher_h);
    if (l_hov) {
        squircle_path(cr, launcher_x, launcher_y, launcher_w, launcher_h, 8.0);
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.09);
        cairo_fill(cr);
    }
    draw_counter_logo(cr, launcher_x + launcher_w * 0.5, cy, 17.0);

    // Vertical divider after launcher
    double div_x = launcher_x + launcher_w + 8.0;
    cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.075);
    cairo_rectangle(cr, div_x, 9.0, 1.0, H - 18.0);
    cairo_fill(cr);

    // ---- 2. Right: System Tray (laid out right-to-left) ----
    n_tray = 0;
    double rx = W - 12.0;
    double py = 5.0;
    double ph = H - 10.0;

    // Clock (re-read /etc/localtime & 24h preference live so Settings timezone/format changes apply immediately)
    static time_t last_tz_mtime = 0;
    static ino_t last_tz_ino = 0;
    struct stat tz_st;
    if (stat("/etc/localtime", &tz_st) == 0) {
        if (tz_st.st_mtime != last_tz_mtime || tz_st.st_ino != last_tz_ino) {
            last_tz_mtime = tz_st.st_mtime;
            last_tz_ino = tz_st.st_ino;
            tzset();
        }
    }
    static bool cached_use_24h = true;
    static time_t last_tc_mtime = 0;
    const char *home = getenv("HOME");
    if (home && home[0]) {
        char tfp[256];
        snprintf(tfp, sizeof(tfp), "%s/.config/ferrite/time.conf", home);
        struct stat tc_st;
        if (stat(tfp, &tc_st) == 0 && tc_st.st_mtime != last_tc_mtime) {
            last_tc_mtime = tc_st.st_mtime;
            FILE *tf = fopen(tfp, "r");
            if (tf) {
                char line[128];
                while (fgets(line, sizeof(line), tf)) {
                    if (strncmp(line, "use_24h=", 8) == 0) {
                        cached_use_24h = (line[8] != '0');
                    }
                }
                fclose(tf);
            }
        }
    }
    bool use_24h = cached_use_24h;
    time_t now = time(NULL);
    struct tm lt;
    localtime_r(&now, &lt);
    char clk[40];
    strftime(clk, sizeof(clk), use_24h ? "%a %b %-d  %H:%M" : "%a %b %-d  %-I:%M %p", &lt);
    double clk_w = measure_text(layout, f_clock, clk) + 16.0;
    rx -= clk_w;
    tray[n_tray++] = (TrayItem){ TRAY_CLOCK, "", rx, py, clk_w, ph, true };
    snprintf(tray[n_tray - 1].text, sizeof(tray[n_tray - 1].text), "%s", clk);
    draw_text_ellip(cr, layout, f_clock, clk, rx + 8.0, cy, 0, 0.933, 0.941, 0.961, 0.95);
    rx -= 6.0;

    rx -= thermal_width;
    draw_thermal(cr, layout, f_tray, TRAY_GPU_THERMAL, cached_gpu_temp_c, rx, py, ph);
    rx -= thermal_width + 4.0;
    draw_thermal(cr, layout, f_tray, TRAY_THERMAL, cached_temp_c, rx, py, ph);
    rx -= 6.0;

    // Settings icon button (positioned to the left of the temperature monitors)
    double set_w = 30.0;
    rx -= set_w;
    bool s_hov = (ptr_surface == surface) && hit_rect(ptr_x, ptr_y, rx, py, set_w, ph);
    tray[n_tray++] = (TrayItem){ TRAY_SETTINGS, "", rx, py, set_w, ph, true };
    if (s_hov) {
        squircle_path(cr, rx, py, set_w, ph, 8.0);
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.09);
        cairo_fill(cr);
    }
    draw_sliders_icon(cr, rx + set_w * 0.5, cy);
    rx -= 4.0;

    // Volume pill (fixed-size icon with distinct mute/low/mid/high levels + scroll wheel + Sound popover)
    {
        double vw = 30.0;
        rx -= vw;
        bool v_hov = (ptr_surface == surface) && hit_rect(ptr_x, ptr_y, rx, py, vw, ph);
        tray[n_tray++] = (TrayItem){ TRAY_VOLUME, "", rx, py, vw, ph, true };
        if (v_hov) {
            squircle_path(cr, rx, py, vw, ph, 8.0);
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.08);
            cairo_fill(cr);
        }
        draw_speaker_icon(cr, rx + 8.0, cy, cached_vol_pct, cached_vol_muted);
        rx -= 4.0;
    }

    // Display Brightness pill (fixed-size icon with distinct low/mid/high sun levels + scroll wheel + Brightness popover)
    {
        double bw = 30.0;
        rx -= bw;
        bool b_hov = (ptr_surface == surface) && hit_rect(ptr_x, ptr_y, rx, py, bw, ph);
        tray[n_tray++] = (TrayItem){ TRAY_BRIGHTNESS, "", rx, py, bw, ph, true };
        if (b_hov) {
            squircle_path(cr, rx, py, bw, ph, 8.0);
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.08);
            cairo_fill(cr);
        }
        draw_sun_icon(cr, rx + bw * 0.5, cy, cached_bright_pct);
        rx -= 4.0;
    }

    // Network pill (always visible; live carrier status dot + Network popover)
    {
        double nw = 30.0;
        rx -= nw;
        bool n_hov = (ptr_surface == surface) && hit_rect(ptr_x, ptr_y, rx, py, nw, ph);
        tray[n_tray++] = (TrayItem){ TRAY_NETWORK, "", rx, py, nw, ph, true };
        if (n_hov) {
            squircle_path(cr, rx, py, nw, ph, 8.0);
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.08);
            cairo_fill(cr);
        }
        draw_network_icon(cr, rx + nw * 0.5, cy, cached_net_up);
        rx -= 4.0;
    }

    // Microphone / YapYap Dictation pill (fixed-size icon: idle=neutral, recording=red, processing=animated yellow)
    {
        double dw = 30.0;
        rx -= dw;
        bool d_hov = (ptr_surface == surface) && hit_rect(ptr_x, ptr_y, rx, py, dw, ph);
        tray[n_tray++] = (TrayItem){ TRAY_DICTATION, "", rx, py, dw, ph, true };
        double anim_sec = 0.0;
        if (cached_yy_state == 3) {
            uint64_t now_ms = now_monotonic_ms();
            if (yy_anim_start_ms == 0) yy_anim_start_ms = now_ms;
            anim_sec = (double)(now_ms - yy_anim_start_ms) / 1000.0;
        } else {
            yy_anim_start_ms = 0;
        }
        if (cached_yy_state == 2 || cached_yy_state == 3 || d_hov) {
            squircle_path(cr, rx, py, dw, ph, 8.0);
            if (cached_yy_state == 2) {
                cairo_set_source_rgba(cr, 0.957, 0.247, 0.369, 0.20);
            } else if (cached_yy_state == 3) {
                double pulse = 0.5 + 0.5 * sin(anim_sec * 6.0);
                cairo_set_source_rgba(cr, 0.984, 0.749, 0.141, 0.10 + 0.10 * pulse);
            } else {
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.08);
            }
            cairo_fill(cr);
        }
        draw_mic_icon(cr, rx + dw * 0.5, cy, cached_yy_state, anim_sec);
        rx -= 4.0;
    }

    // ---- 2b. StatusNotifierItem (SNI) App Tray Icons ----
    int n_sni = sni_tray_count();
    int visible_sni = 0;
    for (int i = 0; i < n_sni; i++) {
        SniItem *it = sni_tray_item(i);
        it->w = 0;
        if (sni_tray_item_visible(it)) visible_sni++;
    }
    if (visible_sni > 0) {
        // Subtle separator between SNI app icons and system telemetry pills
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.075);
        cairo_rectangle(cr, rx - 1.0, 10.0, 1.0, H - 20.0);
        cairo_fill(cr);
        rx -= 7.0;

        int icon_phys_px = (int)llround(18.0 * scale);
        if (icon_phys_px < 16) icon_phys_px = 16;

        for (int i = n_sni - 1; i >= 0; i--) {
            SniItem *it = sni_tray_item(i);
            if (!sni_tray_item_visible(it)) continue;
            double sw = 28.0;
            if (rx - sw < div_x + 80.0) break;
            rx -= sw;
            it->x = rx;
            it->y = py;
            it->w = sw;
            it->h = ph;

            bool hov = (ptr_surface == surface) && hit_rect(ptr_x, ptr_y, it->x, it->y, it->w, it->h);
            if (hov) {
                squircle_path(cr, it->x, it->y, it->w, it->h, 8.0);
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.09);
                cairo_fill(cr);
            }

            cairo_surface_t *icon = sni_tray_resolve_icon(it, icon_phys_px);
            if (icon) {
                double ic_x = it->x + (it->w - 18.0) * 0.5;
                double ic_y = cy - 9.0;
                cairo_save(cr);
                cairo_translate(cr, ic_x, ic_y);
                cairo_scale(cr, 18.0 / (double)icon_phys_px, 18.0 / (double)icon_phys_px);
                cairo_set_source_surface(cr, icon, 0, 0);
                cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_BEST);
                cairo_paint(cr);
                cairo_restore(cr);
            } else {
                // Crisp fallback monogram pill when an app hasn't supplied an icon yet
                squircle_path(cr, it->x + 5.0, cy - 9.0, 18.0, 18.0, 5.0);
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.11);
                cairo_fill(cr);
                char mono[2] = { '?', '\0' };
                const char *src = it->title[0] ? it->title : (it->id[0] ? it->id : "A");
                mono[0] = (char)((src[0] >= 'a' && src[0] <= 'z') ? (src[0] - 32) : src[0]);
                double mw = measure_text(layout, f_clock, mono);
                draw_text_ellip(cr, layout, f_clock, mono,
                                it->x + (it->w - mw) * 0.5, cy, 0,
                                0.933, 0.941, 0.961, 0.92);
            }

            if (strcasecmp(it->status, "NeedsAttention") == 0) {
                cairo_set_source_rgba(cr, 0.922, 0.369, 0.157, 1.0);
                cairo_arc(cr, it->x + it->w - 6.0, it->y + it->h - 6.0, 2.5, 0, 2 * M_PI);
                cairo_fill(cr);
            }
            rx -= 2.0;
        }
        rx -= 4.0;
    }

    // Subtle divider before tray
    cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.075);
    cairo_rectangle(cr, rx - 2.0, 9.0, 1.0, H - 18.0);
    cairo_fill(cr);
    double task_max_x = rx - 10.0;

    // ---- 3. Center-Left: Live Taskbar (Open & Minimized Windows) ----
    double tx = div_x + 10.0;
    double avail = task_max_x - tx;
    if (n_windows > 0 && avail > 40.0) {
        double gap = 6.0;
        double item_w = (avail - gap * (n_windows - 1)) / (double)n_windows;
        if (item_w > 190.0) item_w = 190.0;
        if (item_w < 64.0) item_w = 64.0;

        for (int i = 0; i < n_windows; i++) {
            WindowItem *win = &windows[i];
            if (tx + item_w > task_max_x + 1.0) {
                win->w = 0;
                continue;
            }
            win->x = tx;
            win->y = py;
            win->w = item_w;
            win->h = ph;
            int32_t pill_x = (int32_t)llround(win->x);
            int32_t pill_y = (int32_t)llround(win->y);
            int32_t pill_w = (int32_t)llround(win->w);
            int32_t pill_h = (int32_t)llround(win->h);
            if (win->handle && surface && pill_w > 0 && pill_h > 0 &&
                (!win->rect_sent || win->rect_x != pill_x || win->rect_y != pill_y ||
                 win->rect_w != pill_w || win->rect_h != pill_h)) {
                zwlr_foreign_toplevel_handle_v1_set_rectangle(
                    win->handle, surface, pill_x, pill_y, pill_w, pill_h);
                win->rect_x = pill_x;
                win->rect_y = pill_y;
                win->rect_w = pill_w;
                win->rect_h = pill_h;
                win->rect_sent = true;
            }
            bool hov = (ptr_surface == surface) && hit_rect(ptr_x, ptr_y, win->x, win->y, win->w, win->h);

            squircle_path(cr, win->x + 0.5, win->y + 0.5, win->w - 1.0, win->h - 1.0, 8.0);
            if (win->activated) {
                cairo_set_source_rgba(cr, 0.145, 0.161, 0.204, 1.0);
                cairo_fill_preserve(cr);
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, hov ? 0.20 : 0.13);
                cairo_set_line_width(cr, 1.0);
                cairo_stroke(cr);
            } else if (win->minimized) {
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, hov ? 0.06 : 0.02);
                cairo_fill_preserve(cr);
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, hov ? 0.12 : 0.055);
                cairo_set_line_width(cr, 1.0);
                cairo_stroke(cr);
            } else {
                cairo_set_source_rgba(cr, 0.102, 0.114, 0.145, hov ? 1.0 : 0.85);
                cairo_fill_preserve(cr);
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, hov ? 0.14 : 0.07);
                cairo_set_line_width(cr, 1.0);
                cairo_stroke(cr);
            }

            // Application icon on left inside pill (with subtle dot fallback if unresolved)
            int app_icon_phys = (int)llround(16.0 * scale);
            if (app_icon_phys < 16) app_icon_phys = 16;
            cairo_surface_t *app_icon = sni_resolve_app_icon(win->app_id, app_icon_phys);
            double text_x = win->x + 20.0;
            double text_w = win->w - 28.0;
            if (app_icon) {
                cairo_save(cr);
                cairo_translate(cr, win->x + 8.0, cy - 8.0);
                cairo_scale(cr, 16.0 / (double)app_icon_phys, 16.0 / (double)app_icon_phys);
                cairo_set_source_surface(cr, app_icon, 0, 0);
                cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_BEST);
                if (win->minimized) {
                    cairo_paint_with_alpha(cr, 0.50);
                } else {
                    cairo_paint(cr);
                }
                cairo_restore(cr);
                text_x = win->x + 30.0;
                text_w = win->w - 38.0;
            } else if (win->activated) {
                cairo_set_source_rgba(cr, 0.933, 0.941, 0.961, 0.95);
                cairo_arc(cr, win->x + 11.0, cy, 2.5, 0, 2 * M_PI);
                cairo_fill(cr);
            } else if (win->minimized) {
                cairo_set_source_rgba(cr, 0.557, 0.573, 0.612, 0.70);
                cairo_set_line_width(cr, 1.2);
                cairo_arc(cr, win->x + 11.0, cy, 2.4, 0, 2 * M_PI);
                cairo_stroke(cr);
            } else {
                cairo_set_source_rgba(cr, 0.557, 0.573, 0.612, 0.65);
                cairo_arc(cr, win->x + 11.0, cy, 2.2, 0, 2 * M_PI);
                cairo_fill(cr);
            }

            double tr = win->activated ? 0.933 : (win->minimized ? 0.557 : 0.776);
            double tg = win->activated ? 0.941 : (win->minimized ? 0.573 : 0.788);
            double tb = win->activated ? 0.961 : (win->minimized ? 0.612 : 0.816);
            draw_text_ellip(cr, layout, f_win, window_display_name(win),
                            text_x, cy, text_w, tr, tg, tb, 1.0);

            tx += item_w + gap;
        }
    }

    g_object_unref(layout);
    cairo_destroy(cr);
    cairo_surface_destroy(cs);

    if (viewport) {
        wp_viewport_set_source(viewport, wl_fixed_from_int(0), wl_fixed_from_int(0),
                               wl_fixed_from_int((int)phys_w), wl_fixed_from_int((int)phys_h));
        wp_viewport_set_destination(viewport, (int32_t)logical_w, (int32_t)logical_h);
    }
    wl_surface_attach(surface, buf, 0, 0);
    wl_surface_damage_buffer(surface, 0, 0, (int32_t)phys_w, (int32_t)phys_h);
    wl_surface_commit(surface);
}

// ---------------- Foreign Toplevel Management ----------------

static WindowItem *find_window(struct zwlr_foreign_toplevel_handle_v1 *h) {
    for (int i = 0; i < n_windows; i++) {
        if (windows[i].handle == h) return &windows[i];
    }
    return NULL;
}

static void tl_title(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, const char *title) {
    (void)data;
    WindowItem *w = find_window(h);
    if (w && title) snprintf(w->title, sizeof(w->title), "%s", title);
}

static void tl_app_id(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, const char *app_id) {
    (void)data;
    WindowItem *w = find_window(h);
    if (w && app_id) snprintf(w->app_id, sizeof(w->app_id), "%s", app_id);
}

static void tl_output_enter(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_output *o) {
    (void)d; (void)h; (void)o;
}

static void tl_output_leave(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_output *o) {
    (void)d; (void)h; (void)o;
}

static void tl_state(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_array *states) {
    (void)data;
    WindowItem *w = find_window(h);
    if (!w) return;
    w->pending_activated = false;
    w->pending_minimized = false;
    uint32_t *st;
    wl_array_for_each(st, states) {
        if (*st == ZWLR_FOREIGN_TOPLEVEL_HANDLE_V1_STATE_ACTIVATED) w->pending_activated = true;
        if (*st == ZWLR_FOREIGN_TOPLEVEL_HANDLE_V1_STATE_MINIMIZED) w->pending_minimized = true;
    }
}

static void tl_done(void *data, struct zwlr_foreign_toplevel_handle_v1 *h) {
    (void)data;
    WindowItem *w = find_window(h);
    if (w) {
        w->activated = w->pending_activated;
        w->minimized = w->pending_minimized;
        needs_redraw = true;
    }
}

static void tl_closed(void *data, struct zwlr_foreign_toplevel_handle_v1 *h) {
    (void)data;
    for (int i = 0; i < n_windows; i++) {
        if (windows[i].handle == h) {
            zwlr_foreign_toplevel_handle_v1_destroy(h);
            for (int j = i; j + 1 < n_windows; j++) windows[j] = windows[j + 1];
            n_windows--;
            needs_redraw = true;
            return;
        }
    }
    zwlr_foreign_toplevel_handle_v1_destroy(h);
}

static void tl_parent(void *d, struct zwlr_foreign_toplevel_handle_v1 *h,
                      struct zwlr_foreign_toplevel_handle_v1 *p) {
    (void)d; (void)h; (void)p;
}

static const struct zwlr_foreign_toplevel_handle_v1_listener tl_listener = {
    .title = tl_title,
    .app_id = tl_app_id,
    .output_enter = tl_output_enter,
    .output_leave = tl_output_leave,
    .state = tl_state,
    .done = tl_done,
    .closed = tl_closed,
    .parent = tl_parent,
};

static void mgr_toplevel(void *data, struct zwlr_foreign_toplevel_manager_v1 *mgr,
                         struct zwlr_foreign_toplevel_handle_v1 *h) {
    (void)data; (void)mgr;
    if (n_windows >= MAX_WINDOWS) {
        zwlr_foreign_toplevel_handle_v1_destroy(h);
        return;
    }
    WindowItem *w = &windows[n_windows++];
    memset(w, 0, sizeof(*w));
    w->handle = h;
    zwlr_foreign_toplevel_handle_v1_add_listener(h, &tl_listener, NULL);
}

static void mgr_finished(void *data, struct zwlr_foreign_toplevel_manager_v1 *mgr) {
    (void)data; (void)mgr;
}

static const struct zwlr_foreign_toplevel_manager_v1_listener mgr_listener = {
    .toplevel = mgr_toplevel,
    .finished = mgr_finished,
};

// ---------------- Native Wayland DBusMenu Popup ----------------

static void popup_close(void) {
    if (ptr_surface == popup_surface) {
        ptr_surface = NULL;
        ptr_x = -1;
        ptr_y = -1;
    }
    if (popup_xdg_popup) { xdg_popup_destroy(popup_xdg_popup); popup_xdg_popup = NULL; }
    if (popup_xdg_surface) { xdg_surface_destroy(popup_xdg_surface); popup_xdg_surface = NULL; }
    if (popup_viewport) { wp_viewport_destroy(popup_viewport); popup_viewport = NULL; }
    if (popup_surface) { wl_surface_destroy(popup_surface); popup_surface = NULL; }
    popup_open = false;
    popup_configured = false;
    popup_needs_redraw = false;
    popup_hover_row = -1;
    popup_row_count = 0;
}

static void popup_render(void) {
    if (!popup_open || !popup_configured || !popup_surface || !shm || popup_w == 0 || popup_h == 0) return;
    popup_needs_redraw = false;

    double scale = (double)scale120 / 120.0;
    uint32_t phys_w = (uint32_t)llround(popup_w * scale);
    uint32_t phys_h = (uint32_t)llround(popup_h * scale);
    if (phys_w == 0 || phys_h == 0) return;

    int stride = (int)phys_w * 4;
    size_t size = (size_t)stride * (size_t)phys_h;
    int fd = create_shm_file(size);
    if (fd < 0) return;

    void *data = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (data == MAP_FAILED) { close(fd); return; }

    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)size);
    struct wl_buffer *buf = wl_shm_pool_create_buffer(
        pool, 0, (int32_t)phys_w, (int32_t)phys_h, stride, WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_buffer_add_listener(buf, &buffer_listener, NULL);

    cairo_surface_t *cs = cairo_image_surface_create_for_data(
        (unsigned char *)data, CAIRO_FORMAT_ARGB32, (int)phys_w, (int)phys_h, stride);
    cairo_t *cr = cairo_create(cs);

    cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
    cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, 0.0);
    cairo_paint(cr);
    cairo_set_operator(cr, CAIRO_OPERATOR_OVER);
    cairo_scale(cr, scale, scale);

    cairo_font_options_t *fopt = cairo_font_options_create();
    cairo_font_options_set_antialias(fopt, CAIRO_ANTIALIAS_GRAY);
    cairo_font_options_set_hint_style(fopt, CAIRO_HINT_STYLE_SLIGHT);
    cairo_font_options_set_hint_metrics(fopt, CAIRO_HINT_METRICS_ON);
    cairo_set_font_options(cr, fopt);

    PangoLayout *layout = pango_cairo_create_layout(cr);
    pango_cairo_context_set_font_options(pango_layout_get_context(layout), fopt);
    PangoFontDescription *f_item = pango_font_description_from_string("Inter Medium 9.5");
    PangoFontDescription *f_hdr = pango_font_description_from_string("Inter SemiBold 9");

    double W = (double)popup_w;
    double H = (double)popup_h;

    // Obsidian squircle surface + crisp 1px border (clip contents strictly inside popup bounds)
    squircle_path(cr, 0.5, 0.5, W - 1.0, H - 1.0, 10.0);
    cairo_set_source_rgba(cr, 0.078, 0.090, 0.122, 0.98);
    cairo_fill_preserve(cr);
    cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.11);
    cairo_set_line_width(cr, 1.0);
    cairo_stroke(cr);

    cairo_save(cr);
    squircle_path(cr, 1.0, 1.0, W - 2.0, H - 2.0, 9.5);
    cairo_clip(cr);

    bool has_back = (active_menu.stack_depth > 0);
    double y = 6.0;
    popup_row_count = 0;

    if (has_back) {
        int ridx = popup_row_count++;
        popup_row_y[ridx] = y;
        popup_row_h[ridx] = 28.0;
        if (popup_hover_row == ridx) {
            squircle_path(cr, 6.0, y + 1.0, W - 12.0, 26.0, 6.0);
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.09);
            cairo_fill(cr);
        }
        draw_text_ellip(cr, layout, f_hdr, "‹  Back", 14.0, y + 14.0, W - 28.0,
                        0.776, 0.788, 0.816, 0.92);
        y += 28.0;
        // Separator below Back row
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.08);
        cairo_rectangle(cr, 10.0, y + 4.0, W - 20.0, 1.0);
        cairo_fill(cr);
        y += 9.0;
    }

    for (int i = 0; i < active_menu.count; i++) {
        const SniMenuItem *mi = &active_menu.items[i];
        int ridx = popup_row_count++;
        popup_row_y[ridx] = y;
        if (mi->is_separator) {
            popup_row_h[ridx] = 9.0;
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.08);
            cairo_rectangle(cr, 10.0, y + 4.0, W - 20.0, 1.0);
            cairo_fill(cr);
            y += 9.0;
            continue;
        }
        popup_row_h[ridx] = 28.0;
        if (mi->enabled && popup_hover_row == ridx) {
            squircle_path(cr, 6.0, y + 1.0, W - 12.0, 26.0, 6.0);
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.10);
            cairo_fill(cr);
        }

        double row_cy = y + 14.0;
        double text_x = 14.0;
        if (mi->toggle_type == 1) {
            // Checkmark indicator
            if (mi->toggle_state == 1) {
                cairo_set_source_rgba(cr, 0.922, 0.369, 0.157, 1.0);
                cairo_set_line_width(cr, 1.6);
                cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
                cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
                cairo_move_to(cr, 13.0, row_cy);
                cairo_line_to(cr, 15.8, row_cy + 2.8);
                cairo_line_to(cr, 20.8, row_cy - 3.0);
                cairo_stroke(cr);
            }
            text_x = 26.0;
        } else if (mi->toggle_type == 2) {
            // Radio dot indicator
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.25);
            cairo_set_line_width(cr, 1.2);
            cairo_arc(cr, 16.5, row_cy, 4.0, 0, 2 * M_PI);
            cairo_stroke(cr);
            if (mi->toggle_state == 1) {
                cairo_set_source_rgba(cr, 0.922, 0.369, 0.157, 1.0);
                cairo_arc(cr, 16.5, row_cy, 2.2, 0, 2 * M_PI);
                cairo_fill(cr);
            }
            text_x = 26.0;
        }

        double max_w = W - text_x - (mi->has_submenu ? 24.0 : 14.0);
        double alpha = mi->enabled ? 0.94 : 0.38;
        draw_text_ellip(cr, layout, f_item, mi->label, text_x, row_cy, max_w,
                        0.933, 0.941, 0.961, alpha);

        if (mi->has_submenu) {
            draw_text_ellip(cr, layout, f_item, "›", W - 18.0, row_cy, 0,
                            0.776, 0.788, 0.816, mi->enabled ? 0.80 : 0.35);
        }
        y += 28.0;
    }

    cairo_restore(cr);

    pango_font_description_free(f_item);
    pango_font_description_free(f_hdr);
    g_object_unref(layout);
    cairo_font_options_destroy(fopt);
    cairo_destroy(cr);
    cairo_surface_destroy(cs);
    munmap(data, size);

    if (popup_viewport) {
        wp_viewport_set_source(popup_viewport, wl_fixed_from_int(0), wl_fixed_from_int(0),
                               wl_fixed_from_int((int)phys_w), wl_fixed_from_int((int)phys_h));
        wp_viewport_set_destination(popup_viewport, (int32_t)popup_w, (int32_t)popup_h);
    }
    wl_surface_attach(popup_surface, buf, 0, 0);
    wl_surface_damage_buffer(popup_surface, 0, 0, (int32_t)phys_w, (int32_t)phys_h);
    wl_surface_commit(popup_surface);
}

static void popup_xdg_surface_configure(void *data, struct xdg_surface *xs, uint32_t serial) {
    (void)data;
    xdg_surface_ack_configure(xs, serial);
    popup_configured = true;
    popup_needs_redraw = true;
    popup_render();
}

static const struct xdg_surface_listener popup_xdg_surface_listener = {
    .configure = popup_xdg_surface_configure,
};

static void popup_xdg_configure(void *data, struct xdg_popup *xp,
                                int32_t x, int32_t y, int32_t w, int32_t h) {
    (void)data; (void)xp; (void)x; (void)y;
    if (w > 0) popup_w = (uint32_t)w;
    if (h > 0) popup_h = (uint32_t)h;
}

static void popup_xdg_done(void *data, struct xdg_popup *xp) {
    (void)data; (void)xp;
    popup_close();
}

static void popup_xdg_repositioned(void *data, struct xdg_popup *xp, uint32_t token) {
    (void)data; (void)xp; (void)token;
}

static const struct xdg_popup_listener popup_xdg_popup_listener = {
    .configure = popup_xdg_configure,
    .popup_done = popup_xdg_done,
    .repositioned = popup_xdg_repositioned,
};

static void on_sni_change(void) {
    needs_redraw = true;
}

static void on_sni_menu_ready(const SniMenu *menu) {
    if (!menu || !xdg_wm_base || !compositor || !layer_surface) return;
    popup_close();
    active_menu = *menu;

    // Compute exact popup dimensions using an offscreen measurement surface
    cairo_surface_t *tmp = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 1, 1);
    cairo_t *tcr = cairo_create(tmp);
    PangoLayout *layout = pango_cairo_create_layout(tcr);
    PangoFontDescription *f_item = pango_font_description_from_string("Inter Medium 9.5");

    double max_w = 152.0;
    double total_h = 12.0;
    if (active_menu.stack_depth > 0) {
        total_h += 28.0 + 9.0;
    }
    for (int i = 0; i < active_menu.count; i++) {
        const SniMenuItem *mi = &active_menu.items[i];
        if (mi->is_separator) {
            total_h += 9.0;
            continue;
        }
        total_h += 28.0;
        double lw = measure_text(layout, f_item, mi->label);
        double extra = 28.0 + (mi->toggle_type ? 14.0 : 0.0) + (mi->has_submenu ? 16.0 : 0.0);
        if (lw + extra > max_w) max_w = lw + extra;
    }

    pango_font_description_free(f_item);
    g_object_unref(layout);
    cairo_destroy(tcr);
    cairo_surface_destroy(tmp);

    if (max_w > 360.0) max_w = 360.0;
    if (total_h > 480.0) total_h = 480.0;
    popup_w = (uint32_t)ceil(max_w);
    popup_h = (uint32_t)ceil(total_h);

    popup_surface = wl_compositor_create_surface(compositor);
    if (!popup_surface) return;
    if (viewporter) popup_viewport = wp_viewporter_get_viewport(viewporter, popup_surface);

    popup_xdg_surface = xdg_wm_base_get_xdg_surface(xdg_wm_base, popup_surface);
    xdg_surface_add_listener(popup_xdg_surface, &popup_xdg_surface_listener, NULL);

    struct xdg_positioner *pos = xdg_wm_base_create_positioner(xdg_wm_base);
    int32_t ax = (int32_t)llround(active_menu.anchor_x) - 14;
    if (ax < 0) ax = 0;
    xdg_positioner_set_size(pos, (int32_t)popup_w, (int32_t)popup_h);
    xdg_positioner_set_anchor_rect(pos, ax, 0, 28, (int32_t)logical_h);
    xdg_positioner_set_anchor(pos, XDG_POSITIONER_ANCHOR_TOP);
    xdg_positioner_set_gravity(pos, XDG_POSITIONER_GRAVITY_TOP);
    xdg_positioner_set_offset(pos, 0, -6);
    xdg_positioner_set_constraint_adjustment(
        pos,
        XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_SLIDE_X |
        XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_FLIP_Y |
        XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_RESIZE_Y);

    popup_xdg_popup = xdg_surface_get_popup(popup_xdg_surface, NULL, pos);
    xdg_positioner_destroy(pos);
    xdg_popup_add_listener(popup_xdg_popup, &popup_xdg_popup_listener, NULL);
    zwlr_layer_surface_v1_get_popup(layer_surface, popup_xdg_popup);
    if (seat && last_btn_serial) {
        xdg_popup_grab(popup_xdg_popup, seat, last_btn_serial);
    }

    popup_open = true;
    popup_configured = false;
    popup_needs_redraw = true;
    popup_hover_row = -1;
    wl_surface_commit(popup_surface);
    wl_display_flush(display);
}

static void xdg_wm_ping(void *data, struct xdg_wm_base *wm, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(wm, serial);
}

static const struct xdg_wm_base_listener xdg_wm_listener = {
    .ping = xdg_wm_ping,
};

// ---------------- Wayland Pointer, Layer & Registry ----------------

static int find_popup_row_at(double y) {
    for (int i = 0; i < popup_row_count; i++) {
        if (y >= popup_row_y[i] && y < popup_row_y[i] + popup_row_h[i]) return i;
    }
    return -1;
}

static void update_bar_hover_tracking(void) {
    int found = -1;
    int ar = 160;
    if (ptr_surface == surface) {
        for (int i = 0; i < n_tray; i++) {
            if ((tray[i].kind == TRAY_VOLUME || tray[i].kind == TRAY_BRIGHTNESS) &&
                hit_rect(ptr_x, ptr_y, tray[i].x, tray[i].y, tray[i].w, tray[i].h)) {
                found = (int)tray[i].kind;
                ar = (int)llround((double)logical_w - (tray[i].x + tray[i].w * 0.5));
                if (ar < 12) ar = 12;
                break;
            }
        }
    }
    if (found != hover_tray_kind) {
        if (hover_tray_kind >= 0 && found < 0 && hover_pop_triggered) {
            notify_popover_ipc("bar-leave");
        }
        hover_tray_kind = found;
        hover_anchor_r = ar;
        hover_enter_ms = (found >= 0) ? now_monotonic_ms() : 0;
        hover_pop_triggered = false;
        if (found >= 0) {
            notify_popover_ipc("bar-enter");
        }
    } else if (found >= 0) {
        hover_anchor_r = ar;
    }
}

static void ptr_enter(void *data, struct wl_pointer *p, uint32_t serial,
                      struct wl_surface *s, wl_fixed_t sx, wl_fixed_t sy) {
    (void)data; (void)p; (void)serial;
    ptr_surface = s;
    ptr_x = wl_fixed_to_double(sx);
    ptr_y = wl_fixed_to_double(sy);
    if (s == popup_surface) {
        popup_hover_row = find_popup_row_at(ptr_y);
        popup_needs_redraw = true;
    } else {
        update_bar_hover_tracking();
        needs_redraw = true;
    }
}

static void ptr_leave(void *data, struct wl_pointer *p, uint32_t serial, struct wl_surface *s) {
    (void)data; (void)p; (void)serial;
    if (ptr_surface == s) {
        ptr_surface = NULL;
        ptr_x = -1;
        ptr_y = -1;
    }
    if (s == popup_surface) {
        popup_hover_row = -1;
        popup_needs_redraw = true;
    } else {
        update_bar_hover_tracking();
        needs_redraw = true;
    }
}

static int compute_bar_hover_target(void) {
    if (ptr_surface != surface) return -1;
    if (hit_rect(ptr_x, ptr_y, launcher_x, launcher_y, launcher_w, launcher_h)) return 1;
    for (int i = 0; i < n_windows; i++) {
        if (hit_rect(ptr_x, ptr_y, windows[i].x, windows[i].y, windows[i].w, windows[i].h)) return 100 + i;
    }
    int n_sni = sni_tray_count();
    for (int i = 0; i < n_sni; i++) {
        SniItem *it = sni_tray_item(i);
        if (it && hit_rect(ptr_x, ptr_y, it->x, it->y, it->w, it->h)) return 500 + i;
    }
    for (int i = 0; i < n_tray; i++) {
        if (hit_rect(ptr_x, ptr_y, tray[i].x, tray[i].y, tray[i].w, tray[i].h)) return 1000 + i;
    }
    return 0;
}

static void ptr_motion(void *data, struct wl_pointer *p, uint32_t time, wl_fixed_t sx, wl_fixed_t sy) {
    (void)data; (void)p; (void)time;
    ptr_x = wl_fixed_to_double(sx);
    ptr_y = wl_fixed_to_double(sy);
    if (ptr_surface == popup_surface) {
        int r = find_popup_row_at(ptr_y);
        if (r != popup_hover_row) {
            popup_hover_row = r;
            popup_needs_redraw = true;
        }
    } else {
        update_bar_hover_tracking();
        int ht = compute_bar_hover_target();
        if (ht != last_hover_target) {
            last_hover_target = ht;
            needs_redraw = true;
        }
    }
}

static void ptr_button(void *data, struct wl_pointer *p, uint32_t serial,
                       uint32_t time, uint32_t button, uint32_t state) {
    (void)data; (void)p; (void)time;
    if (state == WL_POINTER_BUTTON_STATE_PRESSED) {
        last_btn_serial = serial;
        return;
    }
    if (state != WL_POINTER_BUTTON_STATE_RELEASED) return;
    last_btn_serial = serial;

    // 0. Native DBusMenu popup interaction
    if (popup_open && ptr_surface == popup_surface) {
        if (button == BTN_LEFT) {
            int r = find_popup_row_at(ptr_y);
            bool has_back = (active_menu.stack_depth > 0);
            if (has_back && r == 0) {
                sni_tray_menu_go_back(&active_menu);
                return;
            }
            int idx = has_back ? (r - 1) : r;
            if (idx >= 0 && idx < active_menu.count) {
                const SniMenuItem *mi = &active_menu.items[idx];
                if (!mi->is_separator && mi->enabled) {
                    if (mi->has_submenu) {
                        sni_tray_menu_open_submenu(&active_menu, mi->id);
                    } else {
                        SniMenu copy = active_menu;
                        int32_t id = mi->id;
                        popup_close();
                        sni_tray_menu_click(&copy, id);
                    }
                }
            }
        } else {
            popup_close();
        }
        return;
    }

    if (popup_open) {
        popup_close();
    }

    if (ptr_surface != surface) return;

    // 1. Launcher (custom Ferrite-Obsidian launcher)
    if (button == BTN_LEFT && hit_rect(ptr_x, ptr_y, launcher_x, launcher_y, launcher_w, launcher_h)) {
        spawn_cmd("ferrite-settings --launcher");
        return;
    }

    // 2. Taskbar windows: left click toggles minimize/activate; middle click closes
    for (int i = 0; i < n_windows; i++) {
        WindowItem *w = &windows[i];
        if (!hit_rect(ptr_x, ptr_y, w->x, w->y, w->w, w->h)) continue;
        if (button == BTN_LEFT) {
            if (w->activated && !w->minimized) {
                zwlr_foreign_toplevel_handle_v1_set_minimized(w->handle);
            } else {
                if (w->minimized) zwlr_foreign_toplevel_handle_v1_unset_minimized(w->handle);
                if (seat) zwlr_foreign_toplevel_handle_v1_activate(w->handle, seat);
            }
        } else if (button == BTN_MIDDLE) {
            zwlr_foreign_toplevel_handle_v1_close(w->handle);
        }
        return;
    }

    // 2b. StatusNotifierItem (SNI) App Tray icons
    int n_sni = sni_tray_count();
    for (int i = 0; i < n_sni; i++) {
        SniItem *it = sni_tray_item(i);
        if (!hit_rect(ptr_x, ptr_y, it->x, it->y, it->w, it->h)) continue;
        double anchor_x = it->x + it->w * 0.5;
        int ix = (int)llround(anchor_x);
        int iy = (int)logical_h;
        if (button == BTN_LEFT) {
            sni_tray_activate(it, ix, iy, anchor_x);
        } else if (button == BTN_RIGHT) {
            sni_tray_context_menu(it, ix, iy, anchor_x);
        } else if (button == BTN_MIDDLE) {
            sni_tray_secondary_activate(it, ix, iy);
        }
        return;
    }

    // 3. Built-in System Tray pills:
    //    - Sound: Left-click mutes immediately; Hover/Middle-click shows gauge; Right-click opens menu
    //    - Brightness: Left-click/Hover shows gauge; Scroll adjusts DDC/CI; Right-click opens menu
    //    - Network / Mic: Left-click toggles callout popover; Right-click opens menu
    for (int i = 0; i < n_tray; i++) {
        if (!hit_rect(ptr_x, ptr_y, tray[i].x, tray[i].y, tray[i].w, tray[i].h)) continue;
        int anchor_r = (int)llround((double)logical_w - (tray[i].x + tray[i].w * 0.5));
        if (anchor_r < 12) anchor_r = 12;
        char cmd[160];

        if (button == BTN_RIGHT) {
            const char *mkind = NULL;
            switch (tray[i].kind) {
                case TRAY_DICTATION:  mkind = "dictation"; break;
                case TRAY_NETWORK:    mkind = "network"; break;
                case TRAY_BRIGHTNESS: mkind = "brightness"; break;
                case TRAY_VOLUME:     mkind = "sound"; break;
                default: break;
            }
            if (mkind) {
                snprintf(cmd, sizeof(cmd), "ferrite-settings --menu %s --anchor-right %d", mkind, anchor_r);
                spawn_cmd(cmd);
                return;
            }
        } else if (button == BTN_MIDDLE) {
            if (tray[i].kind == TRAY_VOLUME) {
                snprintf(cmd, sizeof(cmd), "ferrite-settings --popover sound --anchor-right %d", anchor_r);
                spawn_cmd(cmd);
                return;
            } else if (tray[i].kind == TRAY_DICTATION) {
                spawn_cmd(cached_yy_state > 0 ? "ferrite-yapyap stop" : "ferrite-yapyap start");
                return;
            }
        } else if (button == BTN_LEFT) {
            switch (tray[i].kind) {
                case TRAY_VOLUME:
                    toggle_mute_volume();
                    break;
                case TRAY_BRIGHTNESS:
                    snprintf(cmd, sizeof(cmd), "ferrite-settings --popover brightness --anchor-right %d", anchor_r);
                    spawn_cmd(cmd);
                    break;
                case TRAY_NETWORK:
                    snprintf(cmd, sizeof(cmd), "ferrite-settings --popover network --anchor-right %d", anchor_r);
                    spawn_cmd(cmd);
                    break;
                case TRAY_DICTATION:
                    snprintf(cmd, sizeof(cmd), "ferrite-settings --popover dictation --anchor-right %d", anchor_r);
                    spawn_cmd(cmd);
                    break;
                case TRAY_THERMAL:
                case TRAY_GPU_THERMAL:
                    spawn_cmd("ferrite-settings --page sensors");
                    break;
                case TRAY_SETTINGS:  spawn_cmd("ferrite-settings"); break;
                case TRAY_CLOCK:     spawn_cmd("ferrite-settings --page time"); break;
            }
            return;
        }
    }
}

static void ptr_axis(void *data, struct wl_pointer *p, uint32_t time, uint32_t axis, wl_fixed_t val) {
    (void)data; (void)p; (void)time;
    if (axis != WL_POINTER_AXIS_VERTICAL_SCROLL || ptr_surface != surface) return;
    double dv = wl_fixed_to_double(val);
    int n_sni = sni_tray_count();
    for (int i = 0; i < n_sni; i++) {
        SniItem *it = sni_tray_item(i);
        if (hit_rect(ptr_x, ptr_y, it->x, it->y, it->w, it->h)) {
            sni_tray_scroll(it, dv < 0 ? 120 : -120);
            return;
        }
    }
    for (int i = 0; i < n_tray; i++) {
        if (!hit_rect(ptr_x, ptr_y, tray[i].x, tray[i].y, tray[i].w, tray[i].h)) continue;
        int anchor_r = (int)llround((double)logical_w - (tray[i].x + tray[i].w * 0.5));
        if (anchor_r < 12) anchor_r = 12;
        char cmd[160];
        if (tray[i].kind == TRAY_VOLUME) {
            bump_volume(dv < 0 ? 5 : -5);
            uint64_t now_ms = now_monotonic_ms();
            if (now_ms - last_hud_spawn_ms >= 350) {
                last_hud_spawn_ms = now_ms;
                snprintf(cmd, sizeof(cmd), "ferrite-settings --popover sound --anchor-right %d --hud", anchor_r);
                spawn_cmd(cmd);
            }
            return;
        }
        if (tray[i].kind == TRAY_BRIGHTNESS) {
            uint64_t now_ms = now_monotonic_ms();
            if (now_ms - last_ddc_bump_ms >= 90) {
                last_ddc_bump_ms = now_ms;
                spawn_cmd(dv < 0 ? "ferrite-settings --ddc-bump 5" : "ferrite-settings --ddc-bump -5");
            }
            if (now_ms - last_hud_spawn_ms >= 350) {
                last_hud_spawn_ms = now_ms;
                snprintf(cmd, sizeof(cmd), "ferrite-settings --popover brightness --anchor-right %d --hud", anchor_r);
                spawn_cmd(cmd);
            }
            return;
        }
    }
}

static void ptr_frame(void *d, struct wl_pointer *p) { (void)d; (void)p; }
static void ptr_axis_source(void *d, struct wl_pointer *p, uint32_t s) { (void)d; (void)p; (void)s; }
static void ptr_axis_stop(void *d, struct wl_pointer *p, uint32_t t, uint32_t a) { (void)d; (void)p; (void)t; (void)a; }
static void ptr_axis_discrete(void *d, struct wl_pointer *p, uint32_t a, int32_t s) { (void)d; (void)p; (void)a; (void)s; }

static const struct wl_pointer_listener pointer_listener = {
    .enter = ptr_enter,
    .leave = ptr_leave,
    .motion = ptr_motion,
    .button = ptr_button,
    .axis = ptr_axis,
    .frame = ptr_frame,
    .axis_source = ptr_axis_source,
    .axis_stop = ptr_axis_stop,
    .axis_discrete = ptr_axis_discrete,
};

static void seat_caps(void *data, struct wl_seat *s, uint32_t caps) {
    (void)data;
    if ((caps & WL_SEAT_CAPABILITY_POINTER) && !pointer) {
        pointer = wl_seat_get_pointer(s);
        wl_pointer_add_listener(pointer, &pointer_listener, NULL);
    }
}
static void seat_name(void *d, struct wl_seat *s, const char *n) { (void)d; (void)s; (void)n; }
static const struct wl_seat_listener seat_listener = {
    .capabilities = seat_caps,
    .name = seat_name,
};

static void frac_preferred(void *data, struct wp_fractional_scale_v1 *fs, uint32_t scale) {
    (void)data; (void)fs;
    if (scale >= 60 && scale != scale120) {
        scale120 = scale;
        needs_redraw = true;
    }
}
static const struct wp_fractional_scale_v1_listener frac_listener = {
    .preferred_scale = frac_preferred,
};

static void layer_configure(void *data, struct zwlr_layer_surface_v1 *ls,
                            uint32_t serial, uint32_t w, uint32_t h) {
    (void)data;
    zwlr_layer_surface_v1_ack_configure(ls, serial);
    if (w > 0) logical_w = w;
    if (h > 0) logical_h = h;
    configured = true;
    needs_redraw = true;
}

static void layer_closed(void *data, struct zwlr_layer_surface_v1 *ls) {
    (void)data; (void)ls;
    running = false;
}

static const struct zwlr_layer_surface_v1_listener layer_listener = {
    .configure = layer_configure,
    .closed = layer_closed,
};

static void reg_global(void *data, struct wl_registry *reg, uint32_t name,
                       const char *iface, uint32_t ver) {
    (void)data;
    if (strcmp(iface, wl_compositor_interface.name) == 0) {
        compositor = wl_registry_bind(reg, name, &wl_compositor_interface, ver < 4 ? ver : 4);
    } else if (strcmp(iface, wl_shm_interface.name) == 0) {
        shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
    } else if (strcmp(iface, wl_seat_interface.name) == 0) {
        seat = wl_registry_bind(reg, name, &wl_seat_interface, ver < 5 ? ver : 5);
        wl_seat_add_listener(seat, &seat_listener, NULL);
    } else if (strcmp(iface, zwlr_layer_shell_v1_interface.name) == 0) {
        layer_shell = wl_registry_bind(reg, name, &zwlr_layer_shell_v1_interface, 1);
    } else if (strcmp(iface, zwlr_foreign_toplevel_manager_v1_interface.name) == 0) {
        uint32_t bv = ver < 3 ? ver : 3;
        toplevel_mgr = wl_registry_bind(reg, name, &zwlr_foreign_toplevel_manager_v1_interface, bv);
        zwlr_foreign_toplevel_manager_v1_add_listener(toplevel_mgr, &mgr_listener, NULL);
    } else if (strcmp(iface, wp_viewporter_interface.name) == 0) {
        viewporter = wl_registry_bind(reg, name, &wp_viewporter_interface, 1);
    } else if (strcmp(iface, wp_fractional_scale_manager_v1_interface.name) == 0) {
        frac_mgr = wl_registry_bind(reg, name, &wp_fractional_scale_manager_v1_interface, 1);
    } else if (strcmp(iface, xdg_wm_base_interface.name) == 0) {
        uint32_t bv = ver < 3 ? ver : 3;
        xdg_wm_base = wl_registry_bind(reg, name, &xdg_wm_base_interface, bv);
        xdg_wm_base_add_listener(xdg_wm_base, &xdg_wm_listener, NULL);
    }
}

static void reg_remove(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener reg_listener = {
    .global = reg_global,
    .global_remove = reg_remove,
};

static void on_sig(int sig) { (void)sig; running = false; }

int main(void) {
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);
    signal(SIGCHLD, SIG_IGN);

    display = wl_display_connect(NULL);
    if (!display) {
        fprintf(stderr, "ferrite-bar: failed to connect to Wayland display\n");
        return 1;
    }

    struct wl_registry *reg = wl_display_get_registry(display);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(display);
    wl_display_roundtrip(display);

    if (!compositor || !shm || !layer_shell) {
        fprintf(stderr, "ferrite-bar: missing required Wayland globals\n");
        return 1;
    }

    surface = wl_compositor_create_surface(compositor);
    if (viewporter) viewport = wp_viewporter_get_viewport(viewporter, surface);
    if (frac_mgr) {
        frac_scale = wp_fractional_scale_manager_v1_get_fractional_scale(frac_mgr, surface);
        wp_fractional_scale_v1_add_listener(frac_scale, &frac_listener, NULL);
    }

    layer_surface = zwlr_layer_shell_v1_get_layer_surface(
        layer_shell, surface, NULL, ZWLR_LAYER_SHELL_V1_LAYER_TOP, "ferrite-bar");
    zwlr_layer_surface_v1_set_size(layer_surface, 0, BAR_HEIGHT);
    zwlr_layer_surface_v1_set_anchor(
        layer_surface,
        ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM |
        ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT |
        ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
    zwlr_layer_surface_v1_set_exclusive_zone(layer_surface, BAR_HEIGHT);
    zwlr_layer_surface_v1_add_listener(layer_surface, &layer_listener, NULL);
    wl_surface_commit(surface);

    refresh_telemetry();
    spawn_cmd("ferrite-settings --ddc-probe");
    sni_tray_init(on_sni_change, on_sni_menu_ready);

    // Watch XDG_RUNTIME_DIR via inotify for instant (<1ms) dictation & brightness icon updates
    inotify_fd = inotify_init1(IN_NONBLOCK | IN_CLOEXEC);
    if (inotify_fd >= 0) {
        const char *rt = getenv("XDG_RUNTIME_DIR");
        if (!rt || !*rt) rt = "/tmp";
        if (inotify_add_watch(inotify_fd, rt,
                IN_CLOSE_WRITE | IN_MOVED_TO | IN_CREATE | IN_MODIFY) < 0) {
            close(inotify_fd);
            inotify_fd = -1;
        }
    }

    int wl_fd = wl_display_get_fd(display);
    time_t last_poll = time(NULL);

    while (running) {
        sni_tray_dispatch();
        while (wl_display_prepare_read(display) != 0) {
            if (wl_display_dispatch_pending(display) < 0) {
                running = false;
                break;
            }
        }
        if (!running) break;
        if ((configured && needs_redraw) || (popup_open && popup_configured && popup_needs_redraw)) {
            wl_display_cancel_read(display);
            if (configured && needs_redraw) render();
            if (popup_open && popup_configured && popup_needs_redraw) popup_render();
            wl_display_flush(display);
            continue;
        }
        wl_display_flush(display);

        struct pollfd pfds[3];
        pfds[0].fd = wl_fd;
        pfds[0].events = POLLIN;
        pfds[0].revents = 0;
        nfds_t nfds = 1;
        int bus_idx = -1;
        int ino_idx = -1;

        short bus_ev = POLLIN;
        int timeout_ms = 1000;
        if (cached_yy_state == 3) timeout_ms = 50; // smooth 20fps yellow processing animation
        else if (cached_yy_state == 2) timeout_ms = 100;
        if (hover_tray_kind >= 0 && !hover_pop_triggered && timeout_ms > 60) {
            timeout_ms = 60;
        }
        int bus_fd = sni_tray_get_poll_fd(&bus_ev, &timeout_ms);
        if (bus_fd >= 0) {
            bus_idx = (int)nfds;
            pfds[nfds].fd = bus_fd;
            pfds[nfds].events = bus_ev;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (inotify_fd >= 0) {
            ino_idx = (int)nfds;
            pfds[nfds].fd = inotify_fd;
            pfds[nfds].events = POLLIN;
            pfds[nfds].revents = 0;
            nfds++;
        }
        if (cached_yy_state == 3 && timeout_ms > 50) timeout_ms = 50;
        else if (cached_yy_state == 2 && timeout_ms > 100) timeout_ms = 100;
        if (hover_tray_kind >= 0 && !hover_pop_triggered && timeout_ms > 60) {
            timeout_ms = 60;
        }

        int ret = poll(pfds, nfds, timeout_ms);
        if (ret > 0 && (pfds[0].revents & POLLIN)) {
            if (wl_display_read_events(display) < 0) {
                running = false;
                break;
            }
            wl_display_dispatch_pending(display);
        } else {
            wl_display_cancel_read(display);
        }

        if (ino_idx >= 0 && (pfds[ino_idx].revents & POLLIN)) {
            char ibuf[4096] __attribute__((aligned(__alignof__(struct inotify_event))));
            bool check_yy = false, check_ddc = false;
            for (;;) {
                ssize_t n = read(inotify_fd, ibuf, sizeof(ibuf));
                if (n <= 0) break;
                for (ssize_t off = 0; off < n;) {
                    struct inotify_event *ev = (struct inotify_event *)(ibuf + off);
                    if (ev->len == 0) {
                        check_yy = true;
                        check_ddc = true;
                    } else if (strncmp(ev->name, "yapyap-state-", 13) == 0 ||
                               strcmp(ev->name, "ferrite-yapyap.pid") == 0) {
                        check_yy = true;
                    } else if (strcmp(ev->name, "ferrite-ddc.state") == 0) {
                        check_ddc = true;
                    }
                    off += (ssize_t)(sizeof(struct inotify_event) + ev->len);
                }
            }
            if (check_yy) {
                int pyy = cached_yy_state;
                read_dictation_state();
                if (cached_yy_state != pyy) {
                    if (cached_yy_state == 3) {
                        yy_anim_start_ms = now_monotonic_ms();
                        last_anim_frame_ms = yy_anim_start_ms;
                    }
                    needs_redraw = true;
                }
            }
            if (check_ddc) {
                int pb = cached_bright_pct;
                read_brightness();
                if (cached_bright_pct != pb) needs_redraw = true;
            }
        }

        if (cached_yy_state == 2 || cached_yy_state == 3) {
            uint64_t now_ms = now_monotonic_ms();
            if (now_ms - last_anim_frame_ms >= 50) {
                last_anim_frame_ms = now_ms;
                int pyy = cached_yy_state;
                read_dictation_state();
                if (cached_yy_state == 3 || cached_yy_state != pyy) {
                    needs_redraw = true;
                }
            }
        }

        if (hover_tray_kind >= 0 && !hover_pop_triggered) {
            if (now_monotonic_ms() - hover_enter_ms >= 200) {
                hover_pop_triggered = true;
                const char *hkind = (hover_tray_kind == TRAY_VOLUME) ? "sound" : "brightness";
                char hcmd[160];
                snprintf(hcmd, sizeof(hcmd), "ferrite-settings --popover %s --anchor-right %d --hover",
                         hkind, hover_anchor_r);
                spawn_cmd(hcmd);
            }
        }

        if (bus_idx >= 0 && (pfds[bus_idx].revents != 0 || ret == 0)) {
            sni_tray_dispatch();
        }

        time_t now = time(NULL);
        if (now != last_poll) {
            static time_t last_drawn_min = -1;
            int pv = cached_vol_pct, pb = cached_bright_pct, pt = cached_temp_c, pg = cached_gpu_temp_c, pyy = cached_yy_state;
            bool pm = cached_vol_muted, pn = cached_net_up;
            last_poll = now;
            refresh_telemetry();
            sni_tray_maybe_reconnect();
            time_t cur_min = now / 60;
            if (cur_min != last_drawn_min || pv != cached_vol_pct || pm != cached_vol_muted ||
                pb != cached_bright_pct || pn != cached_net_up || pt != cached_temp_c ||
                pg != cached_gpu_temp_c || pyy != cached_yy_state) {
                last_drawn_min = cur_min;
                needs_redraw = true;
            }
        }
        if (configured && needs_redraw) {
            render();
            wl_display_flush(display);
        }
        if (popup_open && popup_configured && popup_needs_redraw) {
            popup_render();
            wl_display_flush(display);
        }
    }

    if (inotify_fd >= 0) close(inotify_fd);
    if (nvml_ready && nvml_shutdown_cb) nvml_shutdown_cb();
    if (nvml_lib) dlclose(nvml_lib);
    popup_close();
    sni_tray_shutdown();
    wl_display_disconnect(display);
    return 0;
}
