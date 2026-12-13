// ferrite-winctl: macOS-style window & app lifecycle helper for Ferrite OS (labwc).
//
// Commands:
//   ferrite-winctl close-tab     (Super+W)  Close active tab in tabbed apps (or close window)
//   ferrite-winctl close-window  (Super+Shift+W) Close the focused window
//   ferrite-winctl quit-app      (Super+Q)  Quit the entire focused app (all windows)
//   ferrite-winctl list                     Print open Wayland toplevels
#define _GNU_SOURCE
#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>

#include "virtual-keyboard-unstable-v1-client-protocol.h"
#include "wlr-foreign-toplevel-management-unstable-v1-client-protocol.h"

#define MAX_TOPLEVELS 64

typedef struct {
    struct zwlr_foreign_toplevel_handle_v1 *handle;
    char app_id[128];
    char title[256];
    bool activated;
    bool pending_activated;
    bool closed;
} Toplevel;

static struct wl_display *g_display = NULL;
static struct wl_seat *g_seat = NULL;
static struct zwlr_foreign_toplevel_manager_v1 *g_tl_mgr = NULL;
static struct zwp_virtual_keyboard_manager_v1 *g_vk_mgr = NULL;

static Toplevel g_wins[MAX_TOPLEVELS];
static int g_nwins = 0;

static uint32_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint32_t)(ts.tv_sec * 1000ULL + ts.tv_nsec / 1000000ULL);
}

static bool str_contains_ci(const char *hay, const char *needle) {
    if (!hay || !needle || !*needle) return false;
    size_t nlen = strlen(needle);
    for (const char *p = hay; *p; p++) {
        size_t i = 0;
        while (i < nlen && p[i] && tolower((unsigned char)p[i]) == tolower((unsigned char)needle[i])) {
            i++;
        }
        if (i == nlen) return true;
    }
    return false;
}

static bool matches_any(const char *app_id, const char *const *patterns) {
    if (!app_id || !*app_id) return false;
    for (int i = 0; patterns[i]; i++) {
        if (str_contains_ci(app_id, patterns[i])) return true;
    }
    return false;
}

static bool is_chromium_browser(const char *app_id) {
    static const char *const pats[] = {
        "helium", "chromium", "chrome", "brave", "vivaldi", "microsoft-edge", NULL
    };
    return matches_any(app_id, pats);
}

static bool is_tabbed_app(const char *app_id) {
    if (is_chromium_browser(app_id)) return true;
    static const char *const pats[] = {
        "firefox", "zen", "librewolf", "epiphany", "falkon", "qutebrowser",
        "thunar", "nautilus", "dolphin", "nemo", "pcmanfm",
        "antigravity", "code", "codium", "zed", "sublime", "gedit", "kate", "mousepad",
        NULL
    };
    return matches_any(app_id, pats);
}

static bool is_ctrl_q_app(const char *app_id) {
    static const char *const pats[] = {
        "chatgpt", "claude", "antigravity", "super-harness", "superharness",
        "code", "codium", "firefox", "zen", "librewolf",
        "thunar", "nautilus", "dolphin", "gedit", "kate",
        "localsend", "gimp", "inkscape", "soffice", "libreoffice",
        NULL
    };
    return matches_any(app_id, pats);
}

// ---------------- Foreign Toplevel Management ----------------

static Toplevel *find_tl(struct zwlr_foreign_toplevel_handle_v1 *h) {
    for (int i = 0; i < g_nwins; i++) {
        if (g_wins[i].handle == h) return &g_wins[i];
    }
    return NULL;
}

static void tl_title(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, const char *title) {
    (void)d;
    Toplevel *t = find_tl(h);
    if (t && title) snprintf(t->title, sizeof(t->title), "%s", title);
}

static void tl_app_id(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, const char *app_id) {
    (void)d;
    Toplevel *t = find_tl(h);
    if (t && app_id) snprintf(t->app_id, sizeof(t->app_id), "%s", app_id);
}

static void tl_output_enter(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_output *o) {
    (void)d; (void)h; (void)o;
}

static void tl_output_leave(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_output *o) {
    (void)d; (void)h; (void)o;
}

static void tl_state(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_array *states) {
    (void)d;
    Toplevel *t = find_tl(h);
    if (!t) return;
    t->pending_activated = false;
    uint32_t *st;
    wl_array_for_each(st, states) {
        if (*st == ZWLR_FOREIGN_TOPLEVEL_HANDLE_V1_STATE_ACTIVATED) {
            t->pending_activated = true;
        }
    }
}

static void tl_done(void *d, struct zwlr_foreign_toplevel_handle_v1 *h) {
    (void)d;
    Toplevel *t = find_tl(h);
    if (t) t->activated = t->pending_activated;
}

static void tl_closed(void *d, struct zwlr_foreign_toplevel_handle_v1 *h) {
    (void)d;
    Toplevel *t = find_tl(h);
    if (t) {
        t->closed = true;
        t->activated = false;
    }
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

static void mgr_toplevel(void *d, struct zwlr_foreign_toplevel_manager_v1 *mgr,
                         struct zwlr_foreign_toplevel_handle_v1 *h) {
    (void)d; (void)mgr;
    if (g_nwins >= MAX_TOPLEVELS) {
        zwlr_foreign_toplevel_handle_v1_destroy(h);
        return;
    }
    Toplevel *t = &g_wins[g_nwins++];
    memset(t, 0, sizeof(*t));
    t->handle = h;
    zwlr_foreign_toplevel_handle_v1_add_listener(h, &tl_listener, NULL);
}

static void mgr_finished(void *d, struct zwlr_foreign_toplevel_manager_v1 *mgr) {
    (void)d; (void)mgr;
}

static const struct zwlr_foreign_toplevel_manager_v1_listener mgr_listener = {
    .toplevel = mgr_toplevel,
    .finished = mgr_finished,
};

static void reg_global(void *d, struct wl_registry *reg, uint32_t name,
                       const char *iface, uint32_t ver) {
    (void)d;
    if (strcmp(iface, wl_seat_interface.name) == 0 && !g_seat) {
        g_seat = wl_registry_bind(reg, name, &wl_seat_interface, ver < 7 ? ver : 7);
    } else if (strcmp(iface, zwlr_foreign_toplevel_manager_v1_interface.name) == 0 && !g_tl_mgr) {
        uint32_t bv = ver < 3 ? ver : 3;
        g_tl_mgr = wl_registry_bind(reg, name, &zwlr_foreign_toplevel_manager_v1_interface, bv);
        zwlr_foreign_toplevel_manager_v1_add_listener(g_tl_mgr, &mgr_listener, NULL);
    } else if (strcmp(iface, zwp_virtual_keyboard_manager_v1_interface.name) == 0 && !g_vk_mgr) {
        g_vk_mgr = wl_registry_bind(reg, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
    }
}

static void reg_remove(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }

static const struct wl_registry_listener reg_listener = {
    .global = reg_global,
    .global_remove = reg_remove,
};

// ---------------- Virtual Keyboard Shortcut Sender ----------------

static bool send_shortcut(uint32_t keycode, bool ctrl, bool shift) {
    if (!g_display || !g_seat || !g_vk_mgr) return false;

    struct xkb_context *xkb_ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    if (!xkb_ctx) return false;

    struct xkb_rule_names names = {
        .rules = "evdev",
        .model = "pc105",
        .layout = "us",
        .variant = "",
        .options = "",
    };
    struct xkb_keymap *keymap = xkb_keymap_new_from_names(xkb_ctx, &names, XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!keymap) {
        xkb_context_unref(xkb_ctx);
        return false;
    }

    uint32_t mods = 0;
    if (ctrl) {
        xkb_mod_index_t idx = xkb_keymap_mod_get_index(keymap, XKB_MOD_NAME_CTRL);
        if (idx != XKB_MOD_INVALID) mods |= (1u << idx);
    }
    if (shift) {
        xkb_mod_index_t idx = xkb_keymap_mod_get_index(keymap, XKB_MOD_NAME_SHIFT);
        if (idx != XKB_MOD_INVALID) mods |= (1u << idx);
    }

    char *km_str = xkb_keymap_get_as_string(keymap, XKB_KEYMAP_FORMAT_TEXT_V1);
    xkb_keymap_unref(keymap);
    xkb_context_unref(xkb_ctx);
    if (!km_str) return false;

    size_t km_len = strlen(km_str) + 1;
    int fd = memfd_create("ferrite-winctl-km", MFD_CLOEXEC);
    if (fd < 0) {
        free(km_str);
        return false;
    }
    if (ftruncate(fd, (off_t)km_len) < 0) {
        close(fd);
        free(km_str);
        return false;
    }
    void *map = mmap(NULL, km_len, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (map == MAP_FAILED) {
        close(fd);
        free(km_str);
        return false;
    }
    memcpy(map, km_str, km_len);
    munmap(map, km_len);
    free(km_str);

    struct zwp_virtual_keyboard_v1 *vk =
        zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(g_vk_mgr, g_seat);
    if (!vk) {
        close(fd);
        return false;
    }

    zwp_virtual_keyboard_v1_keymap(vk, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, (uint32_t)km_len);
    close(fd);
    wl_display_roundtrip(g_display);

    uint32_t t = now_ms();
    // Explicitly send modifiers WITHOUT Super so holding physical Super+W/Q never leaks Mod4
    if (ctrl) zwp_virtual_keyboard_v1_key(vk, t++, KEY_LEFTCTRL, WL_KEYBOARD_KEY_STATE_PRESSED);
    if (shift) zwp_virtual_keyboard_v1_key(vk, t++, KEY_LEFTSHIFT, WL_KEYBOARD_KEY_STATE_PRESSED);
    zwp_virtual_keyboard_v1_modifiers(vk, mods, 0, 0, 0);
    wl_display_roundtrip(g_display);
    usleep(8000);

    zwp_virtual_keyboard_v1_key(vk, t++, keycode, WL_KEYBOARD_KEY_STATE_PRESSED);
    wl_display_flush(g_display);
    usleep(12000);

    zwp_virtual_keyboard_v1_key(vk, t++, keycode, WL_KEYBOARD_KEY_STATE_RELEASED);
    if (shift) zwp_virtual_keyboard_v1_key(vk, t++, KEY_LEFTSHIFT, WL_KEYBOARD_KEY_STATE_RELEASED);
    if (ctrl) zwp_virtual_keyboard_v1_key(vk, t++, KEY_LEFTCTRL, WL_KEYBOARD_KEY_STATE_RELEASED);
    zwp_virtual_keyboard_v1_modifiers(vk, 0, 0, 0, 0);
    wl_display_roundtrip(g_display);

    zwp_virtual_keyboard_v1_destroy(vk);
    wl_display_roundtrip(g_display);
    return true;
}

static Toplevel *find_focused(void) {
    for (int i = 0; i < g_nwins; i++) {
        if (!g_wins[i].closed && g_wins[i].activated) return &g_wins[i];
    }
    return NULL;
}

static int count_open_for_app(const char *app_id) {
    int count = 0;
    for (int i = 0; i < g_nwins; i++) {
        if (g_wins[i].closed) continue;
        if (app_id && *app_id) {
            if (strcasecmp(g_wins[i].app_id, app_id) == 0) count++;
        }
    }
    return count;
}

static void wait_for_app_exit(const char *app_id, int max_ms) {
    uint32_t start = now_ms();
    int fd = wl_display_get_fd(g_display);
    while ((int)(now_ms() - start) < max_ms) {
        if (count_open_for_app(app_id) == 0) return;
        while (wl_display_prepare_read(g_display) != 0) {
            if (wl_display_dispatch_pending(g_display) < 0) return;
        }
        wl_display_flush(g_display);
        int rem = max_ms - (int)(now_ms() - start);
        if (rem <= 0) {
            wl_display_cancel_read(g_display);
            break;
        }
        struct pollfd pfd = { .fd = fd, .events = POLLIN };
        int ret = poll(&pfd, 1, rem);
        if (ret > 0 && (pfd.revents & POLLIN)) {
            if (wl_display_read_events(g_display) < 0) return;
            wl_display_dispatch_pending(g_display);
        } else {
            wl_display_cancel_read(g_display);
        }
    }
}

static void close_all_for_app(const char *app_id, Toplevel *fallback_single) {
    int closed_any = 0;
    if (app_id && *app_id) {
        for (int i = 0; i < g_nwins; i++) {
            if (!g_wins[i].closed && strcasecmp(g_wins[i].app_id, app_id) == 0) {
                zwlr_foreign_toplevel_handle_v1_close(g_wins[i].handle);
                closed_any++;
            }
        }
    }
    if (closed_any == 0 && fallback_single && !fallback_single->closed) {
        zwlr_foreign_toplevel_handle_v1_close(fallback_single->handle);
    }
    wl_display_roundtrip(g_display);
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "Usage: %s <close-tab|close-window|quit-app|list>\n", argv[0]);
        return 2;
    }
    const char *cmd = argv[1];

    g_display = wl_display_connect(NULL);
    if (!g_display) {
        fprintf(stderr, "ferrite-winctl: failed to connect to Wayland display\n");
        return 1;
    }

    struct wl_registry *reg = wl_display_get_registry(g_display);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(g_display);
    wl_display_roundtrip(g_display);

    if (strcmp(cmd, "list") == 0) {
        for (int i = 0; i < g_nwins; i++) {
            if (g_wins[i].closed) continue;
            printf("[%c] %-24s | %s\n",
                   g_wins[i].activated ? '*' : ' ',
                   g_wins[i].app_id[0] ? g_wins[i].app_id : "(none)",
                   g_wins[i].title);
        }
    } else if (strcmp(cmd, "close-window") == 0) {
        Toplevel *f = find_focused();
        if (f) {
            zwlr_foreign_toplevel_handle_v1_close(f->handle);
            wl_display_roundtrip(g_display);
        }
    } else if (strcmp(cmd, "close-tab") == 0) {
        Toplevel *f = find_focused();
        if (f) {
            if (is_tabbed_app(f->app_id)) {
                if (!send_shortcut(KEY_W, true, false)) {
                    zwlr_foreign_toplevel_handle_v1_close(f->handle);
                    wl_display_roundtrip(g_display);
                }
            } else {
                zwlr_foreign_toplevel_handle_v1_close(f->handle);
                wl_display_roundtrip(g_display);
            }
        }
    } else if (strcmp(cmd, "quit-app") == 0) {
        Toplevel *f = find_focused();
        if (f) {
            char app_id[128];
            snprintf(app_id, sizeof(app_id), "%s", f->app_id);
            if (is_chromium_browser(app_id)) {
                send_shortcut(KEY_Q, true, true);
                wait_for_app_exit(app_id, 220);
                if (count_open_for_app(app_id) > 0) {
                    close_all_for_app(app_id, f);
                }
            } else if (is_ctrl_q_app(app_id)) {
                send_shortcut(KEY_Q, true, false);
                wait_for_app_exit(app_id, 220);
                if (count_open_for_app(app_id) > 0) {
                    close_all_for_app(app_id, f);
                }
            } else {
                close_all_for_app(app_id, f);
            }
        }
    } else {
        fprintf(stderr, "ferrite-winctl: unknown command '%s'\n", cmd);
        wl_display_disconnect(g_display);
        return 2;
    }

    for (int i = 0; i < g_nwins; i++) {
        if (g_wins[i].handle) zwlr_foreign_toplevel_handle_v1_destroy(g_wins[i].handle);
    }
    if (g_vk_mgr) zwp_virtual_keyboard_manager_v1_destroy(g_vk_mgr);
    if (g_tl_mgr) zwlr_foreign_toplevel_manager_v1_destroy(g_tl_mgr);
    if (g_seat) wl_seat_destroy(g_seat);
    wl_registry_destroy(reg);
    wl_display_disconnect(g_display);
    return 0;
}
