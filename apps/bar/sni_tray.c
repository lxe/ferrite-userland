#define _GNU_SOURCE
#include "sni_tray.h"

#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <librsvg/rsvg.h>
#include <limits.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <systemd/sd-bus.h>
#include <time.h>
#include <unistd.h>

#define KDE_WATCHER_BUS  "org.kde.StatusNotifierWatcher"
#define KDE_WATCHER_IF   "org.kde.StatusNotifierWatcher"
#define KDE_ITEM_IF      "org.kde.StatusNotifierItem"
#define FDO_WATCHER_BUS  "org.freedesktop.StatusNotifierWatcher"
#define FDO_WATCHER_IF   "org.freedesktop.StatusNotifierWatcher"
#define FDO_ITEM_IF      "org.freedesktop.StatusNotifierItem"
#define WATCHER_PATH     "/StatusNotifierWatcher"
#define DBUSMENU_IF      "com.canonical.dbusmenu"

static sd_bus *g_bus = NULL;
static sd_bus_slot *g_kde_watcher_slot = NULL;
static sd_bus_slot *g_fdo_watcher_slot = NULL;
static sd_bus_slot *g_name_owner_slot = NULL;
static sd_bus_slot *g_kde_item_sig_slot = NULL;
static sd_bus_slot *g_fdo_item_sig_slot = NULL;
static sd_bus_slot *g_ext_watcher_slot = NULL;

static SniItem g_items[SNI_MAX_ITEMS];
static int g_item_count = 0;
static bool g_we_are_watcher = false;
static time_t g_last_connect_attempt = 0;

static SniChangeCallback g_on_change = NULL;
static SniMenuReadyCallback g_on_menu_ready = NULL;

typedef struct {
    char bus_name[128];
    char object_path[192];
    char iface[64];
    bool tried_fallback;
} PropFetchCtx;

typedef struct {
    char bus_name[128];
    char object_path[192];
    char menu_path[192];
    char title[128];
    double anchor_x;
} ActivateCtx;

typedef struct {
    SniMenu menu;
} MenuFetchCtx;

static void notify_change(void) {
    if (g_on_change) g_on_change();
}

static void free_item_surfaces(SniItem *it) {
    if (it->pixmap_surface) {
        cairo_surface_destroy(it->pixmap_surface);
        it->pixmap_surface = NULL;
    }
    if (it->attention_pixmap_surface) {
        cairo_surface_destroy(it->attention_pixmap_surface);
        it->attention_pixmap_surface = NULL;
    }
    if (it->cached_icon) {
        cairo_surface_destroy(it->cached_icon);
        it->cached_icon = NULL;
    }
    it->cached_icon_px = 0;
}

static void invalidate_cached_icon(SniItem *it) {
    if (it->cached_icon) {
        cairo_surface_destroy(it->cached_icon);
        it->cached_icon = NULL;
    }
    it->cached_icon_px = 0;
}

static SniItem *find_item(const char *bus_name, const char *object_path) {
    for (int i = 0; i < g_item_count; i++) {
        if (strcmp(g_items[i].bus_name, bus_name) == 0 &&
            strcmp(g_items[i].object_path, object_path) == 0) {
            return &g_items[i];
        }
    }
    return NULL;
}

static SniItem *find_item_by_sender_path(const char *sender, const char *object_path) {
    for (int i = 0; i < g_item_count; i++) {
        bool owner_match = (strcmp(g_items[i].unique_owner, sender) == 0 ||
                            strcmp(g_items[i].bus_name, sender) == 0);
        if (owner_match && strcmp(g_items[i].object_path, object_path) == 0) {
            return &g_items[i];
        }
    }
    return NULL;
}

static void remove_item_at(int idx) {
    if (idx < 0 || idx >= g_item_count) return;
    char sid[320];
    snprintf(sid, sizeof(sid), "%s", g_items[idx].service_id);
    free_item_surfaces(&g_items[idx]);
    for (int j = idx; j + 1 < g_item_count; j++) {
        g_items[j] = g_items[j + 1];
    }
    g_item_count--;
    if (g_bus && g_we_are_watcher) {
        sd_bus_emit_signal(g_bus, WATCHER_PATH, KDE_WATCHER_IF,
                           "StatusNotifierItemUnregistered", "s", sid);
    }
    notify_change();
}

// ---------------- Icon Pixmap & Icon Theme Loader ----------------

static cairo_surface_t *pixmap_from_argb_be(int w, int h, const uint8_t *src, size_t len) {
    if (w <= 0 || h <= 0 || w > 512 || h > 512) return NULL;
    size_t expected = (size_t)w * (size_t)h * 4;
    if (len < expected) return NULL;

    cairo_surface_t *surf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, w, h);
    if (cairo_surface_status(surf) != CAIRO_STATUS_SUCCESS) {
        cairo_surface_destroy(surf);
        return NULL;
    }

    uint8_t *dst_base = cairo_image_surface_get_data(surf);
    int stride = cairo_image_surface_get_stride(surf);
    for (int y = 0; y < h; y++) {
        uint32_t *row = (uint32_t *)(dst_base + (size_t)y * (size_t)stride);
        const uint8_t *srow = src + (size_t)y * (size_t)w * 4;
        for (int x = 0; x < w; x++) {
            uint32_t a = srow[x * 4 + 0];
            uint32_t r = srow[x * 4 + 1];
            uint32_t g = srow[x * 4 + 2];
            uint32_t b = srow[x * 4 + 3];
            if (a < 255) {
                r = (r * a + 127) / 255;
                g = (g * a + 127) / 255;
                b = (b * a + 127) / 255;
            }
            row[x] = (a << 24) | (r << 16) | (g << 8) | b;
        }
    }
    cairo_surface_mark_dirty(surf);
    return surf;
}

static cairo_surface_t *read_icon_pixmap_array(sd_bus_message *m) {
    int r = sd_bus_message_enter_container(m, 'a', "(iiay)");
    if (r < 0) return NULL;

    cairo_surface_t *best = NULL;
    int best_w = 0;
    const int preferred = 32;

    while ((r = sd_bus_message_enter_container(m, 'r', "iiay")) > 0) {
        int32_t w = 0, h = 0;
        const void *ptr = NULL;
        size_t len = 0;
        if (sd_bus_message_read(m, "ii", &w, &h) >= 0 &&
            sd_bus_message_read_array(m, 'y', &ptr, &len) >= 0 &&
            w > 0 && h > 0 && ptr && len >= (size_t)w * (size_t)h * 4) {
            bool take = false;
            if (!best) {
                take = true;
            } else if (best_w < preferred && w > best_w) {
                take = true;
            } else if (w >= preferred && (best_w < preferred || w < best_w)) {
                take = true;
            }
            if (take) {
                cairo_surface_t *cand = pixmap_from_argb_be(w, h, (const uint8_t *)ptr, len);
                if (cand) {
                    if (best) cairo_surface_destroy(best);
                    best = cand;
                    best_w = w;
                }
            }
        }
        sd_bus_message_exit_container(m);
    }

    sd_bus_message_exit_container(m);
    return best;
}

static bool has_suffix_ci(const char *s, const char *suf) {
    size_t sl = strlen(s), fl = strlen(suf);
    if (sl < fl) return false;
    return strcasecmp(s + sl - fl, suf) == 0;
}

static cairo_surface_t *load_icon_file(const char *path, int target_px) {
    if (!path || !*path || access(path, R_OK) != 0) return NULL;

    if (has_suffix_ci(path, ".svg") || has_suffix_ci(path, ".svgz")) {
        GError *err = NULL;
        RsvgHandle *h = rsvg_handle_new_from_file(path, &err);
        if (!h) {
            if (err) g_error_free(err);
            return NULL;
        }
        cairo_surface_t *surf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, target_px, target_px);
        if (cairo_surface_status(surf) != CAIRO_STATUS_SUCCESS) {
            cairo_surface_destroy(surf);
            g_object_unref(h);
            return NULL;
        }
        cairo_t *cr = cairo_create(surf);
        RsvgRectangle vp = { 0.0, 0.0, (double)target_px, (double)target_px };
        GError *rerr = NULL;
        gboolean ok = rsvg_handle_render_document(h, cr, &vp, &rerr);
        if (rerr) g_error_free(rerr);
        cairo_destroy(cr);
        g_object_unref(h);
        if (!ok) {
            cairo_surface_destroy(surf);
            return NULL;
        }
        return surf;
    }

    if (has_suffix_ci(path, ".png")) {
        cairo_surface_t *raw = cairo_image_surface_create_from_png(path);
        if (cairo_surface_status(raw) != CAIRO_STATUS_SUCCESS) {
            cairo_surface_destroy(raw);
            return NULL;
        }
        int rw = cairo_image_surface_get_width(raw);
        int rh = cairo_image_surface_get_height(raw);
        if (rw <= 0 || rh <= 0) {
            cairo_surface_destroy(raw);
            return NULL;
        }
        if (rw == target_px && rh == target_px) return raw;

        cairo_surface_t *scaled = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, target_px, target_px);
        cairo_t *cr = cairo_create(scaled);
        double sx = (double)target_px / (double)rw;
        double sy = (double)target_px / (double)rh;
        double sc = sx < sy ? sx : sy;
        double ox = ((double)target_px - (double)rw * sc) * 0.5;
        double oy = ((double)target_px - (double)rh * sc) * 0.5;
        cairo_translate(cr, ox, oy);
        cairo_scale(cr, sc, sc);
        cairo_set_source_surface(cr, raw, 0, 0);
        cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_BEST);
        cairo_paint(cr);
        cairo_destroy(cr);
        cairo_surface_destroy(raw);
        return scaled;
    }

    return NULL;
}

static bool find_icon_in_dir(const char *dir, const char *name, char *out, size_t out_sz) {
    if (!dir || !*dir || !name || !*name) return false;
    static const char *exts[] = { ".svg", ".png", "" };
    for (size_t e = 0; e < sizeof(exts) / sizeof(exts[0]); e++) {
        snprintf(out, out_sz, "%s/%s%s", dir, name, exts[e]);
        if (access(out, R_OK) == 0) {
            struct stat st;
            if (stat(out, &st) == 0 && S_ISREG(st.st_mode)) return true;
        }
    }
    return false;
}

static bool search_icon_theme(const char *theme_root, const char *name, char *out, size_t out_sz) {
    if (!theme_root || !*theme_root) return false;
    // Direct files in IconThemePath (common for Electron/AppIndicator temp icon dirs)
    if (find_icon_in_dir(theme_root, name, out, out_sz)) return true;

    static const char *subdirs[] = {
        "scalable/apps", "scalable/status", "scalable/actions", "scalable/panel",
        "symbolic/status", "symbolic/apps", "symbolic/actions",
        "32x32/apps", "32x32/status", "24x24/apps", "24x24/status", "24x24/panel",
        "22x22/apps", "22x22/status", "22x22/panel",
        "48x48/apps", "48x48/status", "64x64/apps", "128x128/apps", "256x256/apps",
        "16x16/apps", "16x16/status",
    };
    char cand_dir[512];
    for (size_t i = 0; i < sizeof(subdirs) / sizeof(subdirs[0]); i++) {
        snprintf(cand_dir, sizeof(cand_dir), "%s/%s", theme_root, subdirs[i]);
        if (find_icon_in_dir(cand_dir, name, out, out_sz)) return true;
    }
    return false;
}

static char g_active_icon_theme[64] = "Ferrite-Icons";
static uint32_t g_icon_theme_gen = 1;
static time_t g_icon_theme_mtime = 0;
static time_t g_icon_theme_last_check = 0;

static void refresh_active_icon_theme(void) {
    time_t now = time(NULL);
    if (now == g_icon_theme_last_check) return;
    g_icon_theme_last_check = now;

    const char *home = getenv("HOME");
    char path[PATH_MAX];
    if (home && *home) {
        snprintf(path, sizeof(path), "%s/.config/gtk-3.0/settings.ini", home);
    } else {
        snprintf(path, sizeof(path), "/etc/gtk-3.0/settings.ini");
    }
    struct stat st;
    if (stat(path, &st) != 0) return;
    if (st.st_mtime == g_icon_theme_mtime) return;
    g_icon_theme_mtime = st.st_mtime;

    char next[64] = "Ferrite-Icons";
    FILE *f = fopen(path, "r");
    if (f) {
        char line[256];
        while (fgets(line, sizeof(line), f)) {
            char *p = line;
            while (*p == ' ' || *p == '\t') p++;
            if (strncmp(p, "gtk-icon-theme-name=", 20) == 0) {
                char *v = p + 20;
                char *nl = v + strcspn(v, "\r\n");
                *nl = '\0';
                while (nl > v && (nl[-1] == ' ' || nl[-1] == '\t')) *--nl = '\0';
                if (*v) snprintf(next, sizeof(next), "%s", v);
                break;
            }
        }
        fclose(f);
    }
    if (strcmp(next, g_active_icon_theme) != 0) {
        snprintf(g_active_icon_theme, sizeof(g_active_icon_theme), "%s", next);
        g_icon_theme_gen++;
    }
}

static cairo_surface_t *load_named_icon(const char *icon_name, const char *theme_path, int target_px) {
    if (!icon_name || !*icon_name) return NULL;
    if (icon_name[0] == '/') {
        return load_icon_file(icon_name, target_px);
    }

    refresh_active_icon_theme();

    char found[PATH_MAX];
    if (theme_path && *theme_path && search_icon_theme(theme_path, icon_name, found, sizeof(found))) {
        cairo_surface_t *s = load_icon_file(found, target_px);
        if (s) return s;
    }

    const char *home = getenv("HOME");
    char dyn_roots[6][PATH_MAX];
    const char *roots[12];
    int n_roots = 0;
    bool custom_theme = strcmp(g_active_icon_theme, "Ferrite-Icons") != 0;

    if (home && *home) {
        if (custom_theme) {
            snprintf(dyn_roots[0], sizeof(dyn_roots[0]), "%s/.local/share/icons/%s", home, g_active_icon_theme);
            roots[n_roots++] = dyn_roots[0];
        }
        snprintf(dyn_roots[1], sizeof(dyn_roots[1]), "%s/.local/share/icons/Ferrite-Icons", home);
        snprintf(dyn_roots[2], sizeof(dyn_roots[2]), "%s/.local/share/icons/hicolor", home);
        snprintf(dyn_roots[3], sizeof(dyn_roots[3]), "%s/.local/share/icons", home);
        roots[n_roots++] = dyn_roots[1];
        roots[n_roots++] = dyn_roots[2];
        roots[n_roots++] = dyn_roots[3];
    }
    if (custom_theme) {
        snprintf(dyn_roots[4], sizeof(dyn_roots[4]), "/usr/share/icons/%s", g_active_icon_theme);
        roots[n_roots++] = dyn_roots[4];
    }
    roots[n_roots++] = "/usr/share/icons/Ferrite-Icons";
    roots[n_roots++] = "/usr/share/icons/hicolor";
    roots[n_roots++] = "/usr/share/icons/Adwaita";
    roots[n_roots++] = "/usr/share/pixmaps";

    for (int i = 0; i < n_roots; i++) {
        if (search_icon_theme(roots[i], icon_name, found, sizeof(found))) {
            cairo_surface_t *s = load_icon_file(found, target_px);
            if (s) return s;
        }
    }
    return NULL;
}

// ---------------- Taskbar Application Icon Resolver (.desktop + Icon Theme) ----------------

#define APP_ICON_CACHE_MAX 64

typedef struct {
    char app_id[64];
    int target_px;
    uint32_t theme_gen;
    cairo_surface_t *surf;
} AppIconCacheEntry;

static AppIconCacheEntry g_app_icon_cache[APP_ICON_CACHE_MAX];
static int g_app_icon_cache_count = 0;

static void clear_app_icon_cache(void) {
    for (int i = 0; i < g_app_icon_cache_count; i++) {
        if (g_app_icon_cache[i].surf) {
            cairo_surface_destroy(g_app_icon_cache[i].surf);
            g_app_icon_cache[i].surf = NULL;
        }
    }
    g_app_icon_cache_count = 0;
}

static const char *str_basename_const(const char *s) {
    const char *sl = strrchr(s, '/');
    return sl ? sl + 1 : s;
}

static bool scan_desktop_dir_for_icon(const char *dir_path, const char *app_id,
                                      char *icon_out, size_t icon_sz) {
    DIR *d = opendir(dir_path);
    if (!d) return false;

    const char *last_dot = strrchr(app_id, '.');
    const char *short_id = (last_dot && last_dot[1]) ? (last_dot + 1) : app_id;

    char best_icon[256] = {0};
    int best_score = 0;

    struct dirent *de;
    while ((de = readdir(d)) != NULL) {
        size_t nlen = strlen(de->d_name);
        if (nlen <= 8 || strcmp(de->d_name + nlen - 8, ".desktop") != 0) continue;

        char stem[192];
        size_t slen = nlen - 8;
        if (slen >= sizeof(stem)) slen = sizeof(stem) - 1;
        memcpy(stem, de->d_name, slen);
        stem[slen] = '\0';

        char full[PATH_MAX];
        snprintf(full, sizeof(full), "%s/%s", dir_path, de->d_name);
        FILE *f = fopen(full, "r");
        if (!f) continue;

        bool in_entry = false;
        char icon[256] = {0};
        char wmclass[128] = {0};
        char exec_bin[128] = {0};
        char name[128] = {0};
        char line[512];

        while (fgets(line, sizeof(line), f)) {
            char *p = line;
            while (*p == ' ' || *p == '\t') p++;
            if (*p == '#' || *p == '\0' || *p == '\n') continue;
            if (*p == '[') {
                in_entry = (strncmp(p, "[Desktop Entry]", 15) == 0);
                continue;
            }
            if (!in_entry) continue;
            char *nl = p + strcspn(p, "\r\n");
            *nl = '\0';

            if (strncmp(p, "Icon=", 5) == 0 && !icon[0]) {
                snprintf(icon, sizeof(icon), "%s", p + 5);
            } else if (strncmp(p, "StartupWMClass=", 15) == 0 && !wmclass[0]) {
                snprintf(wmclass, sizeof(wmclass), "%s", p + 15);
            } else if (strncmp(p, "Name=", 5) == 0 && !name[0]) {
                snprintf(name, sizeof(name), "%s", p + 5);
            } else if (strncmp(p, "Exec=", 5) == 0 && !exec_bin[0]) {
                const char *e = p + 5;
                while (*e == ' ' || *e == '"') e++;
                char tok[192];
                size_t k = 0;
                while (*e && *e != ' ' && *e != '\t' && *e != '"' && k + 1 < sizeof(tok)) {
                    tok[k++] = *e++;
                }
                tok[k] = '\0';
                snprintf(exec_bin, sizeof(exec_bin), "%s", str_basename_const(tok));
            }
        }
        fclose(f);

        if (!icon[0]) continue;

        int score = 0;
        if (strcasecmp(stem, app_id) == 0) score = 100;
        else if (wmclass[0] && strcasecmp(wmclass, app_id) == 0) score = 95;
        else if (exec_bin[0] && strcasecmp(exec_bin, app_id) == 0) score = 85;
        else if (strcasecmp(stem, short_id) == 0) score = 80;
        else if (wmclass[0] && strcasecmp(wmclass, short_id) == 0) score = 75;
        else if (name[0] && strcasecmp(name, app_id) == 0) score = 70;
        else if (name[0] && strcasecmp(name, short_id) == 0) score = 65;

        if (score > best_score) {
            best_score = score;
            snprintf(best_icon, sizeof(best_icon), "%s", icon);
            if (best_score == 100) break;
        }
    }
    closedir(d);

    if (best_score > 0 && best_icon[0]) {
        snprintf(icon_out, icon_sz, "%s", best_icon);
        return true;
    }
    return false;
}

static bool lookup_desktop_icon_name(const char *app_id, char *icon_out, size_t icon_sz) {
    const char *home = getenv("HOME");
    if (home && *home) {
        char user_apps[PATH_MAX];
        snprintf(user_apps, sizeof(user_apps), "%s/.local/share/applications", home);
        if (scan_desktop_dir_for_icon(user_apps, app_id, icon_out, icon_sz)) return true;
    }
    if (scan_desktop_dir_for_icon("/usr/local/share/applications", app_id, icon_out, icon_sz)) return true;
    if (scan_desktop_dir_for_icon("/usr/share/applications", app_id, icon_out, icon_sz)) return true;
    return false;
}

cairo_surface_t *sni_resolve_app_icon(const char *app_id, int target_px) {
    if (!app_id || !*app_id || target_px <= 0) return NULL;
    refresh_active_icon_theme();

    for (int i = 0; i < g_app_icon_cache_count; i++) {
        AppIconCacheEntry *e = &g_app_icon_cache[i];
        if (e->target_px == target_px && e->theme_gen == g_icon_theme_gen &&
            strcmp(e->app_id, app_id) == 0) {
            return e->surf;
        }
    }

    // Evict stale entries if theme or scale changed
    if (g_app_icon_cache_count >= APP_ICON_CACHE_MAX) {
        clear_app_icon_cache();
    }

    cairo_surface_t *surf = NULL;
    char icon_name[256] = {0};
    if (lookup_desktop_icon_name(app_id, icon_name, sizeof(icon_name))) {
        surf = load_named_icon(icon_name, NULL, target_px);
    }

    // Fallback: common Wayland app_id aliases & direct icon name lookup
    if (!surf) {
        const char *alias = NULL;
        if (strncasecmp(app_id, "helium", 6) == 0 || strncasecmp(app_id, "chrom", 5) == 0) {
            alias = "ferrite-browser";
        } else if (strncasecmp(app_id, "foot", 4) == 0) {
            alias = "ferrite-terminal";
        } else if (strcasestr(app_id, "thunar") != NULL) {
            alias = "ferrite-files";
        } else if (strncasecmp(app_id, "ferrite-settings", 16) == 0) {
            alias = "ferrite-os";
        } else if (strcasestr(app_id, "antigravity") != NULL) {
            alias = "ferrite-antigravity";
        }
        if (alias) {
            surf = load_named_icon(alias, NULL, target_px);
        }
    }
    if (!surf) {
        surf = load_named_icon(app_id, NULL, target_px);
    }
    if (!surf) {
        char lower[64];
        size_t i = 0;
        for (; app_id[i] && i + 1 < sizeof(lower); i++) {
            lower[i] = (char)tolower((unsigned char)app_id[i]);
        }
        lower[i] = '\0';
        surf = load_named_icon(lower, NULL, target_px);
    }

    AppIconCacheEntry *slot = &g_app_icon_cache[g_app_icon_cache_count++];
    snprintf(slot->app_id, sizeof(slot->app_id), "%s", app_id);
    slot->target_px = target_px;
    slot->theme_gen = g_icon_theme_gen;
    slot->surf = surf;
    return surf;
}

static cairo_surface_t *scale_surface_to(cairo_surface_t *src, int target_px) {
    if (!src || target_px <= 0) return NULL;
    int sw = cairo_image_surface_get_width(src);
    int sh = cairo_image_surface_get_height(src);
    if (sw <= 0 || sh <= 0) return NULL;

    cairo_surface_t *dst = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, target_px, target_px);
    if (cairo_surface_status(dst) != CAIRO_STATUS_SUCCESS) {
        cairo_surface_destroy(dst);
        return NULL;
    }
    cairo_t *cr = cairo_create(dst);
    double sx = (double)target_px / (double)sw;
    double sy = (double)target_px / (double)sh;
    double sc = sx < sy ? sx : sy;
    double ox = ((double)target_px - (double)sw * sc) * 0.5;
    double oy = ((double)target_px - (double)sh * sc) * 0.5;
    cairo_translate(cr, ox, oy);
    cairo_scale(cr, sc, sc);
    cairo_set_source_surface(cr, src, 0, 0);
    cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_BEST);
    cairo_paint(cr);
    cairo_destroy(cr);
    return dst;
}

cairo_surface_t *sni_tray_resolve_icon(SniItem *item, int target_px) {
    if (!item || target_px <= 0) return NULL;
    // Negative-cache misses as well (cached_icon == NULL with cached_icon_px == target_px)
    // so missing icon names don't trigger hundreds of filesystem access() calls every frame.
    if (item->cached_icon_px == target_px) {
        return item->cached_icon;
    }
    invalidate_cached_icon(item);

    bool attention = (strcasecmp(item->status, "NeedsAttention") == 0);
    cairo_surface_t *res = NULL;

    if (attention) {
        if (item->attention_icon_name[0]) {
            res = load_named_icon(item->attention_icon_name, item->icon_theme_path, target_px);
        }
        if (!res && item->attention_pixmap_surface) {
            res = scale_surface_to(item->attention_pixmap_surface, target_px);
        }
    }
    if (!res && item->icon_name[0]) {
        res = load_named_icon(item->icon_name, item->icon_theme_path, target_px);
    }
    if (!res && item->pixmap_surface) {
        res = scale_surface_to(item->pixmap_surface, target_px);
    }

    item->cached_icon = res;
    item->cached_icon_px = target_px;
    return res;
}

// ---------------- Property Fetching ----------------

static void fetch_item_properties(const char *bus_name, const char *object_path, const char *iface, bool tried_fallback);

static int on_get_all_props_reply(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)ret_err;
    PropFetchCtx *ctx = (PropFetchCtx *)userdata;

    if (sd_bus_message_is_method_error(m, NULL)) {
        if (!ctx->tried_fallback) {
            const char *next_if = (strcmp(ctx->iface, KDE_ITEM_IF) == 0) ? FDO_ITEM_IF : KDE_ITEM_IF;
            fetch_item_properties(ctx->bus_name, ctx->object_path, next_if, true);
        }
        free(ctx);
        return 0;
    }

    SniItem *it = find_item(ctx->bus_name, ctx->object_path);
    if (!it) {
        free(ctx);
        return 0;
    }

    int r = sd_bus_message_enter_container(m, 'a', "{sv}");
    if (r < 0) {
        free(ctx);
        return 0;
    }

    while ((r = sd_bus_message_enter_container(m, 'e', "sv")) > 0) {
        const char *key = NULL;
        if (sd_bus_message_read(m, "s", &key) < 0 || !key) {
            sd_bus_message_exit_container(m);
            break;
        }

        char vtype = 0;
        const char *vcontents = NULL;
        if (sd_bus_message_peek_type(m, &vtype, &vcontents) < 0 || vtype != 'v') {
            sd_bus_message_exit_container(m);
            break;
        }

        if (strcmp(key, "Id") == 0 && strcmp(vcontents, "s") == 0) {
            const char *val = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &val) >= 0 && val)
                    snprintf(it->id, sizeof(it->id), "%s", val);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "Title") == 0 && strcmp(vcontents, "s") == 0) {
            const char *val = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &val) >= 0 && val)
                    snprintf(it->title, sizeof(it->title), "%s", val);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "Status") == 0 && strcmp(vcontents, "s") == 0) {
            const char *val = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &val) >= 0 && val)
                    snprintf(it->status, sizeof(it->status), "%s", val);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "IconName") == 0 && strcmp(vcontents, "s") == 0) {
            const char *val = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &val) >= 0 && val)
                    snprintf(it->icon_name, sizeof(it->icon_name), "%s", val);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "AttentionIconName") == 0 && strcmp(vcontents, "s") == 0) {
            const char *val = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &val) >= 0 && val)
                    snprintf(it->attention_icon_name, sizeof(it->attention_icon_name), "%s", val);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "IconThemePath") == 0 && strcmp(vcontents, "s") == 0) {
            const char *val = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &val) >= 0 && val)
                    snprintf(it->icon_theme_path, sizeof(it->icon_theme_path), "%s", val);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "Menu") == 0 && (strcmp(vcontents, "o") == 0 || strcmp(vcontents, "s") == 0)) {
            const char *val = NULL;
            if (sd_bus_message_enter_container(m, 'v', vcontents) >= 0) {
                if (sd_bus_message_read(m, vcontents, &val) >= 0 && val && strcmp(val, "/") != 0)
                    snprintf(it->menu_path, sizeof(it->menu_path), "%s", val);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "ItemIsMenu") == 0 && strcmp(vcontents, "b") == 0) {
            int val = 0;
            if (sd_bus_message_enter_container(m, 'v', "b") >= 0) {
                if (sd_bus_message_read(m, "b", &val) >= 0)
                    it->item_is_menu = (val != 0);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "IconPixmap") == 0 && strcmp(vcontents, "a(iiay)") == 0) {
            if (sd_bus_message_enter_container(m, 'v', "a(iiay)") >= 0) {
                cairo_surface_t *s = read_icon_pixmap_array(m);
                if (s) {
                    if (it->pixmap_surface) cairo_surface_destroy(it->pixmap_surface);
                    it->pixmap_surface = s;
                }
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "AttentionIconPixmap") == 0 && strcmp(vcontents, "a(iiay)") == 0) {
            if (sd_bus_message_enter_container(m, 'v', "a(iiay)") >= 0) {
                cairo_surface_t *s = read_icon_pixmap_array(m);
                if (s) {
                    if (it->attention_pixmap_surface) cairo_surface_destroy(it->attention_pixmap_surface);
                    it->attention_pixmap_surface = s;
                }
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "ToolTip") == 0 && strcmp(vcontents, "(sa(iiay)ss)") == 0) {
            if (sd_bus_message_enter_container(m, 'v', "(sa(iiay)ss)") >= 0) {
                if (sd_bus_message_enter_container(m, 'r', "sa(iiay)ss") >= 0) {
                    const char *t_icon = NULL, *t_title = NULL, *t_desc = NULL;
                    if (sd_bus_message_read(m, "s", &t_icon) >= 0 &&
                        sd_bus_message_skip(m, "a(iiay)") >= 0 &&
                        sd_bus_message_read(m, "ss", &t_title, &t_desc) >= 0) {
                        if (t_title && *t_title) {
                            snprintf(it->tooltip, sizeof(it->tooltip), "%s", t_title);
                        } else if (t_desc && *t_desc) {
                            snprintf(it->tooltip, sizeof(it->tooltip), "%s", t_desc);
                        }
                    }
                    sd_bus_message_exit_container(m);
                }
                sd_bus_message_exit_container(m);
            }
        } else {
            sd_bus_message_skip(m, "v");
        }

        sd_bus_message_exit_container(m);
    }

    sd_bus_message_exit_container(m);
    if (!it->status[0]) snprintf(it->status, sizeof(it->status), "Active");
    it->properties_loaded = true;
    invalidate_cached_icon(it);
    notify_change();
    free(ctx);
    return 0;
}

static void fetch_item_properties(const char *bus_name, const char *object_path, const char *iface, bool tried_fallback) {
    if (!g_bus) return;
    PropFetchCtx *ctx = calloc(1, sizeof(*ctx));
    if (!ctx) return;
    snprintf(ctx->bus_name, sizeof(ctx->bus_name), "%s", bus_name);
    snprintf(ctx->object_path, sizeof(ctx->object_path), "%s", object_path);
    snprintf(ctx->iface, sizeof(ctx->iface), "%s", iface);
    ctx->tried_fallback = tried_fallback;

    int r = sd_bus_call_method_async(
        g_bus, NULL,
        bus_name, object_path,
        "org.freedesktop.DBus.Properties", "GetAll",
        on_get_all_props_reply, ctx,
        "s", iface);
    if (r < 0) free(ctx);
}

typedef struct {
    char bus_name[128];
    char object_path[192];
} OwnerLookupCtx;

static int on_get_name_owner_reply(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)ret_err;
    OwnerLookupCtx *ctx = (OwnerLookupCtx *)userdata;
    if (!sd_bus_message_is_method_error(m, NULL)) {
        const char *owner = NULL;
        if (sd_bus_message_read(m, "s", &owner) >= 0 && owner && *owner) {
            SniItem *it = find_item(ctx->bus_name, ctx->object_path);
            if (it) snprintf(it->unique_owner, sizeof(it->unique_owner), "%s", owner);
        }
    }
    free(ctx);
    return 0;
}

static void register_sni_item(const char *service_arg, const char *sender) {
    if (!service_arg || !*service_arg) return;

    char bus_name[128] = {0};
    char object_path[192] = {0};

    if (service_arg[0] == '/') {
        if (!sender || !*sender) return;
        snprintf(bus_name, sizeof(bus_name), "%s", sender);
        snprintf(object_path, sizeof(object_path), "%s", service_arg);
    } else {
        const char *slash = strchr(service_arg, '/');
        if (slash) {
            size_t blen = (size_t)(slash - service_arg);
            if (blen >= sizeof(bus_name)) blen = sizeof(bus_name) - 1;
            memcpy(bus_name, service_arg, blen);
            bus_name[blen] = '\0';
            snprintf(object_path, sizeof(object_path), "%s", slash);
        } else {
            snprintf(bus_name, sizeof(bus_name), "%s", service_arg);
            snprintf(object_path, sizeof(object_path), "/StatusNotifierItem");
        }
    }

    if (!bus_name[0] || !object_path[0]) return;

    SniItem *existing = find_item(bus_name, object_path);
    if (existing) {
        fetch_item_properties(existing->bus_name, existing->object_path, KDE_ITEM_IF, false);
        return;
    }

    if (g_item_count >= SNI_MAX_ITEMS) return;

    SniItem *it = &g_items[g_item_count++];
    memset(it, 0, sizeof(*it));
    snprintf(it->bus_name, sizeof(it->bus_name), "%s", bus_name);
    snprintf(it->object_path, sizeof(it->object_path), "%s", object_path);
    snprintf(it->service_id, sizeof(it->service_id), "%s%s", bus_name, object_path);
    snprintf(it->status, sizeof(it->status), "Active");

    if (bus_name[0] == ':') {
        snprintf(it->unique_owner, sizeof(it->unique_owner), "%s", bus_name);
    } else if (sender && sender[0] == ':') {
        snprintf(it->unique_owner, sizeof(it->unique_owner), "%s", sender);
    }

    if (g_bus && bus_name[0] != ':') {
        OwnerLookupCtx *octx = calloc(1, sizeof(*octx));
        if (octx) {
            snprintf(octx->bus_name, sizeof(octx->bus_name), "%s", bus_name);
            snprintf(octx->object_path, sizeof(octx->object_path), "%s", object_path);
            if (sd_bus_call_method_async(g_bus, NULL,
                                         "org.freedesktop.DBus", "/org/freedesktop/DBus",
                                         "org.freedesktop.DBus", "GetNameOwner",
                                         on_get_name_owner_reply, octx, "s", bus_name) < 0) {
                free(octx);
            }
        }
    }

    if (g_bus && g_we_are_watcher) {
        sd_bus_emit_signal(g_bus, WATCHER_PATH, KDE_WATCHER_IF,
                           "StatusNotifierItemRegistered", "s", it->service_id);
    }

    fetch_item_properties(it->bus_name, it->object_path, KDE_ITEM_IF, false);
    notify_change();
}

// ---------------- StatusNotifierWatcher VTable ----------------

static int method_register_item(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)userdata; (void)ret_err;
    const char *service = NULL;
    int r = sd_bus_message_read(m, "s", &service);
    if (r < 0) return r;
    const char *sender = sd_bus_message_get_sender(m);
    register_sni_item(service, sender);
    return sd_bus_reply_method_return(m, "");
}

static int method_register_host(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)userdata; (void)ret_err;
    const char *service = NULL;
    int r = sd_bus_message_read(m, "s", &service);
    if (r < 0) return r;
    if (g_bus && g_we_are_watcher) {
        sd_bus_emit_signal(g_bus, WATCHER_PATH, KDE_WATCHER_IF,
                           "StatusNotifierHostRegistered", "");
    }
    return sd_bus_reply_method_return(m, "");
}

static int prop_registered_items(sd_bus *bus, const char *path, const char *iface,
                                 const char *prop, sd_bus_message *reply,
                                 void *userdata, sd_bus_error *ret_err) {
    (void)bus; (void)path; (void)iface; (void)prop; (void)userdata; (void)ret_err;
    int r = sd_bus_message_open_container(reply, 'a', "s");
    if (r < 0) return r;
    for (int i = 0; i < g_item_count; i++) {
        r = sd_bus_message_append(reply, "s", g_items[i].service_id);
        if (r < 0) return r;
    }
    return sd_bus_message_close_container(reply);
}

static int prop_host_registered(sd_bus *bus, const char *path, const char *iface,
                                const char *prop, sd_bus_message *reply,
                                void *userdata, sd_bus_error *ret_err) {
    (void)bus; (void)path; (void)iface; (void)prop; (void)userdata; (void)ret_err;
    return sd_bus_message_append(reply, "b", 1);
}

static int prop_protocol_version(sd_bus *bus, const char *path, const char *iface,
                                 const char *prop, sd_bus_message *reply,
                                 void *userdata, sd_bus_error *ret_err) {
    (void)bus; (void)path; (void)iface; (void)prop; (void)userdata; (void)ret_err;
    return sd_bus_message_append(reply, "i", (int32_t)0);
}

static const sd_bus_vtable watcher_vtable[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_METHOD("RegisterStatusNotifierItem", "s", "", method_register_item, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("RegisterStatusNotifierHost", "s", "", method_register_host, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_PROPERTY("RegisteredStatusNotifierItems", "as", prop_registered_items, 0, SD_BUS_VTABLE_PROPERTY_EMITS_CHANGE),
    SD_BUS_PROPERTY("IsStatusNotifierHostRegistered", "b", prop_host_registered, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_PROPERTY("ProtocolVersion", "i", prop_protocol_version, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_SIGNAL("StatusNotifierItemRegistered", "s", 0),
    SD_BUS_SIGNAL("StatusNotifierItemUnregistered", "s", 0),
    SD_BUS_SIGNAL("StatusNotifierHostRegistered", "", 0),
    SD_BUS_VTABLE_END
};

// ---------------- Signal Handlers ----------------

static int on_name_owner_changed(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)userdata; (void)ret_err;
    const char *name = NULL, *old_owner = NULL, *new_owner = NULL;
    if (sd_bus_message_read(m, "sss", &name, &old_owner, &new_owner) < 0) return 0;
    if (!name || (new_owner && *new_owner)) return 0;

    for (int i = g_item_count - 1; i >= 0; i--) {
        if (strcmp(g_items[i].bus_name, name) == 0 ||
            strcmp(g_items[i].unique_owner, name) == 0) {
            remove_item_at(i);
        }
    }
    return 0;
}

static int on_item_signal(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)userdata; (void)ret_err;
    const char *sender = sd_bus_message_get_sender(m);
    const char *path = sd_bus_message_get_path(m);
    const char *member = sd_bus_message_get_member(m);
    if (!sender || !path || !member) return 0;

    if (strcmp(member, "NewIcon") != 0 &&
        strcmp(member, "NewAttentionIcon") != 0 &&
        strcmp(member, "NewTitle") != 0 &&
        strcmp(member, "NewToolTip") != 0 &&
        strcmp(member, "NewStatus") != 0 &&
        strcmp(member, "NewOverlayIcon") != 0) {
        return 0;
    }

    SniItem *it = find_item_by_sender_path(sender, path);
    if (it) {
        fetch_item_properties(it->bus_name, it->object_path, KDE_ITEM_IF, false);
    }
    return 0;
}

static int on_ext_watcher_signal(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)userdata; (void)ret_err;
    const char *member = sd_bus_message_get_member(m);
    const char *service = NULL;
    if (!member || sd_bus_message_read(m, "s", &service) < 0 || !service) return 0;
    if (strcmp(member, "StatusNotifierItemRegistered") == 0) {
        register_sni_item(service, NULL);
    } else if (strcmp(member, "StatusNotifierItemUnregistered") == 0) {
        for (int i = g_item_count - 1; i >= 0; i--) {
            if (strcmp(g_items[i].service_id, service) == 0 ||
                strcmp(g_items[i].bus_name, service) == 0) {
                remove_item_at(i);
            }
        }
    }
    return 0;
}

static int on_ext_items_reply(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)userdata; (void)ret_err;
    if (sd_bus_message_is_method_error(m, NULL)) return 0;
    if (sd_bus_message_enter_container(m, 'v', "as") < 0) return 0;
    if (sd_bus_message_enter_container(m, 'a', "s") < 0) {
        sd_bus_message_exit_container(m);
        return 0;
    }
    const char *item = NULL;
    while (sd_bus_message_read(m, "s", &item) > 0) {
        if (item && *item) register_sni_item(item, NULL);
    }
    sd_bus_message_exit_container(m);
    sd_bus_message_exit_container(m);
    return 0;
}

// ---------------- DBusMenu Support ----------------

static void strip_mnemonics(const char *src, char *dst, size_t dst_sz) {
    if (!src || dst_sz == 0) return;
    size_t di = 0;
    for (size_t i = 0; src[i] && di + 1 < dst_sz; i++) {
        if (src[i] == '_') {
            if (src[i + 1] == '_') {
                dst[di++] = '_';
                i++;
            }
            continue;
        }
        if (src[i] == '\r' || src[i] == '\n') {
            while (src[i + 1] == '\r' || src[i + 1] == '\n') i++;
            if (di > 0 && src[i + 1] && di + 5 < dst_sz) {
                dst[di++] = ' ';
                dst[di++] = (char)0xC2;
                dst[di++] = (char)0xB7;
                dst[di++] = ' ';
            }
            continue;
        }
        dst[di++] = src[i];
    }
    dst[di] = '\0';
}

static int parse_menu_node_props(sd_bus_message *m, SniMenuItem *item) {
    int r = sd_bus_message_enter_container(m, 'a', "{sv}");
    if (r < 0) return r;

    while ((r = sd_bus_message_enter_container(m, 'e', "sv")) > 0) {
        const char *key = NULL;
        if (sd_bus_message_read(m, "s", &key) < 0 || !key) {
            sd_bus_message_exit_container(m);
            break;
        }
        char vt = 0;
        const char *vc = NULL;
        if (sd_bus_message_peek_type(m, &vt, &vc) < 0 || vt != 'v') {
            sd_bus_message_exit_container(m);
            break;
        }

        if (strcmp(key, "label") == 0 && strcmp(vc, "s") == 0) {
            const char *s = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &s) >= 0 && s)
                    strip_mnemonics(s, item->label, sizeof(item->label));
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "enabled") == 0 && strcmp(vc, "b") == 0) {
            int b = 1;
            if (sd_bus_message_enter_container(m, 'v', "b") >= 0) {
                if (sd_bus_message_read(m, "b", &b) >= 0) item->enabled = (b != 0);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "visible") == 0 && strcmp(vc, "b") == 0) {
            int b = 1;
            if (sd_bus_message_enter_container(m, 'v', "b") >= 0) {
                if (sd_bus_message_read(m, "b", &b) >= 0) item->visible = (b != 0);
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "type") == 0 && strcmp(vc, "s") == 0) {
            const char *s = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &s) >= 0 && s && strcmp(s, "separator") == 0)
                    item->is_separator = true;
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "children-display") == 0 && strcmp(vc, "s") == 0) {
            const char *s = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &s) >= 0 && s && strcmp(s, "submenu") == 0)
                    item->has_submenu = true;
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "toggle-type") == 0 && strcmp(vc, "s") == 0) {
            const char *s = NULL;
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                if (sd_bus_message_read(m, "s", &s) >= 0 && s) {
                    if (strcmp(s, "checkmark") == 0) item->toggle_type = 1;
                    else if (strcmp(s, "radio") == 0) item->toggle_type = 2;
                }
                sd_bus_message_exit_container(m);
            }
        } else if (strcmp(key, "toggle-state") == 0 && strcmp(vc, "i") == 0) {
            int32_t ts = -1;
            if (sd_bus_message_enter_container(m, 'v', "i") >= 0) {
                if (sd_bus_message_read(m, "i", &ts) >= 0) item->toggle_state = ts;
                sd_bus_message_exit_container(m);
            }
        } else {
            sd_bus_message_skip(m, "v");
        }
        sd_bus_message_exit_container(m);
    }

    sd_bus_message_exit_container(m);
    return 0;
}

static int on_get_layout_reply(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)ret_err;
    MenuFetchCtx *ctx = (MenuFetchCtx *)userdata;
    if (sd_bus_message_is_method_error(m, NULL)) {
        free(ctx);
        return 0;
    }

    uint32_t rev = 0;
    if (sd_bus_message_read(m, "u", &rev) < 0) {
        free(ctx);
        return 0;
    }

    // Root node: (ia{sv}av)
    if (sd_bus_message_enter_container(m, 'r', "ia{sv}av") < 0) {
        free(ctx);
        return 0;
    }
    int32_t root_id = 0;
    if (sd_bus_message_read(m, "i", &root_id) < 0 ||
        sd_bus_message_skip(m, "a{sv}") < 0 ||
        sd_bus_message_enter_container(m, 'a', "v") < 0) {
        sd_bus_message_exit_container(m);
        free(ctx);
        return 0;
    }

    ctx->menu.count = 0;
    while (ctx->menu.count < SNI_MAX_MENU_ITEMS) {
        int r = sd_bus_message_enter_container(m, 'v', "(ia{sv}av)");
        if (r <= 0) break;

        if (sd_bus_message_enter_container(m, 'r', "ia{sv}av") >= 0) {
            SniMenuItem item;
            memset(&item, 0, sizeof(item));
            item.enabled = true;
            item.visible = true;
            item.toggle_state = -1;

            if (sd_bus_message_read(m, "i", &item.id) >= 0) {
                parse_menu_node_props(m, &item);
                // Check if child array is non-empty to detect submenus even without children-display
                if (sd_bus_message_enter_container(m, 'a', "v") >= 0) {
                    if (!sd_bus_message_at_end(m, 0)) item.has_submenu = true;
                    while (!sd_bus_message_at_end(m, 0)) {
                        if (sd_bus_message_skip(m, "v") < 0) break;
                    }
                    sd_bus_message_exit_container(m);
                }
                if (item.visible && (item.is_separator || item.label[0])) {
                    // Collapse consecutive or leading separators
                    bool skip_sep = item.is_separator &&
                                    (ctx->menu.count == 0 ||
                                     ctx->menu.items[ctx->menu.count - 1].is_separator);
                    if (!skip_sep) {
                        ctx->menu.items[ctx->menu.count++] = item;
                    }
                }
            }
            sd_bus_message_exit_container(m);
        }
        sd_bus_message_exit_container(m);
    }

    // Trim trailing separator
    while (ctx->menu.count > 0 && ctx->menu.items[ctx->menu.count - 1].is_separator) {
        ctx->menu.count--;
    }

    sd_bus_message_exit_container(m); // av
    sd_bus_message_exit_container(m); // root struct

    if (ctx->menu.count > 0 || ctx->menu.stack_depth > 0) {
        if (g_on_menu_ready) g_on_menu_ready(&ctx->menu);
    }
    free(ctx);
    return 0;
}

static void fetch_menu_layout(const SniMenu *seed, int32_t parent_id) {
    if (!g_bus || !seed || !seed->bus_name[0] || !seed->menu_path[0]) return;

    // Best-effort AboutToShow so Electron/GTK refresh dynamic menus
    sd_bus_call_method_async(g_bus, NULL, seed->bus_name, seed->menu_path,
                             DBUSMENU_IF, "AboutToShow", NULL, NULL, "i", parent_id);

    MenuFetchCtx *ctx = calloc(1, sizeof(*ctx));
    if (!ctx) return;
    ctx->menu = *seed;
    ctx->menu.parent_id = parent_id;
    ctx->menu.count = 0;

    sd_bus_message *call = NULL;
    if (sd_bus_message_new_method_call(g_bus, &call, seed->bus_name, seed->menu_path,
                                       DBUSMENU_IF, "GetLayout") < 0) {
        free(ctx);
        return;
    }
    int r = sd_bus_message_append(call, "ii", parent_id, (int32_t)2);
    if (r >= 0) {
        char *props[] = {
            "label", "enabled", "visible", "type",
            "toggle-type", "toggle-state", "children-display", NULL
        };
        r = sd_bus_message_append_strv(call, props);
    }
    if (r < 0 || sd_bus_call_async(g_bus, NULL, call, on_get_layout_reply, ctx, 0) < 0) {
        free(ctx);
    }
    sd_bus_message_unref(call);
}

// ---------------- Public Interactions ----------------

static int on_activate_reply(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)ret_err;
    ActivateCtx *ctx = (ActivateCtx *)userdata;
    if (sd_bus_message_is_method_error(m, NULL) && ctx->menu_path[0]) {
        SniMenu seed;
        memset(&seed, 0, sizeof(seed));
        snprintf(seed.bus_name, sizeof(seed.bus_name), "%s", ctx->bus_name);
        snprintf(seed.menu_path, sizeof(seed.menu_path), "%s", ctx->menu_path);
        snprintf(seed.title, sizeof(seed.title), "%s", ctx->title);
        seed.anchor_x = ctx->anchor_x;
        fetch_menu_layout(&seed, 0);
    }
    free(ctx);
    return 0;
}

void sni_tray_activate(SniItem *item, int x, int y, double anchor_x) {
    if (!g_bus || !item) return;
    if (item->item_is_menu && item->menu_path[0]) {
        sni_tray_context_menu(item, x, y, anchor_x);
        return;
    }
    ActivateCtx *ctx = calloc(1, sizeof(*ctx));
    if (!ctx) return;
    snprintf(ctx->bus_name, sizeof(ctx->bus_name), "%s", item->bus_name);
    snprintf(ctx->object_path, sizeof(ctx->object_path), "%s", item->object_path);
    snprintf(ctx->menu_path, sizeof(ctx->menu_path), "%s", item->menu_path);
    snprintf(ctx->title, sizeof(ctx->title), "%s", item->title[0] ? item->title : item->id);
    ctx->anchor_x = anchor_x;

    int r = sd_bus_call_method_async(
        g_bus, NULL, item->bus_name, item->object_path,
        KDE_ITEM_IF, "Activate", on_activate_reply, ctx, "ii", (int32_t)x, (int32_t)y);
    if (r < 0) free(ctx);
}

void sni_tray_secondary_activate(SniItem *item, int x, int y) {
    if (!g_bus || !item) return;
    sd_bus_call_method_async(
        g_bus, NULL, item->bus_name, item->object_path,
        KDE_ITEM_IF, "SecondaryActivate", NULL, NULL, "ii", (int32_t)x, (int32_t)y);
}

void sni_tray_context_menu(SniItem *item, int x, int y, double anchor_x) {
    if (!g_bus || !item) return;
    if (item->menu_path[0]) {
        SniMenu seed;
        memset(&seed, 0, sizeof(seed));
        snprintf(seed.bus_name, sizeof(seed.bus_name), "%s", item->bus_name);
        snprintf(seed.menu_path, sizeof(seed.menu_path), "%s", item->menu_path);
        snprintf(seed.title, sizeof(seed.title), "%s", item->title[0] ? item->title : item->id);
        seed.anchor_x = anchor_x;
        fetch_menu_layout(&seed, 0);
        return;
    }
    sd_bus_call_method_async(
        g_bus, NULL, item->bus_name, item->object_path,
        KDE_ITEM_IF, "ContextMenu", NULL, NULL, "ii", (int32_t)x, (int32_t)y);
}

void sni_tray_scroll(SniItem *item, int delta) {
    if (!g_bus || !item || delta == 0) return;
    sd_bus_call_method_async(
        g_bus, NULL, item->bus_name, item->object_path,
        KDE_ITEM_IF, "Scroll", NULL, NULL, "is", (int32_t)delta, "vertical");
}

void sni_tray_menu_click(const SniMenu *menu, int32_t item_id) {
    if (!g_bus || !menu || !menu->bus_name[0] || !menu->menu_path[0]) return;
    sd_bus_message *call = NULL;
    if (sd_bus_message_new_method_call(g_bus, &call, menu->bus_name, menu->menu_path,
                                       DBUSMENU_IF, "Event") < 0) {
        return;
    }
    uint32_t ts = (uint32_t)time(NULL);
    if (sd_bus_message_append(call, "isvu", item_id, "clicked", "s", "", ts) >= 0) {
        sd_bus_call_async(g_bus, NULL, call, NULL, NULL, 0);
    }
    sd_bus_message_unref(call);
}

void sni_tray_menu_open_submenu(const SniMenu *menu, int32_t submenu_id) {
    if (!menu) return;
    SniMenu next = *menu;
    if (next.stack_depth < 8) {
        next.parent_stack[next.stack_depth++] = menu->parent_id;
    }
    fetch_menu_layout(&next, submenu_id);
}

void sni_tray_menu_go_back(const SniMenu *menu) {
    if (!menu || menu->stack_depth <= 0) return;
    SniMenu prev = *menu;
    int32_t parent_id = prev.parent_stack[--prev.stack_depth];
    fetch_menu_layout(&prev, parent_id);
}

// ---------------- Connection Lifecycle ----------------

static void cleanup_bus(void) {
    g_kde_watcher_slot = sd_bus_slot_unref(g_kde_watcher_slot);
    g_fdo_watcher_slot = sd_bus_slot_unref(g_fdo_watcher_slot);
    g_name_owner_slot = sd_bus_slot_unref(g_name_owner_slot);
    g_kde_item_sig_slot = sd_bus_slot_unref(g_kde_item_sig_slot);
    g_fdo_item_sig_slot = sd_bus_slot_unref(g_fdo_item_sig_slot);
    g_ext_watcher_slot = sd_bus_slot_unref(g_ext_watcher_slot);
    if (g_bus) {
        sd_bus_flush_close_unref(g_bus);
        g_bus = NULL;
    }
    g_we_are_watcher = false;
}

static int open_session_bus(sd_bus **out_bus) {
    const char *env_addr = getenv("DBUS_SESSION_BUS_ADDRESS");
    if (env_addr && *env_addr && strcmp(env_addr, "disabled:") != 0) {
        return sd_bus_open_user(out_bus);
    }

    const char *rt = getenv("XDG_RUNTIME_DIR");
    if (!rt || !*rt) return -ENOENT;

    char sock_path[256];
    snprintf(sock_path, sizeof(sock_path), "%s/bus", rt);
    struct stat st;
    if (stat(sock_path, &st) != 0 || !S_ISSOCK(st.st_mode)) {
        return -ENOENT;
    }

    char addr[300];
    snprintf(addr, sizeof(addr), "unix:path=%s", sock_path);

    sd_bus *bus = NULL;
    int r = sd_bus_new(&bus);
    if (r < 0) return r;
    r = sd_bus_set_address(bus, addr);
    if (r < 0) { sd_bus_unref(bus); return r; }
    r = sd_bus_set_bus_client(bus, 1);
    if (r < 0) { sd_bus_unref(bus); return r; }
    r = sd_bus_negotiate_creds(bus, 1, SD_BUS_CREDS_UID | SD_BUS_CREDS_PID);
    if (r < 0) { sd_bus_unref(bus); return r; }
    r = sd_bus_start(bus);
    if (r < 0) { sd_bus_unref(bus); return r; }

    *out_bus = bus;
    return 0;
}

static bool connect_bus(void) {
    g_last_connect_attempt = time(NULL);
    cleanup_bus();

    if (open_session_bus(&g_bus) < 0 || !g_bus) {
        g_bus = NULL;
        return false;
    }

    // Export watcher interfaces
    sd_bus_add_object_vtable(g_bus, &g_kde_watcher_slot, WATCHER_PATH,
                             KDE_WATCHER_IF, watcher_vtable, NULL);
    sd_bus_add_object_vtable(g_bus, &g_fdo_watcher_slot, WATCHER_PATH,
                             FDO_WATCHER_IF, watcher_vtable, NULL);

    // Watch disconnects & item update signals
    sd_bus_match_signal(g_bus, &g_name_owner_slot,
                        "org.freedesktop.DBus", "/org/freedesktop/DBus",
                        "org.freedesktop.DBus", "NameOwnerChanged",
                        on_name_owner_changed, NULL);
    sd_bus_add_match(g_bus, &g_kde_item_sig_slot,
                     "type='signal',interface='" KDE_ITEM_IF "'",
                     on_item_signal, NULL);
    sd_bus_add_match(g_bus, &g_fdo_item_sig_slot,
                     "type='signal',interface='" FDO_ITEM_IF "'",
                     on_item_signal, NULL);

    // Register host name
    char host_name[96];
    snprintf(host_name, sizeof(host_name), "org.kde.StatusNotifierHost-%d", (int)getpid());
    sd_bus_request_name(g_bus, host_name, 0);

    // Try to become StatusNotifierWatcher; if one already exists, subscribe as a host
    int r = sd_bus_request_name(g_bus, KDE_WATCHER_BUS, SD_BUS_NAME_ALLOW_REPLACEMENT);
    if (r >= 0) {
        g_we_are_watcher = true;
        sd_bus_request_name(g_bus, FDO_WATCHER_BUS, SD_BUS_NAME_ALLOW_REPLACEMENT);
    } else {
        g_we_are_watcher = false;
        sd_bus_add_match(g_bus, &g_ext_watcher_slot,
                         "type='signal',interface='" KDE_WATCHER_IF "'",
                         on_ext_watcher_signal, NULL);
        sd_bus_call_method_async(g_bus, NULL, KDE_WATCHER_BUS, WATCHER_PATH,
                                 KDE_WATCHER_IF, "RegisterStatusNotifierHost",
                                 NULL, NULL, "s", host_name);
        sd_bus_call_method_async(g_bus, NULL, KDE_WATCHER_BUS, WATCHER_PATH,
                                 "org.freedesktop.DBus.Properties", "Get",
                                 on_ext_items_reply, NULL, "ss",
                                 KDE_WATCHER_IF, "RegisteredStatusNotifierItems");
    }

    return true;
}

bool sni_tray_init(SniChangeCallback on_change, SniMenuReadyCallback on_menu_ready) {
    g_on_change = on_change;
    g_on_menu_ready = on_menu_ready;
    return connect_bus();
}

void sni_tray_shutdown(void) {
    for (int i = 0; i < g_item_count; i++) {
        free_item_surfaces(&g_items[i]);
    }
    g_item_count = 0;
    clear_app_icon_cache();
    cleanup_bus();
}

void sni_tray_maybe_reconnect(void) {
    if (g_bus) return;
    time_t now = time(NULL);
    if (now - g_last_connect_attempt >= 5) {
        if (connect_bus()) notify_change();
    }
}

int sni_tray_get_poll_fd(short *events_out, int *timeout_ms_out) {
    if (!g_bus) return -1;
    int fd = sd_bus_get_fd(g_bus);
    if (fd < 0) return -1;
    if (events_out) {
        int ev = sd_bus_get_events(g_bus);
        *events_out = (short)(ev >= 0 ? ev : POLLIN);
    }
    if (timeout_ms_out) {
        uint64_t usec = UINT64_MAX;
        if (sd_bus_get_timeout(g_bus, &usec) >= 0 && usec != UINT64_MAX) {
            struct timespec ts;
            clock_gettime(CLOCK_MONOTONIC, &ts);
            uint64_t now_us = (uint64_t)ts.tv_sec * 1000000ULL + (uint64_t)ts.tv_nsec / 1000ULL;
            if (usec <= now_us) *timeout_ms_out = 0;
            else {
                uint64_t diff_ms = (usec - now_us) / 1000ULL;
                *timeout_ms_out = diff_ms > 1000 ? 1000 : (int)diff_ms;
            }
        }
    }
    return fd;
}

void sni_tray_dispatch(void) {
    if (!g_bus) return;
    for (;;) {
        int r = sd_bus_process(g_bus, NULL);
        if (r > 0) continue;
        if (r < 0) {
            // Bus disconnected — clear stale items and reconnect later
            for (int i = 0; i < g_item_count; i++) free_item_surfaces(&g_items[i]);
            g_item_count = 0;
            cleanup_bus();
            notify_change();
        }
        break;
    }
    // Non-blocking flush via poll loop (sni_tray_get_poll_fd reports POLLOUT when needed);
    // never block the Wayland bar loop inside sd_bus_flush().
}

int sni_tray_count(void) {
    return g_item_count;
}

SniItem *sni_tray_item(int idx) {
    if (idx < 0 || idx >= g_item_count) return NULL;
    return &g_items[idx];
}

bool sni_tray_item_visible(const SniItem *item) {
    if (!item) return false;
    if (strcasecmp(item->status, "Passive") == 0) return false;
    return true;
}
