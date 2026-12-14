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

// Unified Native Wayland Callout Popup state (SNI DBusMenu + Built-in System Tray Menus/Cards/Gauges)
#define POPUP_SHADOW_X   16.0
#define POPUP_SHADOW_TOP 16.0
#define POPUP_SHADOW_BOT 14.0
#define POPUP_BEAK_H      8.5
#define POPUP_BEAK_W     19.0
#define POPUP_CARD_R     13.5
#define SYS_MAX_MENU_ITEMS 24

typedef enum {
    POPUP_NONE = 0,
    POPUP_SNI,
    POPUP_SYSMENU,
    POPUP_NET_CARD,
    POPUP_DICT_CARD,
    POPUP_GAUGE,
} PopupKind;

typedef enum {
    SYSMENU_ICO_NONE = 0,
    SYSMENU_ICO_MIC,
    SYSMENU_ICO_SHORTCUTS,
    SYSMENU_ICO_SOUND,
    SYSMENU_ICO_SOUND_MUTED,
    SYSMENU_ICO_REFRESH,
    SYSMENU_ICO_DISPLAY,
    SYSMENU_ICO_NETWORK,
    SYSMENU_ICO_SENSORS,
    SYSMENU_ICO_DOT_ON,
    SYSMENU_ICO_DOT_OFF,
} SysMenuIcon;

typedef struct {
    char label[96];
    char action[32];
    char arg[96];
    SysMenuIcon icon;
    bool is_separator;
    bool is_header;
    bool enabled;
} SysMenuItem;

static struct wl_surface *popup_surface;
static struct wp_viewport *popup_viewport;
static struct xdg_surface *popup_xdg_surface;
static struct xdg_popup *popup_xdg_popup;
static PopupKind popup_kind = POPUP_NONE;
static bool popup_open = false;
static bool popup_configured = false;
static bool popup_needs_redraw = false;
static bool popup_grabbed = false;
static bool popup_is_hud = false;
static bool popup_is_hover = false;
static bool popup_gauge_is_bright = false;
static bool popup_dragging = false;
static bool popup_hover_ctrl = false;
static uint32_t popup_w = 240;
static uint32_t popup_h = 80;
static double popup_anchor_x = 0.0;
static int32_t popup_pos_x = 0;
static bool popup_has_pos = false;
static char popup_tag[48] = {0};
static char last_closed_popup_tag[48] = {0};
static uint64_t last_closed_popup_ms = 0;
static uint64_t popup_last_act_ms = 0;
static double popup_row_y[SNI_MAX_MENU_ITEMS + 1];
static double popup_row_h[SNI_MAX_MENU_ITEMS + 1];
static int popup_row_count = 0;
static int popup_hover_row = -1;
static SniMenu active_menu;
static SysMenuItem sys_items[SYS_MAX_MENU_ITEMS];
static int sys_item_count = 0;
static TrayKind sys_menu_tray_kind = TRAY_VOLUME;

// Live cached info for native Network / Dictation cards
static char card_net_iface[64] = "—";
static char card_net_ip[64] = "—";
static char card_net_up_rate[32] = "↑ 0 B/s";
static char card_net_down_rate[32] = "↓ 0 B/s";
static uint64_t card_net_prev_rx = 0, card_net_prev_tx = 0, card_net_prev_ms = 0;
static char card_yy_chord[64] = "Ctrl + Alt";
static char card_yy_host[96] = "Local";
// Gauge interactive hit rects (logical coords in popup_surface)
static double gauge_btn_x = 0, gauge_btn_y = 0, gauge_btn_w = 0, gauge_btn_h = 0;
static double gauge_track_x = 0, gauge_track_y = 0, gauge_track_w = 0, gauge_track_h = 0;
static double dict_sw_x = 0, dict_sw_y = 0, dict_sw_w = 0, dict_sw_h = 0;
static uint64_t last_ddc_set_ms = 0;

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
static uint64_t last_ddc_bump_ms = 0;

// Hover-dwell state for sleek non-focus-stealing Sound / Brightness gauges
static int hover_tray_kind = -1;
static double hover_anchor_x = 0.0;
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

static void set_volume_pct(int nv) {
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

static void bump_volume(int delta) {
    if (cached_vol_pct < 0) read_volume();
    if (cached_vol_pct < 0) return;
    set_volume_pct(cached_vol_pct + delta);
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

// ---------------- Unified Native Wayland Callout Popup ----------------

static void callout_squircle_path(cairo_t *cr, double x, double y, double w, double h,
                                  double r, double beak_cx, double beak_w, double beak_h) {
    double p = r * 1.28;
    if (p > w * 0.45) p = w * 0.45;
    if (p > h * 0.48) p = h * 0.48;
    double k = p * 0.16;
    double hw = beak_w * 0.5;
    double min_cx = x + p + hw + 2.0;
    double max_cx = x + w - p - hw - 2.0;
    double bcx = beak_cx;
    if (bcx < min_cx) bcx = min_cx;
    if (bcx > max_cx) bcx = max_cx;
    double by = y + h;

    cairo_new_path(cr);
    cairo_move_to(cr, x + p, y);
    cairo_line_to(cr, x + w - p, y);
    cairo_curve_to(cr, x + w - k, y, x + w, y + k, x + w, y + p);
    cairo_line_to(cr, x + w, by - p);
    cairo_curve_to(cr, x + w, by - k, x + w - k, by, x + w - p, by);
    cairo_line_to(cr, bcx + hw, by);
    cairo_curve_to(cr, bcx + hw * 0.54, by, bcx + 3.4, by + beak_h * 0.70, bcx + 1.45, by + beak_h - 0.85);
    cairo_curve_to(cr, bcx + 0.55, by + beak_h + 0.15, bcx - 0.55, by + beak_h + 0.15, bcx - 1.45, by + beak_h - 0.85);
    cairo_curve_to(cr, bcx - 3.4, by + beak_h * 0.70, bcx - hw * 0.54, by, bcx - hw, by);
    cairo_line_to(cr, x + p, by);
    cairo_curve_to(cr, x + k, by, x, by - k, x, by - p);
    cairo_line_to(cr, x, y + p);
    cairo_curve_to(cr, x, y + k, x + k, y, x + p, y);
    cairo_close_path(cr);
}

static void draw_pill_rect(cairo_t *cr, double x, double y, double w, double h) {
    double r = h * 0.5;
    if (r > w * 0.5) r = w * 0.5;
    if (r < 0.0) r = 0.0;
    cairo_new_path(cr);
    cairo_arc(cr, x + w - r, y + r, r, -M_PI * 0.5, M_PI * 0.5);
    cairo_arc(cr, x + r, y + r, r, M_PI * 0.5, 1.5 * M_PI);
    cairo_close_path(cr);
}

static void draw_callout_shell(cairo_t *cr, double W, double H, double beak_cx) {
    double x = POPUP_SHADOW_X;
    double y = POPUP_SHADOW_TOP;
    double cw = W - 2.0 * POPUP_SHADOW_X;
    double ch = H - POPUP_SHADOW_TOP - POPUP_BEAK_H - POPUP_SHADOW_BOT;
    if (cw < 20.0) cw = 20.0;
    if (ch < 20.0) ch = 20.0;

    for (int i = 6; i >= 1; i--) {
        double spread = (double)i * 2.0;
        double dy = (double)i * 0.85;
        double alpha = 0.048 * (7.0 - (double)i) / 6.0;
        callout_squircle_path(cr,
                              x - spread * 0.5, y + dy - spread * 0.35,
                              cw + spread, ch + spread * 0.75,
                              POPUP_CARD_R + spread * 0.35,
                              beak_cx, POPUP_BEAK_W + spread * 0.5, POPUP_BEAK_H + spread * 0.25);
        cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, alpha);
        cairo_fill(cr);
    }

    callout_squircle_path(cr, x + 0.5, y + 0.5, cw - 1.0, ch - 1.0,
                          POPUP_CARD_R, beak_cx, POPUP_BEAK_W, POPUP_BEAK_H);
    cairo_pattern_t *fill_pat = cairo_pattern_create_linear(0.0, y, 0.0, y + ch + POPUP_BEAK_H);
    cairo_pattern_add_color_stop_rgba(fill_pat, 0.0, 0.125, 0.137, 0.176, 0.975);
    cairo_pattern_add_color_stop_rgba(fill_pat, 1.0, 0.086, 0.098, 0.129, 0.980);
    cairo_set_source(cr, fill_pat);
    cairo_fill_preserve(cr);
    cairo_pattern_destroy(fill_pat);

    cairo_pattern_t *rim_pat = cairo_pattern_create_linear(0.0, y, 0.0, y + ch + POPUP_BEAK_H);
    cairo_pattern_add_color_stop_rgba(rim_pat, 0.0,  1.0, 1.0, 1.0, 0.17);
    cairo_pattern_add_color_stop_rgba(rim_pat, 0.35, 1.0, 1.0, 1.0, 0.11);
    cairo_pattern_add_color_stop_rgba(rim_pat, 1.0,  1.0, 1.0, 1.0, 0.085);
    cairo_set_line_width(cr, 1.0);
    cairo_set_source(cr, rim_pat);
    cairo_stroke(cr);
    cairo_pattern_destroy(rim_pat);
}

static void draw_sysmenu_icon(cairo_t *cr, SysMenuIcon ico, double cx, double cy, bool hovered) {
    double a = hovered ? 0.96 : 0.84;
    cairo_save(cr);
    cairo_set_line_width(cr, 1.35);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
    cairo_set_source_rgba(cr, 0.86, 0.88, 0.92, a);

    switch (ico) {
        case SYSMENU_ICO_MIC:
            draw_mic_icon(cr, cx, cy, 1, 0.0);
            break;
        case SYSMENU_ICO_SHORTCUTS: {
            // Crisp ⌘ command glyph (matching ferrite-shortcuts-symbolic)
            double d = 2.6, r = 2.0;
            cairo_rectangle(cr, cx - d, cy - d, d * 2.0, d * 2.0);
            cairo_stroke(cr);
            cairo_new_sub_path(cr);
            cairo_arc(cr, cx - d - r, cy - d - r, r, 0, 2 * M_PI);
            cairo_new_sub_path(cr);
            cairo_arc(cr, cx + d + r, cy - d - r, r, 0, 2 * M_PI);
            cairo_new_sub_path(cr);
            cairo_arc(cr, cx - d - r, cy + d + r, r, 0, 2 * M_PI);
            cairo_new_sub_path(cr);
            cairo_arc(cr, cx + d + r, cy + d + r, r, 0, 2 * M_PI);
            cairo_stroke(cr);
            break;
        }
        case SYSMENU_ICO_SOUND:
            draw_speaker_icon(cr, cx - 6.5, cy, 80, false);
            break;
        case SYSMENU_ICO_SOUND_MUTED:
            draw_speaker_icon(cr, cx - 6.5, cy, 0, true);
            break;
        case SYSMENU_ICO_REFRESH:
            cairo_arc(cr, cx, cy, 5.2, -0.4, 1.45 * M_PI);
            cairo_stroke(cr);
            cairo_move_to(cr, cx + 2.8, cy - 5.2);
            cairo_line_to(cr, cx + 5.2, cy - 2.0);
            cairo_line_to(cr, cx + 1.6, cy - 1.6);
            cairo_stroke(cr);
            break;
        case SYSMENU_ICO_DISPLAY:
            squircle_path(cr, cx - 6.2, cy - 5.2, 12.4, 8.2, 1.6);
            cairo_stroke(cr);
            cairo_move_to(cr, cx, cy + 3.0);
            cairo_line_to(cr, cx, cy + 5.4);
            cairo_move_to(cr, cx - 3.4, cy + 5.4);
            cairo_line_to(cr, cx + 3.4, cy + 5.4);
            cairo_stroke(cr);
            break;
        case SYSMENU_ICO_NETWORK:
            draw_network_icon(cr, cx, cy, true);
            break;
        case SYSMENU_ICO_SENSORS:
            cairo_rectangle(cr, cx - 4.2, cy - 4.2, 8.4, 8.4);
            cairo_rectangle(cr, cx - 1.6, cy - 1.6, 3.2, 3.2);
            for (int k = -1; k <= 1; k += 2) {
                cairo_move_to(cr, cx + k * 2.2, cy - 4.2); cairo_line_to(cr, cx + k * 2.2, cy - 6.2);
                cairo_move_to(cr, cx + k * 2.2, cy + 4.2); cairo_line_to(cr, cx + k * 2.2, cy + 6.2);
                cairo_move_to(cr, cx - 4.2, cy + k * 2.2); cairo_line_to(cr, cx - 6.2, cy + k * 2.2);
                cairo_move_to(cr, cx + 4.2, cy + k * 2.2); cairo_line_to(cr, cx + 6.2, cy + k * 2.2);
            }
            cairo_stroke(cr);
            break;
        case SYSMENU_ICO_DOT_ON:
            cairo_set_source_rgba(cr, 0.235, 0.831, 0.608, 1.0);
            cairo_arc(cr, cx, cy, 3.6, 0, 2 * M_PI);
            cairo_fill(cr);
            break;
        case SYSMENU_ICO_DOT_OFF:
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.18);
            cairo_arc(cr, cx, cy, 3.4, 0, 2 * M_PI);
            cairo_fill(cr);
            break;
        default:
            break;
    }
    cairo_restore(cr);
}

static void fmt_rate_bytes(double bps, char *out, size_t n) {
    if (bps >= 1024.0 * 1024.0) snprintf(out, n, "%.1f MB/s", bps / (1024.0 * 1024.0));
    else if (bps >= 1024.0) snprintf(out, n, "%.1f KB/s", bps / 1024.0);
    else snprintf(out, n, "%.0f B/s", bps);
}

static void refresh_card_network(void) {
    snprintf(card_net_iface, sizeof(card_net_iface), "Offline");
    snprintf(card_net_ip, sizeof(card_net_ip), "—");

    struct ifaddrs *ifaddr = NULL;
    if (getifaddrs(&ifaddr) == 0) {
        for (struct ifaddrs *ifa = ifaddr; ifa; ifa = ifa->ifa_next) {
            if (!ifa->ifa_addr || ifa->ifa_addr->sa_family != AF_INET) continue;
            if (!ifa->ifa_name || strcmp(ifa->ifa_name, "lo") == 0) continue;
            if (strncmp(ifa->ifa_name, "docker", 6) == 0 || strncmp(ifa->ifa_name, "veth", 4) == 0 ||
                strncmp(ifa->ifa_name, "br-", 3) == 0 || strncmp(ifa->ifa_name, "virbr", 5) == 0) continue;
            struct sockaddr_in *sa = (struct sockaddr_in *)ifa->ifa_addr;
            char ipbuf[INET_ADDRSTRLEN] = {0};
            if (inet_ntop(AF_INET, &sa->sin_addr, ipbuf, sizeof(ipbuf))) {
                snprintf(card_net_iface, sizeof(card_net_iface), "%s", ifa->ifa_name);
                snprintf(card_net_ip, sizeof(card_net_ip), "%s", ipbuf);
                break;
            }
        }
        freeifaddrs(ifaddr);
    }

    if (strcmp(card_net_iface, "Offline") != 0) {
        FILE *df = fopen("/proc/net/dev", "r");
        if (df) {
            char line[256];
            uint64_t rx = 0, tx = 0;
            bool found = false;
            while (fgets(line, sizeof(line), df)) {
                char *colon = strchr(line, ':');
                if (!colon) continue;
                *colon = '\0';
                char *nm = line;
                while (*nm == ' ' || *nm == '\t') nm++;
                if (strcmp(nm, card_net_iface) == 0) {
                    unsigned long long rbytes = 0, tbytes = 0, dummy = 0;
                    if (sscanf(colon + 1, "%llu %llu %llu %llu %llu %llu %llu %llu %llu",
                               &rbytes, &dummy, &dummy, &dummy, &dummy, &dummy, &dummy, &dummy, &tbytes) == 9) {
                        rx = (uint64_t)rbytes;
                        tx = (uint64_t)tbytes;
                        found = true;
                    }
                    break;
                }
            }
            fclose(df);
            if (found) {
                uint64_t now = now_monotonic_ms();
                if (card_net_prev_ms > 0 && now > card_net_prev_ms) {
                    double dt = (double)(now - card_net_prev_ms) / 1000.0;
                    double r_bps = (rx >= card_net_prev_rx) ? ((double)(rx - card_net_prev_rx) / dt) : 0.0;
                    double t_bps = (tx >= card_net_prev_tx) ? ((double)(tx - card_net_prev_tx) / dt) : 0.0;
                    char rb[24], tb[24];
                    fmt_rate_bytes(r_bps, rb, sizeof(rb));
                    fmt_rate_bytes(t_bps, tb, sizeof(tb));
                    snprintf(card_net_up_rate, sizeof(card_net_up_rate), "↑ %s", tb);
                    snprintf(card_net_down_rate, sizeof(card_net_down_rate), "↓ %s", rb);
                }
                card_net_prev_rx = rx;
                card_net_prev_tx = tx;
                card_net_prev_ms = now;
            }
        }
    }
}

static void refresh_card_dictation(void) {
    read_dictation_state();
    snprintf(card_yy_chord, sizeof(card_yy_chord), "Ctrl + Alt");
    snprintf(card_yy_host, sizeof(card_yy_host), "Local");

    const char *home = getenv("HOME");
    if (!home) return;
    char p[256];
    snprintf(p, sizeof(p), "%s/.config/yapyap/config.json", home);
    FILE *f = fopen(p, "r");
    if (!f) return;
    char buf[4096];
    size_t n = fread(buf, 1, sizeof(buf) - 1, f);
    buf[n] = '\0';
    fclose(f);

    bool is_local = (strstr(buf, "\"local_server_enabled\": true") != NULL ||
                     strstr(buf, "\"local_server_enabled\":true") != NULL);
    const char *key = is_local ? "\"local_model\"" : "\"server_url\"";
    const char *pos = strstr(buf, key);
    if (pos) {
        pos = strchr(pos + strlen(key), ':');
        if (pos) {
            const char *q1 = strchr(pos, '"');
            if (q1) {
                const char *q2 = strchr(q1 + 1, '"');
                if (q2 && q2 > q1 + 1) {
                    char tmp[96];
                    size_t len = (size_t)(q2 - (q1 + 1));
                    if (len >= sizeof(tmp)) len = sizeof(tmp) - 1;
                    memcpy(tmp, q1 + 1, len);
                    tmp[len] = '\0';
                    const char *s = tmp;
                    if (strncmp(s, "https://", 8) == 0) s += 8;
                    else if (strncmp(s, "http://", 7) == 0) s += 7;
                    char *sl = strchr((char *)s, '/');
                    if (sl) *sl = '\0';
                    if (*s) snprintf(card_yy_host, sizeof(card_yy_host), "%s", s);
                }
            }
        }
    }

    const char *hk = strstr(buf, "\"hotkey_chord\"");
    if (hk) {
        const char *lb = strchr(hk, '[');
        const char *rb = lb ? strchr(lb, ']') : NULL;
        if (lb && rb && rb > lb + 1) {
            char out[64] = {0};
            const char *cur = lb + 1;
            while (cur < rb) {
                const char *q1 = strchr(cur, '"');
                if (!q1 || q1 >= rb) break;
                const char *q2 = strchr(q1 + 1, '"');
                if (!q2 || q2 >= rb) break;
                char tok[32];
                size_t tl = (size_t)(q2 - (q1 + 1));
                if (tl >= sizeof(tok)) tl = sizeof(tok) - 1;
                memcpy(tok, q1 + 1, tl);
                tok[tl] = '\0';
                const char *disp = tok;
                if (strstr(tok, "CTRL")) disp = "Ctrl";
                else if (strstr(tok, "ALT")) disp = "Alt";
                else if (strstr(tok, "SHIFT")) disp = "Shift";
                else if (strstr(tok, "META") || strstr(tok, "SUPER")) disp = "Super";
                else if (strncmp(tok, "KEY_", 4) == 0) disp = tok + 4;
                if (out[0]) strncat(out, " + ", sizeof(out) - strlen(out) - 1);
                strncat(out, disp, sizeof(out) - strlen(out) - 1);
                cur = q2 + 1;
            }
            if (out[0]) snprintf(card_yy_chord, sizeof(card_yy_chord), "%s", out);
        }
    }
}

static void populate_sound_outputs(void) {
    // Read active FerriteMix target from /proc/asound/mix_target ("auto (C,D)" or "C,D")
    int cur_c = -1, cur_d = -1;
    FILE *mf = fopen("/proc/asound/mix_target", "r");
    if (mf) {
        char buf[128] = {0};
        if (fgets(buf, sizeof(buf), mf)) {
            const char *paren = strchr(buf, '(');
            int c = -1, d = -1;
            if (paren && sscanf(paren + 1, "%d,%d", &c, &d) == 2) {
                cur_c = c;
                cur_d = d;
            } else if (sscanf(buf, " %d,%d", &c, &d) == 2) {
                cur_c = c;
                cur_d = d;
            }
        }
        fclose(mf);
    }

    char card_names[16][64];
    bool card_is_mix[16];
    memset(card_names, 0, sizeof(card_names));
    memset(card_is_mix, 0, sizeof(card_is_mix));
    FILE *cf = fopen("/proc/asound/cards", "r");
    if (cf) {
        char line[256];
        while (fgets(line, sizeof(line), cf)) {
            int idx = -1;
            if (sscanf(line, " %d [", &idx) == 1 && idx >= 0 && idx < 16) {
                if (strstr(line, "FerriteMix") != NULL) {
                    card_is_mix[idx] = true;
                }
                const char *dash = strstr(line, " - ");
                if (dash) {
                    const char *nm = dash + 3;
                    size_t l = strcspn(nm, "\r\n");
                    if (l >= 63) l = 63;
                    memcpy(card_names[idx], nm, l);
                    card_names[idx][l] = '\0';
                }
            }
        }
        fclose(cf);
    }

    typedef struct { int c, d; char card[64]; char pcm[64]; } OutDev;
    OutDev outs[8];
    int n_out = 0;
    FILE *pf = fopen("/proc/asound/pcm", "r");
    if (pf) {
        char line[256];
        while (fgets(line, sizeof(line), pf) && n_out < 6) {
            if (!strstr(line, "playback ")) continue;
            int c = -1, d = -1;
            if (sscanf(line, "%d-%d:", &c, &d) == 2 && c >= 0 && c < 16) {
                if (card_is_mix[c]) continue;
                char pcm[64] = {0};
                const char *c1 = strchr(line, ':');
                const char *c2 = c1 ? strchr(c1 + 1, ':') : NULL;
                if (c2) {
                    const char *s = c2 + 1;
                    while (*s == ' ') s++;
                    const char *c3 = strchr(s, ':');
                    size_t l = c3 ? (size_t)(c3 - s) : strcspn(s, "\r\n");
                    while (l > 0 && s[l - 1] == ' ') l--;
                    if (l >= sizeof(pcm)) l = sizeof(pcm) - 1;
                    memcpy(pcm, s, l);
                    pcm[l] = '\0';
                }
                outs[n_out].c = c;
                outs[n_out].d = d;
                snprintf(outs[n_out].card, sizeof(outs[n_out].card), "%s",
                         card_names[c][0] ? card_names[c] : "Audio Device");
                snprintf(outs[n_out].pcm, sizeof(outs[n_out].pcm), "%s", pcm);
                n_out++;
            }
        }
        fclose(pf);
    }

    if (n_out == 0) return;
    if (cur_c < 0) { cur_c = outs[0].c; cur_d = outs[0].d; }

    SysMenuItem *sep = &sys_items[sys_item_count++];
    memset(sep, 0, sizeof(*sep));
    sep->is_separator = true;

    SysMenuItem *hdr = &sys_items[sys_item_count++];
    memset(hdr, 0, sizeof(*hdr));
    snprintf(hdr->label, sizeof(hdr->label), "OUTPUT");
    hdr->is_header = true;

    for (int i = 0; i < n_out && sys_item_count < SYS_MAX_MENU_ITEMS - 2; i++) {
        int dup = 0;
        for (int j = 0; j < n_out; j++) {
            if (strcmp(outs[i].card, outs[j].card) == 0) dup++;
        }
        char lbl[96];
        if (dup > 1) {
            const char *sub = outs[i].pcm;
            char clean_sub[64];
            if (strncmp(sub, "USB Audio (", 11) == 0) {
                size_t l = strlen(sub + 11);
                if (l > 0 && sub[11 + l - 1] == ')') l--;
                if (l >= sizeof(clean_sub)) l = sizeof(clean_sub) - 1;
                memcpy(clean_sub, sub + 11, l);
                clean_sub[l] = '\0';
            } else {
                snprintf(clean_sub, sizeof(clean_sub), "%s", sub);
            }
            if (clean_sub[0] && strcasecmp(clean_sub, outs[i].card) != 0) {
                snprintf(lbl, sizeof(lbl), "%s · %s", outs[i].card, clean_sub);
            } else {
                snprintf(lbl, sizeof(lbl), "%s (%d,%d)", outs[i].card, outs[i].c, outs[i].d);
            }
        } else {
            snprintf(lbl, sizeof(lbl), "%s", outs[i].card);
        }

        SysMenuItem *it = &sys_items[sys_item_count++];
        memset(it, 0, sizeof(*it));
        snprintf(it->label, sizeof(it->label), "%s", lbl);
        snprintf(it->action, sizeof(it->action), "set-output");
        snprintf(it->arg, sizeof(it->arg), "%d,%d", outs[i].c, outs[i].d);
        it->icon = (outs[i].c == cur_c && outs[i].d == cur_d) ? SYSMENU_ICO_DOT_ON : SYSMENU_ICO_DOT_OFF;
        it->enabled = true;
    }
}

static void popup_close(void) {
    if (popup_open && popup_tag[0]) {
        snprintf(last_closed_popup_tag, sizeof(last_closed_popup_tag), "%s", popup_tag);
        last_closed_popup_ms = now_monotonic_ms();
    }
    if (ptr_surface == popup_surface) {
        ptr_surface = NULL;
        ptr_x = -1;
        ptr_y = -1;
    }
    if (popup_xdg_popup) { xdg_popup_destroy(popup_xdg_popup); popup_xdg_popup = NULL; }
    if (popup_xdg_surface) { xdg_surface_destroy(popup_xdg_surface); popup_xdg_surface = NULL; }
    if (popup_viewport) { wp_viewport_destroy(popup_viewport); popup_viewport = NULL; }
    if (popup_surface) { wl_surface_destroy(popup_surface); popup_surface = NULL; }
    popup_kind = POPUP_NONE;
    popup_open = false;
    popup_configured = false;
    popup_needs_redraw = false;
    popup_grabbed = false;
    popup_is_hud = false;
    popup_is_hover = false;
    popup_dragging = false;
    popup_hover_ctrl = false;
    popup_has_pos = false;
    popup_hover_row = -1;
    popup_row_count = 0;
    popup_tag[0] = '\0';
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
    PangoFontDescription *f_hdr  = pango_font_description_from_string("Inter SemiBold 8");
    PangoFontDescription *f_ttl  = pango_font_description_from_string("Inter SemiBold 10");
    PangoFontDescription *f_sub  = pango_font_description_from_string("Inter Regular 8.8");
    PangoFontDescription *f_mono = pango_font_description_from_string("JetBrains Mono Medium 8.8");

    double W = (double)popup_w;
    double H = (double)popup_h;
    double card_x = POPUP_SHADOW_X;
    double card_y = POPUP_SHADOW_TOP;
    double card_w = W - 2.0 * POPUP_SHADOW_X;
    double card_h = H - POPUP_SHADOW_TOP - POPUP_BEAK_H - POPUP_SHADOW_BOT;
    double beak_cx = popup_has_pos ? (popup_anchor_x - (double)popup_pos_x) : (W * 0.5);

    draw_callout_shell(cr, W, H, beak_cx);

    cairo_save(cr);
    callout_squircle_path(cr, card_x + 1.0, card_y + 1.0, card_w - 2.0, card_h - 2.0,
                          POPUP_CARD_R - 0.5, beak_cx, POPUP_BEAK_W, POPUP_BEAK_H);
    cairo_clip(cr);

    popup_row_count = 0;

    if (popup_kind == POPUP_SNI) {
        bool has_back = (active_menu.stack_depth > 0);
        double y = card_y + 7.0;
        double pad_x = 6.0;

        if (has_back) {
            int ridx = popup_row_count++;
            popup_row_y[ridx] = y;
            popup_row_h[ridx] = 32.0;
            if (popup_hover_row == ridx) {
                squircle_path(cr, card_x + pad_x, y, card_w - 2.0 * pad_x, 30.0, 7.0);
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.09);
                cairo_fill(cr);
            }
            draw_text_ellip(cr, layout, f_item, "‹  Back", card_x + 16.0, y + 15.0, card_w - 32.0,
                            0.843, 0.855, 0.886, 0.94);
            y += 32.0;
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.075);
            cairo_rectangle(cr, card_x + 14.0, y + 5.0, card_w - 28.0, 1.0);
            cairo_fill(cr);
            y += 11.0;
        }

        for (int i = 0; i < active_menu.count; i++) {
            const SniMenuItem *mi = &active_menu.items[i];
            int ridx = popup_row_count++;
            popup_row_y[ridx] = y;
            if (mi->is_separator) {
                popup_row_h[ridx] = 11.0;
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.075);
                cairo_rectangle(cr, card_x + 14.0, y + 5.0, card_w - 28.0, 1.0);
                cairo_fill(cr);
                y += 11.0;
                continue;
            }
            popup_row_h[ridx] = 32.0;
            bool hov = mi->enabled && popup_hover_row == ridx;
            if (hov) {
                squircle_path(cr, card_x + pad_x, y, card_w - 2.0 * pad_x, 30.0, 7.0);
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.09);
                cairo_fill(cr);
            }

            double row_cy = y + 15.0;
            double text_x = card_x + 16.0;
            if (mi->toggle_type == 1) {
                if (mi->toggle_state == 1) {
                    cairo_set_source_rgba(cr, 0.933, 0.941, 0.961, 0.96);
                    cairo_set_line_width(cr, 1.6);
                    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
                    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
                    cairo_move_to(cr, card_x + 15.0, row_cy);
                    cairo_line_to(cr, card_x + 17.8, row_cy + 2.8);
                    cairo_line_to(cr, card_x + 22.8, row_cy - 3.0);
                    cairo_stroke(cr);
                }
                text_x = card_x + 30.0;
            } else if (mi->toggle_type == 2) {
                if (mi->toggle_state == 1) {
                    cairo_set_source_rgba(cr, 0.235, 0.831, 0.608, 1.0);
                    cairo_arc(cr, card_x + 19.0, row_cy, 3.6, 0, 2 * M_PI);
                    cairo_fill(cr);
                } else {
                    cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.18);
                    cairo_arc(cr, card_x + 19.0, row_cy, 3.4, 0, 2 * M_PI);
                    cairo_fill(cr);
                }
                text_x = card_x + 30.0;
            }

            double max_w = (card_x + card_w) - text_x - (mi->has_submenu ? 26.0 : 16.0);
            double alpha = mi->enabled ? (hov ? 1.0 : 0.92) : 0.38;
            draw_text_ellip(cr, layout, f_item, mi->label, text_x, row_cy, max_w,
                            hov ? 0.933 : 0.843, hov ? 0.941 : 0.855, hov ? 0.961 : 0.886, alpha);

            if (mi->has_submenu) {
                draw_text_ellip(cr, layout, f_item, "›", card_x + card_w - 20.0, row_cy, 0,
                                0.776, 0.788, 0.816, mi->enabled ? 0.80 : 0.35);
            }
            y += 32.0;
        }
    } else if (popup_kind == POPUP_SYSMENU) {
        double y = card_y + 7.0;
        double pad_x = 6.0;
        for (int i = 0; i < sys_item_count; i++) {
            const SysMenuItem *mi = &sys_items[i];
            int ridx = popup_row_count++;
            popup_row_y[ridx] = y;
            if (mi->is_separator) {
                popup_row_h[ridx] = 11.0;
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.075);
                cairo_rectangle(cr, card_x + 14.0, y + 5.0, card_w - 28.0, 1.0);
                cairo_fill(cr);
                y += 11.0;
                continue;
            }
            if (mi->is_header) {
                popup_row_h[ridx] = 22.0;
                draw_text_ellip(cr, layout, f_hdr, mi->label, card_x + 16.0, y + 12.0, card_w - 32.0,
                                0.388, 0.404, 0.451, 0.96);
                y += 22.0;
                continue;
            }
            popup_row_h[ridx] = 32.0;
            bool hov = mi->enabled && popup_hover_row == ridx;
            if (hov) {
                squircle_path(cr, card_x + pad_x, y, card_w - 2.0 * pad_x, 30.0, 7.0);
                cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.09);
                cairo_fill(cr);
            }
            double row_cy = y + 15.0;
            double text_x = card_x + 16.0;
            if (mi->icon != SYSMENU_ICO_NONE) {
                draw_sysmenu_icon(cr, mi->icon, card_x + 23.0, row_cy, hov);
                text_x = card_x + 41.0;
            }
            double max_w = (card_x + card_w) - text_x - 14.0;
            draw_text_ellip(cr, layout, f_item, mi->label, text_x, row_cy, max_w,
                            hov ? 0.933 : 0.843, hov ? 0.941 : 0.855, hov ? 0.961 : 0.886,
                            mi->enabled ? 0.98 : 0.40);
            y += 32.0;
        }
    } else if (popup_kind == POPUP_NET_CARD) {
        double ix = card_x + 14.0;
        double iw = card_w - 28.0;
        double y1 = card_y + 23.0;
        cairo_set_source_rgba(cr, cached_net_up ? 0.235 : 0.961,
                              cached_net_up ? 0.831 : 0.412,
                              cached_net_up ? 0.608 : 0.510, 1.0);
        cairo_arc(cr, ix + 4.0, y1, 3.8, 0, 2 * M_PI);
        cairo_fill(cr);
        double ip_w = measure_text(layout, f_mono, card_net_ip);
        draw_text_ellip(cr, layout, f_ttl, card_net_iface, ix + 15.0, y1, iw - ip_w - 24.0,
                        0.933, 0.941, 0.961, 0.98);
        draw_text_ellip(cr, layout, f_mono, card_net_ip, ix + iw - ip_w, y1, 0,
                        0.933, 0.941, 0.961, 0.95);

        double sep_y = card_y + 40.0;
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.065);
        cairo_rectangle(cr, ix, sep_y, iw, 1.0);
        cairo_fill(cr);

        double y2 = sep_y + 19.0;
        double down_w = measure_text(layout, f_mono, card_net_down_rate);
        draw_text_ellip(cr, layout, f_mono, card_net_up_rate, ix, y2, iw - down_w - 10.0,
                        0.553, 0.569, 0.620, 0.94);
        draw_text_ellip(cr, layout, f_mono, card_net_down_rate, ix + iw - down_w, y2, 0,
                        0.553, 0.569, 0.620, 0.94);
    } else if (popup_kind == POPUP_DICT_CARD) {
        double ix = card_x + 14.0;
        double iw = card_w - 28.0;
        double y1 = card_y + 24.0;
        draw_mic_icon(cr, ix + 6.0, y1, cached_yy_state > 0 ? cached_yy_state : 1, 0.0);
        draw_text_ellip(cr, layout, f_ttl, "YapYap", ix + 20.0, y1, 88.0,
                        0.933, 0.941, 0.961, 0.98);
        double dot_x = ix + 20.0 + measure_text(layout, f_ttl, "YapYap") + 10.0;
        if (cached_yy_state == 2) cairo_set_source_rgba(cr, 0.961, 0.412, 0.510, 1.0);
        else if (cached_yy_state == 3) cairo_set_source_rgba(cr, 0.949, 0.725, 0.286, 1.0);
        else if (cached_yy_state == 1) cairo_set_source_rgba(cr, 0.235, 0.831, 0.608, 1.0);
        else cairo_set_source_rgba(cr, 0.388, 0.404, 0.451, 0.90);
        cairo_arc(cr, dot_x, y1, 3.6, 0, 2 * M_PI);
        cairo_fill(cr);

        // Interactive monochrome porcelain switch on the right
        double sw_w = 42.0, sw_h = 22.0;
        double sw_x = ix + iw - sw_w, sw_y = y1 - sw_h * 0.5;
        dict_sw_x = sw_x - 4.0; dict_sw_y = sw_y - 4.0; dict_sw_w = sw_w + 8.0; dict_sw_h = sw_h + 8.0;
        bool on = (cached_yy_state > 0);
        draw_pill_rect(cr, sw_x, sw_y, sw_w, sw_h);
        if (on) cairo_set_source_rgba(cr, 0.933, 0.941, 0.961, 0.98);
        else cairo_set_source_rgba(cr, 0.137, 0.149, 0.188, 1.0);
        cairo_fill_preserve(cr);
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, on ? 0.32 : (popup_hover_ctrl ? 0.22 : 0.13));
        cairo_set_line_width(cr, 1.0);
        cairo_stroke(cr);
        double knob_x = on ? (sw_x + sw_w - 11.0) : (sw_x + 11.0);
        cairo_arc(cr, knob_x, y1, 7.5, 0, 2 * M_PI);
        if (on) cairo_set_source_rgba(cr, 0.063, 0.071, 0.094, 1.0);
        else cairo_set_source_rgba(cr, 0.608, 0.627, 0.682, 1.0);
        cairo_fill(cr);

        double sep_y = card_y + 44.0;
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.065);
        cairo_rectangle(cr, ix, sep_y, iw, 1.0);
        cairo_fill(cr);

        double y2 = sep_y + 21.0;
        double cw_cap = measure_text(layout, f_mono, card_yy_chord) + 14.0;
        squircle_path(cr, ix, y2 - 11.0, cw_cap, 22.0, 6.0);
        cairo_set_source_rgba(cr, 0.063, 0.071, 0.094, 0.96);
        cairo_fill_preserve(cr);
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.10);
        cairo_set_line_width(cr, 1.0);
        cairo_stroke(cr);
        draw_text_ellip(cr, layout, f_mono, card_yy_chord, ix + 7.0, y2, cw_cap - 10.0,
                        0.773, 0.784, 0.824, 0.96);

        double max_hw = iw - cw_cap - 12.0;
        double hw_txt = measure_text(layout, f_sub, card_yy_host);
        if (hw_txt > max_hw) hw_txt = max_hw;
        draw_text_ellip(cr, layout, f_sub, card_yy_host, ix + iw - hw_txt, y2, max_hw,
                        0.553, 0.569, 0.620, 0.95);
    } else if (popup_kind == POPUP_GAUGE) {
        double ix = card_x + 12.0;
        double cy = card_y + card_h * 0.5;
        bool is_b = popup_gauge_is_bright;
        int pct = is_b ? cached_bright_pct : cached_vol_pct;
        bool avail = (pct >= 0);
        bool muted = (!is_b && (cached_vol_muted || pct == 0));

        // Left icon / mute button
        gauge_btn_x = ix; gauge_btn_y = cy - 14.0; gauge_btn_w = 28.0; gauge_btn_h = 28.0;
        if (!is_b && ptr_surface == popup_surface && hit_rect(ptr_x, ptr_y, gauge_btn_x, gauge_btn_y, gauge_btn_w, gauge_btn_h)) {
            squircle_path(cr, gauge_btn_x, gauge_btn_y, gauge_btn_w, gauge_btn_h, 7.0);
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.09);
            cairo_fill(cr);
        }
        if (is_b) {
            draw_sun_icon(cr, ix + 14.0, cy, pct);
        } else {
            draw_speaker_icon(cr, ix + 7.5, cy, pct, muted);
        }

        // Right percentage text
        char vtxt[16];
        if (avail) snprintf(vtxt, sizeof(vtxt), "%d%%", pct);
        else snprintf(vtxt, sizeof(vtxt), "—");
        double val_w = 36.0;
        double val_x = card_x + card_w - 12.0 - val_w;
        double tw = measure_text(layout, f_mono, vtxt);
        draw_text_ellip(cr, layout, f_mono, vtxt, val_x + val_w - tw, cy, 0,
                        0.933, 0.941, 0.961, avail ? 0.96 : 0.45);

        // Capsule slider gauge in middle
        double gx = ix + 34.0;
        double gw = (val_x - 8.0) - gx;
        double track_h = (popup_dragging || popup_hover_ctrl) ? 8.0 : 6.0;
        double track_y = cy - track_h * 0.5;
        gauge_track_x = gx; gauge_track_y = cy - 14.0; gauge_track_w = gw; gauge_track_h = 28.0;

        draw_pill_rect(cr, gx, track_y, gw, track_h);
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.12);
        cairo_fill(cr);

        double frac = avail ? ((double)pct / 100.0) : 0.0;
        if (muted) frac = 0.0;
        if (frac < 0.0) frac = 0.0;
        if (frac > 1.0) frac = 1.0;
        double fill_w = gw * frac;
        if (fill_w > 1.0) {
            draw_pill_rect(cr, gx, track_y, fill_w < track_h ? track_h : fill_w, track_h);
            if (is_b) cairo_set_source_rgba(cr, 0.949, 0.725, 0.286, 0.96);
            else cairo_set_source_rgba(cr, 0.933, 0.941, 0.961, 0.96);
            cairo_fill(cr);
        }

        if (avail) {
            double kx = gx + fill_w;
            if (kx < gx + 6.0) kx = gx + 6.0;
            if (kx > gx + gw - 6.0) kx = gx + gw - 6.0;
            double kr = (popup_dragging || popup_hover_ctrl) ? 6.5 : 5.5;
            cairo_arc(cr, kx, cy, kr, 0, 2 * M_PI);
            cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.98);
            cairo_fill_preserve(cr);
            cairo_set_source_rgba(cr, 0.09, 0.10, 0.14, 0.85);
            cairo_set_line_width(cr, 1.4);
            cairo_stroke(cr);
        }
    }

    cairo_restore(cr);

    pango_font_description_free(f_item);
    pango_font_description_free(f_hdr);
    pango_font_description_free(f_ttl);
    pango_font_description_free(f_sub);
    pango_font_description_free(f_mono);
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
    (void)data; (void)xp; (void)y;
    popup_pos_x = x;
    popup_has_pos = true;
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

static bool popup_open_surface(PopupKind kind, const char *tag, double anchor_x,
                               double card_w, double card_h, bool grab, bool is_hover, bool is_hud) {
    if (!xdg_wm_base || !compositor || !layer_surface) return false;
    notify_popover_ipc("close");
    popup_close();

    popup_kind = kind;
    popup_anchor_x = anchor_x;
    popup_grabbed = grab;
    popup_is_hover = is_hover;
    popup_is_hud = is_hud;
    popup_last_act_ms = now_monotonic_ms();
    snprintf(popup_tag, sizeof(popup_tag), "%s", tag ? tag : "");

    popup_w = (uint32_t)ceil(card_w + 2.0 * POPUP_SHADOW_X);
    popup_h = (uint32_t)ceil(card_h + POPUP_SHADOW_TOP + POPUP_BEAK_H + POPUP_SHADOW_BOT);

    popup_surface = wl_compositor_create_surface(compositor);
    if (!popup_surface) {
        popup_kind = POPUP_NONE;
        return false;
    }
    if (viewporter) popup_viewport = wp_viewporter_get_viewport(viewporter, popup_surface);

    popup_xdg_surface = xdg_wm_base_get_xdg_surface(xdg_wm_base, popup_surface);
    xdg_surface_add_listener(popup_xdg_surface, &popup_xdg_surface_listener, NULL);

    struct xdg_positioner *pos = xdg_wm_base_create_positioner(xdg_wm_base);
    int32_t ax = (int32_t)llround(anchor_x) - 14;
    if (ax < 0) ax = 0;
    xdg_positioner_set_size(pos, (int32_t)popup_w, (int32_t)popup_h);
    xdg_positioner_set_anchor_rect(pos, ax, 0, 28, (int32_t)logical_h);
    xdg_positioner_set_anchor(pos, XDG_POSITIONER_ANCHOR_TOP);
    xdg_positioner_set_gravity(pos, XDG_POSITIONER_GRAVITY_TOP);
    xdg_positioner_set_offset(pos, 0, (int32_t)POPUP_SHADOW_BOT - 3);
    xdg_positioner_set_constraint_adjustment(
        pos,
        XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_SLIDE_X |
        XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_FLIP_Y |
        XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_RESIZE_Y);

    popup_xdg_popup = xdg_surface_get_popup(popup_xdg_surface, NULL, pos);
    xdg_positioner_destroy(pos);
    xdg_popup_add_listener(popup_xdg_popup, &popup_xdg_popup_listener, NULL);
    zwlr_layer_surface_v1_get_popup(layer_surface, popup_xdg_popup);
    if (grab && seat && last_btn_serial) {
        xdg_popup_grab(popup_xdg_popup, seat, last_btn_serial);
    }

    popup_open = true;
    popup_configured = false;
    popup_needs_redraw = true;
    popup_hover_row = -1;
    popup_has_pos = false;
    wl_surface_commit(popup_surface);
    wl_display_flush(display);
    return true;
}

static bool was_just_closed(const char *tag) {
    return tag && last_closed_popup_tag[0] &&
           strcmp(last_closed_popup_tag, tag) == 0 &&
           (now_monotonic_ms() - last_closed_popup_ms) < 240;
}

static void open_sys_menu(TrayKind kind, double anchor_x) {
    char tag[48];
    snprintf(tag, sizeof(tag), "sysmenu:%d", (int)kind);
    if (was_just_closed(tag)) {
        last_closed_popup_tag[0] = '\0';
        return;
    }

    sys_item_count = 0;
    sys_menu_tray_kind = kind;

    if (kind == TRAY_DICTATION) {
        read_dictation_state();
        SysMenuItem *a = &sys_items[sys_item_count++];
        memset(a, 0, sizeof(*a));
        snprintf(a->label, sizeof(a->label), cached_yy_state > 0 ? "Stop Dictation" : "Start Dictation");
        snprintf(a->action, sizeof(a->action), "cmd");
        snprintf(a->arg, sizeof(a->arg), cached_yy_state > 0 ? "ferrite-yapyap stop" : "ferrite-yapyap start");
        a->icon = SYSMENU_ICO_MIC;
        a->enabled = true;

        SysMenuItem *s = &sys_items[sys_item_count++];
        memset(s, 0, sizeof(*s));
        s->is_separator = true;

        SysMenuItem *b = &sys_items[sys_item_count++];
        memset(b, 0, sizeof(*b));
        snprintf(b->label, sizeof(b->label), "Dictation Settings");
        snprintf(b->action, sizeof(b->action), "cmd");
        snprintf(b->arg, sizeof(b->arg), "ferrite-settings --page dictation");
        b->icon = SYSMENU_ICO_SHORTCUTS;
        b->enabled = true;
    } else if (kind == TRAY_NETWORK) {
        refresh_card_network();
        SysMenuItem *a = &sys_items[sys_item_count++];
        memset(a, 0, sizeof(*a));
        snprintf(a->label, sizeof(a->label), "Copy IPv4");
        snprintf(a->action, sizeof(a->action), "copy-ip");
        a->icon = SYSMENU_ICO_NETWORK;
        a->enabled = (strcmp(card_net_ip, "—") != 0);

        SysMenuItem *b = &sys_items[sys_item_count++];
        memset(b, 0, sizeof(*b));
        snprintf(b->label, sizeof(b->label), "Network & Drives…");
        snprintf(b->action, sizeof(b->action), "cmd");
        snprintf(b->arg, sizeof(b->arg), "ferrite-settings --page network");
        b->icon = SYSMENU_ICO_NETWORK;
        b->enabled = true;

        SysMenuItem *s = &sys_items[sys_item_count++];
        memset(s, 0, sizeof(*s));
        s->is_separator = true;

        SysMenuItem *c = &sys_items[sys_item_count++];
        memset(c, 0, sizeof(*c));
        snprintf(c->label, sizeof(c->label), "System Sensors");
        snprintf(c->action, sizeof(c->action), "cmd");
        snprintf(c->arg, sizeof(c->arg), "ferrite-settings --page sensors");
        c->icon = SYSMENU_ICO_SENSORS;
        c->enabled = true;
    } else if (kind == TRAY_BRIGHTNESS) {
        SysMenuItem *a = &sys_items[sys_item_count++];
        memset(a, 0, sizeof(*a));
        snprintf(a->label, sizeof(a->label), "Rescan Monitor");
        snprintf(a->action, sizeof(a->action), "cmd");
        snprintf(a->arg, sizeof(a->arg), "ferrite-settings --ddc-probe");
        a->icon = SYSMENU_ICO_REFRESH;
        a->enabled = true;

        SysMenuItem *s = &sys_items[sys_item_count++];
        memset(s, 0, sizeof(*s));
        s->is_separator = true;

        SysMenuItem *b = &sys_items[sys_item_count++];
        memset(b, 0, sizeof(*b));
        snprintf(b->label, sizeof(b->label), "Display Settings");
        snprintf(b->action, sizeof(b->action), "cmd");
        snprintf(b->arg, sizeof(b->arg), "ferrite-settings --page display");
        b->icon = SYSMENU_ICO_DISPLAY;
        b->enabled = true;
    } else if (kind == TRAY_VOLUME) {
        read_volume();
        bool muted = (cached_vol_muted || cached_vol_pct == 0);
        SysMenuItem *a = &sys_items[sys_item_count++];
        memset(a, 0, sizeof(*a));
        snprintf(a->label, sizeof(a->label), muted ? "Unmute" : "Mute");
        snprintf(a->action, sizeof(a->action), "toggle-mute");
        a->icon = muted ? SYSMENU_ICO_SOUND : SYSMENU_ICO_SOUND_MUTED;
        a->enabled = true;

        populate_sound_outputs();

        SysMenuItem *s = &sys_items[sys_item_count++];
        memset(s, 0, sizeof(*s));
        s->is_separator = true;

        SysMenuItem *b = &sys_items[sys_item_count++];
        memset(b, 0, sizeof(*b));
        snprintf(b->label, sizeof(b->label), "Sound Settings");
        snprintf(b->action, sizeof(b->action), "cmd");
        snprintf(b->arg, sizeof(b->arg), "ferrite-settings --page sound");
        b->icon = SYSMENU_ICO_SOUND;
        b->enabled = true;
    }

    double card_h = 14.0;
    double card_w = 248.0;
    cairo_surface_t *tmp = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 1, 1);
    cairo_t *tcr = cairo_create(tmp);
    PangoLayout *layout = pango_cairo_create_layout(tcr);
    PangoFontDescription *f_item = pango_font_description_from_string("Inter Medium 9.5");
    for (int i = 0; i < sys_item_count; i++) {
        if (sys_items[i].is_separator) card_h += 11.0;
        else if (sys_items[i].is_header) card_h += 22.0;
        else {
            card_h += 32.0;
            double lw = measure_text(layout, f_item, sys_items[i].label) + 60.0;
            if (lw > card_w) card_w = lw;
        }
    }
    pango_font_description_free(f_item);
    g_object_unref(layout);
    cairo_destroy(tcr);
    cairo_surface_destroy(tmp);
    if (card_w > 320.0) card_w = 320.0;
    popup_open_surface(POPUP_SYSMENU, tag, anchor_x, card_w, card_h, true, false, false);
}

static void open_net_card(double anchor_x) {
    if (was_just_closed("card:net")) {
        last_closed_popup_tag[0] = '\0';
        return;
    }
    refresh_card_network();
    popup_open_surface(POPUP_NET_CARD, "card:net", anchor_x, 252.0, 74.0, true, false, false);
}

static void open_dict_card(double anchor_x) {
    if (was_just_closed("card:dict")) {
        last_closed_popup_tag[0] = '\0';
        return;
    }
    refresh_card_dictation();
    popup_open_surface(POPUP_DICT_CARD, "card:dict", anchor_x, 252.0, 82.0, true, false, false);
}

static void open_gauge_popup(bool is_bright, double anchor_x, bool grab, bool is_hover, bool is_hud) {
    const char *tag = is_bright ? "gauge:bright" : "gauge:vol";
    if (grab && was_just_closed(tag)) {
        last_closed_popup_tag[0] = '\0';
        return;
    }
    if (is_bright) read_brightness();
    else read_volume();
    popup_gauge_is_bright = is_bright;
    if (popup_open && popup_kind == POPUP_GAUGE && strcmp(popup_tag, tag) == 0 && !grab) {
        popup_last_act_ms = now_monotonic_ms();
        popup_needs_redraw = true;
        return;
    }
    popup_open_surface(POPUP_GAUGE, tag, anchor_x, 246.0, 48.0, grab, is_hover, is_hud);
}

static void apply_gauge_at_x(double px, bool force_ddc) {
    if (gauge_track_w <= 1.0) return;
    double f = (px - gauge_track_x) / gauge_track_w;
    if (f < 0.0) f = 0.0;
    if (f > 1.0) f = 1.0;
    int pct = (int)llround(f * 100.0);
    if (!popup_gauge_is_bright) {
        set_volume_pct(pct);
        popup_needs_redraw = true;
    } else {
        cached_bright_pct = pct;
        needs_redraw = true;
        popup_needs_redraw = true;
        uint64_t now = now_monotonic_ms();
        if (force_ddc || now - last_ddc_set_ms >= 90) {
            last_ddc_set_ms = now;
            char cmd[96];
            snprintf(cmd, sizeof(cmd), "ferrite-settings --ddc-set %d", pct);
            spawn_cmd(cmd);
        }
    }
}

static void on_sni_change(void) {
    needs_redraw = true;
}

static void on_sni_menu_ready(const SniMenu *menu) {
    if (!menu || !xdg_wm_base || !compositor || !layer_surface) return;
    active_menu = *menu;

    cairo_surface_t *tmp = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 1, 1);
    cairo_t *tcr = cairo_create(tmp);
    PangoLayout *layout = pango_cairo_create_layout(tcr);
    PangoFontDescription *f_item = pango_font_description_from_string("Inter Medium 9.5");

    double card_w = 216.0;
    double card_h = 14.0;
    if (active_menu.stack_depth > 0) {
        card_h += 32.0 + 11.0;
    }
    for (int i = 0; i < active_menu.count; i++) {
        const SniMenuItem *mi = &active_menu.items[i];
        if (mi->is_separator) {
            card_h += 11.0;
            continue;
        }
        card_h += 32.0;
        double lw = measure_text(layout, f_item, mi->label);
        double extra = 34.0 + (mi->toggle_type ? 16.0 : 0.0) + (mi->has_submenu ? 18.0 : 0.0);
        if (lw + extra > card_w) card_w = lw + extra;
    }

    pango_font_description_free(f_item);
    g_object_unref(layout);
    cairo_destroy(tcr);
    cairo_surface_destroy(tmp);

    if (card_w > 340.0) card_w = 340.0;
    if (card_h > 480.0) card_h = 480.0;
    popup_open_surface(POPUP_SNI, "sni", active_menu.anchor_x, card_w, card_h, true, false, false);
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
    double ax = 0.0;
    if (ptr_surface == surface) {
        for (int i = 0; i < n_tray; i++) {
            if ((tray[i].kind == TRAY_VOLUME || tray[i].kind == TRAY_BRIGHTNESS) &&
                hit_rect(ptr_x, ptr_y, tray[i].x, tray[i].y, tray[i].w, tray[i].h)) {
                found = (int)tray[i].kind;
                ax = tray[i].x + tray[i].w * 0.5;
                break;
            }
        }
    }
    if (found != hover_tray_kind) {
        hover_tray_kind = found;
        hover_anchor_x = ax;
        hover_enter_ms = (found >= 0) ? now_monotonic_ms() : 0;
        hover_pop_triggered = false;
        if (found >= 0 && popup_open && popup_is_hover) {
            popup_last_act_ms = now_monotonic_ms();
        }
    } else if (found >= 0) {
        hover_anchor_x = ax;
        if (popup_open && popup_is_hover) {
            popup_last_act_ms = now_monotonic_ms();
        }
    }
}

static bool ptr_in_popup_card(double x, double y) {
    double cw = (double)popup_w - 2.0 * POPUP_SHADOW_X;
    double ch = (double)popup_h - POPUP_SHADOW_TOP - POPUP_BEAK_H - POPUP_SHADOW_BOT;
    return hit_rect(x, y, POPUP_SHADOW_X, POPUP_SHADOW_TOP, cw, ch);
}

static void ptr_enter(void *data, struct wl_pointer *p, uint32_t serial,
                      struct wl_surface *s, wl_fixed_t sx, wl_fixed_t sy) {
    (void)data; (void)p; (void)serial;
    ptr_surface = s;
    ptr_x = wl_fixed_to_double(sx);
    ptr_y = wl_fixed_to_double(sy);
    if (s == popup_surface) {
        popup_last_act_ms = now_monotonic_ms();
        popup_hover_row = ptr_in_popup_card(ptr_x, ptr_y) ? find_popup_row_at(ptr_y) : -1;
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
        popup_hover_ctrl = false;
        popup_last_act_ms = now_monotonic_ms();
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
        popup_last_act_ms = now_monotonic_ms();
        if (popup_kind == POPUP_GAUGE) {
            if (popup_dragging) {
                apply_gauge_at_x(ptr_x, false);
            } else {
                bool hc = hit_rect(ptr_x, ptr_y, gauge_track_x, gauge_track_y, gauge_track_w, gauge_track_h) ||
                          hit_rect(ptr_x, ptr_y, gauge_btn_x, gauge_btn_y, gauge_btn_w, gauge_btn_h);
                if (hc != popup_hover_ctrl) {
                    popup_hover_ctrl = hc;
                    popup_needs_redraw = true;
                }
            }
        } else if (popup_kind == POPUP_DICT_CARD) {
            bool hc = hit_rect(ptr_x, ptr_y, dict_sw_x, dict_sw_y, dict_sw_w, dict_sw_h);
            if (hc != popup_hover_ctrl) {
                popup_hover_ctrl = hc;
                popup_needs_redraw = true;
            }
        } else {
            int r = ptr_in_popup_card(ptr_x, ptr_y) ? find_popup_row_at(ptr_y) : -1;
            if (r != popup_hover_row) {
                popup_hover_row = r;
                popup_needs_redraw = true;
            }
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
        if (popup_open && ptr_surface == popup_surface && popup_kind == POPUP_GAUGE && button == BTN_LEFT) {
            if (hit_rect(ptr_x, ptr_y, gauge_track_x, gauge_track_y, gauge_track_w, gauge_track_h)) {
                popup_dragging = true;
                popup_last_act_ms = now_monotonic_ms();
                apply_gauge_at_x(ptr_x, false);
            }
        }
        return;
    }
    if (state != WL_POINTER_BUTTON_STATE_RELEASED) return;
    last_btn_serial = serial;

    // 0. Unified Native Wayland Popup interaction
    if (popup_open && ptr_surface == popup_surface) {
        if (popup_dragging) {
            popup_dragging = false;
            apply_gauge_at_x(ptr_x, true);
            return;
        }
        // Clicking in the transparent shadow margin outside the card dismisses immediately
        if (!ptr_in_popup_card(ptr_x, ptr_y)) {
            popup_close();
            return;
        }
        if (popup_kind == POPUP_SNI) {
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
        } else if (popup_kind == POPUP_SYSMENU) {
            if (button == BTN_LEFT) {
                int r = find_popup_row_at(ptr_y);
                if (r >= 0 && r < sys_item_count) {
                    SysMenuItem mi = sys_items[r];
                    if (!mi.is_separator && !mi.is_header && mi.enabled) {
                        popup_close();
                        if (strcmp(mi.action, "cmd") == 0) {
                            spawn_cmd(mi.arg);
                        } else if (strcmp(mi.action, "toggle-mute") == 0) {
                            toggle_mute_volume();
                        } else if (strcmp(mi.action, "copy-ip") == 0 && strcmp(card_net_ip, "—") != 0) {
                            char cbuf[128];
                            snprintf(cbuf, sizeof(cbuf), "printf '%%s' '%s' | wl-copy", card_net_ip);
                            spawn_cmd(cbuf);
                        } else if (strcmp(mi.action, "set-output") == 0) {
                            char cbuf[128];
                            snprintf(cbuf, sizeof(cbuf), "ferrite-settings --set-output %s", mi.arg);
                            spawn_cmd(cbuf);
                        }
                    }
                }
            } else {
                popup_close();
            }
            return;
        } else if (popup_kind == POPUP_DICT_CARD) {
            if (button == BTN_LEFT && hit_rect(ptr_x, ptr_y, dict_sw_x, dict_sw_y, dict_sw_w, dict_sw_h)) {
                bool want_on = (cached_yy_state == 0);
                cached_yy_state = want_on ? 1 : 0;
                needs_redraw = true;
                popup_needs_redraw = true;
                spawn_cmd(want_on ? "ferrite-yapyap start" : "ferrite-yapyap stop");
            } else if (button == BTN_RIGHT) {
                double ax = popup_anchor_x;
                open_sys_menu(TRAY_DICTATION, ax);
            }
            return;
        } else if (popup_kind == POPUP_NET_CARD) {
            if (button == BTN_RIGHT) {
                double ax = popup_anchor_x;
                open_sys_menu(TRAY_NETWORK, ax);
            } else if (button == BTN_LEFT && strcmp(card_net_ip, "—") != 0) {
                char cbuf[128];
                snprintf(cbuf, sizeof(cbuf), "printf '%%s' '%s' | wl-copy", card_net_ip);
                spawn_cmd(cbuf);
                popup_close();
            }
            return;
        } else if (popup_kind == POPUP_GAUGE) {
            if (button == BTN_RIGHT) {
                double ax = popup_anchor_x;
                TrayKind tk = popup_gauge_is_bright ? TRAY_BRIGHTNESS : TRAY_VOLUME;
                open_sys_menu(tk, ax);
            } else if (button == BTN_LEFT && !popup_gauge_is_bright &&
                       hit_rect(ptr_x, ptr_y, gauge_btn_x, gauge_btn_y, gauge_btn_w, gauge_btn_h)) {
                toggle_mute_volume();
                popup_needs_redraw = true;
            }
            return;
        }
        return;
    }

    if (popup_open) {
        popup_close();
    }
    notify_popover_ipc("close");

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

    // 3. Built-in System Tray pills (100% instant native xdg_popup menus, cards, and gauges):
    for (int i = 0; i < n_tray; i++) {
        if (!hit_rect(ptr_x, ptr_y, tray[i].x, tray[i].y, tray[i].w, tray[i].h)) continue;
        double anchor_x = tray[i].x + tray[i].w * 0.5;

        if (button == BTN_RIGHT) {
            if (tray[i].kind == TRAY_DICTATION || tray[i].kind == TRAY_NETWORK ||
                tray[i].kind == TRAY_BRIGHTNESS || tray[i].kind == TRAY_VOLUME) {
                open_sys_menu(tray[i].kind, anchor_x);
                return;
            }
        } else if (button == BTN_MIDDLE) {
            if (tray[i].kind == TRAY_VOLUME) {
                open_gauge_popup(false, anchor_x, true, false, false);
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
                    open_gauge_popup(true, anchor_x, true, false, false);
                    break;
                case TRAY_NETWORK:
                    open_net_card(anchor_x);
                    break;
                case TRAY_DICTATION:
                    open_dict_card(anchor_x);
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
    if (axis != WL_POINTER_AXIS_VERTICAL_SCROLL) return;
    double dv = wl_fixed_to_double(val);
    if (popup_open && ptr_surface == popup_surface && popup_kind == POPUP_GAUGE) {
        popup_last_act_ms = now_monotonic_ms();
        int step = (dv < 0) ? 5 : -5;
        if (!popup_gauge_is_bright) {
            bump_volume(step);
            popup_needs_redraw = true;
        } else {
            if (cached_bright_pct < 0) read_brightness();
            int nv = (cached_bright_pct >= 0 ? cached_bright_pct : 50) + step;
            if (nv < 0) nv = 0;
            if (nv > 100) nv = 100;
            cached_bright_pct = nv;
            needs_redraw = true;
            popup_needs_redraw = true;
            uint64_t now_ms = now_monotonic_ms();
            if (now_ms - last_ddc_bump_ms >= 90) {
                last_ddc_bump_ms = now_ms;
                char cmd[96];
                snprintf(cmd, sizeof(cmd), "ferrite-settings --ddc-set %d", nv);
                spawn_cmd(cmd);
            }
        }
        return;
    }
    if (ptr_surface != surface) return;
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
        double anchor_x = tray[i].x + tray[i].w * 0.5;
        if (tray[i].kind == TRAY_VOLUME) {
            bump_volume(dv < 0 ? 5 : -5);
            open_gauge_popup(false, anchor_x, false, false, true);
            return;
        }
        if (tray[i].kind == TRAY_BRIGHTNESS) {
            uint64_t now_ms = now_monotonic_ms();
            if (now_ms - last_ddc_bump_ms >= 90) {
                last_ddc_bump_ms = now_ms;
                spawn_cmd(dv < 0 ? "ferrite-settings --ddc-bump 5" : "ferrite-settings --ddc-bump -5");
            }
            if (cached_bright_pct >= 0) {
                int nv = cached_bright_pct + (dv < 0 ? 5 : -5);
                if (nv < 0) nv = 0;
                if (nv > 100) nv = 100;
                cached_bright_pct = nv;
                needs_redraw = true;
            }
            open_gauge_popup(true, anchor_x, false, false, true);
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
        if (popup_open && !popup_grabbed && timeout_ms > 80) timeout_ms = 80;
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
        if (popup_open && !popup_grabbed && timeout_ms > 80) timeout_ms = 80;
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
                    if (popup_open && popup_kind == POPUP_DICT_CARD) popup_needs_redraw = true;
                }
            }
            if (check_ddc) {
                int pb = cached_bright_pct;
                read_brightness();
                if (cached_bright_pct != pb) {
                    needs_redraw = true;
                    if (popup_open && popup_kind == POPUP_GAUGE && popup_gauge_is_bright) popup_needs_redraw = true;
                }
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

        if (hover_tray_kind >= 0 && !hover_pop_triggered && (!popup_open || !popup_grabbed)) {
            if (now_monotonic_ms() - hover_enter_ms >= 200) {
                hover_pop_triggered = true;
                open_gauge_popup(hover_tray_kind == TRAY_BRIGHTNESS, hover_anchor_x, false, true, false);
            }
        }
        if (popup_open && !popup_grabbed && !popup_dragging && ptr_surface != popup_surface) {
            uint64_t idle_ms = now_monotonic_ms() - popup_last_act_ms;
            if (popup_is_hover && hover_tray_kind < 0 && idle_ms >= 320) {
                popup_close();
            } else if (popup_is_hud && idle_ms >= 1500) {
                popup_close();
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
            if (popup_open) {
                if (popup_kind == POPUP_NET_CARD) {
                    refresh_card_network();
                    popup_needs_redraw = true;
                } else if (popup_kind == POPUP_DICT_CARD || popup_kind == POPUP_GAUGE) {
                    popup_needs_redraw = true;
                }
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
