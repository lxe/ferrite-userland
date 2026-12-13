// ferrite-shot: Instant freeze-frame, zero-flash Wayland screenshot tool for Ferrite OS.
//
// Captures the live compositor framebuffer (including open menus, popovers, hover states,
// and the mouse cursor) via wlr-screencopy BEFORE mapping any overlay or taking focus.
// Displays the frozen 1:1 native capture on a layer-shell OVERLAY surface with a desynced
// dirty-rect Cairo subsurface for 120 FPS selection, then crops directly from memory.

#define _GNU_SOURCE
#include <cairo/cairo.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <math.h>
#include <pango/pangocairo.h>
#include <png.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <wayland-cursor.h>

#include "cursor-shape-v1-client-protocol.h"
#include "viewporter-client-protocol.h"
#include "wlr-layer-shell-unstable-v1-client-protocol.h"
#include "wlr-screencopy-unstable-v1-client-protocol.h"
#include "xdg-output-unstable-v1-client-protocol.h"

#define MAX_OUTPUTS 8
#define MAX_SHM_FORMATS 64

// Obsidian dim veil outside selection (premultiplied RGBA)
#define VEIL_R 0.043
#define VEIL_G 0.051
#define VEIL_B 0.071
#define VEIL_A 0.44

typedef struct {
    int x, y, w, h;
} Rect;

typedef struct Output Output;
typedef struct {
    Output *owner;
    struct wl_buffer *wl_buf;
    uint8_t *data;
    size_t size;
    int w, h, stride;
    cairo_surface_t *surf;
    cairo_t *cr;
    bool busy;
    bool initialized;
    bool had_sel;
    Rect prev_sel_dirty;
    bool had_hint;
    Rect prev_hint_dirty;
    bool had_cross;
    int prev_cx, prev_cy;
} UiBuf;

struct Output {
    struct wl_output *wl_output;
    struct zxdg_output_v1 *xdg_output;
    uint32_t name;
    int logical_x, logical_y;
    int logical_w, logical_h;
    int mode_w, mode_h;
    int scale_int;
    bool xdg_size_set;

    // Screencopy capture buffer (native physical pixels)
    struct zwlr_screencopy_frame_v1 *sc_frame;
    struct wl_buffer *cap_buf;
    uint8_t *cap_data;
    size_t cap_size;
    uint32_t cap_fmt;
    uint32_t cap_w, cap_h, cap_stride;
    bool y_invert;
    bool cap_done;
    bool cap_failed;

    // Display buffer for bg_surface (usually == cap_buf with zero copy)
    struct wl_buffer *bg_buf;
    uint8_t *bg_extra_data;
    size_t bg_extra_size;
    bool bg_owns_extra;

    // Overlay surfaces: bg_surface (frozen screenshot) + ui_surface (subsurface selection UI)
    struct wl_surface *bg_surface;
    struct wp_viewport *bg_viewport;
    struct zwlr_layer_surface_v1 *bg_layer;
    bool configured;
    bool frame1_committed;

    struct wl_surface *ui_surface;
    struct wp_viewport *ui_viewport;
    struct wl_subsurface *ui_subsurface;
    struct wl_callback *frame_cb;
    bool frame_pending;
    bool ui_dirty;
    UiBuf ui_bufs[2];
};

static struct wl_display *display;
static struct wl_compositor *compositor;
static struct wl_subcompositor *subcompositor;
static struct wl_shm *shm;
static struct wl_seat *seat;
static struct wl_pointer *pointer;
static struct wl_keyboard *keyboard;
static struct zwlr_layer_shell_v1 *layer_shell;
static struct zwlr_screencopy_manager_v1 *screencopy_mgr;
static struct wp_viewporter *viewporter;
static struct zxdg_output_manager_v1 *xdg_output_mgr;
static struct wp_cursor_shape_manager_v1 *cursor_shape_mgr;
static struct wp_cursor_shape_device_v1 *cursor_shape_dev;

// Fallback wl_cursor_theme when wp_cursor_shape_v1 is unavailable
static struct wl_cursor_theme *cursor_theme;
static struct wl_surface *cursor_surface;

static uint32_t shm_formats[MAX_SHM_FORMATS];
static int n_shm_formats = 0;

static Output outputs[MAX_OUTPUTS];
static int n_outputs = 0;

static bool running = true;
static bool accepted = false;
static bool capture_full_output = false;

static Output *active_out = NULL;
static bool ptr_inside = false;
static double ptr_x = 0.0, ptr_y = 0.0;
static bool dragging = false;
static double sel_x0 = 0.0, sel_y0 = 0.0;
static double sel_x1 = 0.0, sel_y1 = 0.0;

static PangoFontDescription *font_badge = NULL;
static PangoFontDescription *font_hint = NULL;

// ---------------- Helpers ----------------

static int clamp_int(int v, int lo, int hi) {
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static bool shm_format_supported(uint32_t fmt) {
    for (int i = 0; i < n_shm_formats; i++) {
        if (shm_formats[i] == fmt) return true;
    }
    return fmt == WL_SHM_FORMAT_ARGB8888 || fmt == WL_SHM_FORMAT_XRGB8888;
}

static int create_shm_memfd(size_t size, void **out_ptr) {
    int fd = memfd_create("ferrite-shot", MFD_CLOEXEC);
    if (fd < 0) return -1;
    if (ftruncate(fd, (off_t)size) < 0) {
        close(fd);
        return -1;
    }
    void *p = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (p == MAP_FAILED) {
        close(fd);
        return -1;
    }
    *out_ptr = p;
    return fd;
}

static struct wl_buffer *create_shm_buffer(uint32_t w, uint32_t h, uint32_t stride,
                                           uint32_t fmt, uint8_t **out_data, size_t *out_size) {
    size_t sz = (size_t)stride * (size_t)h;
    void *ptr = NULL;
    int fd = create_shm_memfd(sz, &ptr);
    if (fd < 0) return NULL;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, (int32_t)sz);
    struct wl_buffer *buf = wl_shm_pool_create_buffer(pool, 0, (int32_t)w, (int32_t)h,
                                                      (int32_t)stride, fmt);
    wl_shm_pool_destroy(pool);
    close(fd);
    *out_data = (uint8_t *)ptr;
    *out_size = sz;
    return buf;
}

static void rounded_rect_path(cairo_t *cr, double x, double y, double w, double h, double r) {
    if (r > w * 0.5) r = w * 0.5;
    if (r > h * 0.5) r = h * 0.5;
    cairo_new_sub_path(cr);
    cairo_arc(cr, x + w - r, y + r, r, -M_PI * 0.5, 0);
    cairo_arc(cr, x + w - r, y + h - r, r, 0, M_PI * 0.5);
    cairo_arc(cr, x + r, y + h - r, r, M_PI * 0.5, M_PI);
    cairo_arc(cr, x + r, y + r, r, M_PI, M_PI * 1.5);
    cairo_close_path(cr);
}

static Rect clamp_rect(Rect r, int max_w, int max_h) {
    int x1 = clamp_int(r.x, 0, max_w);
    int y1 = clamp_int(r.y, 0, max_h);
    int x2 = clamp_int(r.x + r.w, 0, max_w);
    int y2 = clamp_int(r.y + r.h, 0, max_h);
    return (Rect){ x1, y1, x2 - x1, y2 - y1 };
}

static void get_sel_rect(double *rx, double *ry, double *rw, double *rh) {
    double x0 = sel_x0 < sel_x1 ? sel_x0 : sel_x1;
    double y0 = sel_y0 < sel_y1 ? sel_y0 : sel_y1;
    double x1 = sel_x0 > sel_x1 ? sel_x0 : sel_x1;
    double y1 = sel_y0 > sel_y1 ? sel_y0 : sel_y1;
    *rx = x0;
    *ry = y0;
    *rw = x1 - x0;
    *rh = y1 - y0;
}

static void fill_veil_rect(cairo_t *cr, Rect r) {
    if (r.w <= 0 || r.h <= 0) return;
    cairo_save(cr);
    cairo_rectangle(cr, r.x, r.y, r.w, r.h);
    cairo_clip(cr);
    cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
    cairo_set_source_rgba(cr, VEIL_R, VEIL_G, VEIL_B, VEIL_A);
    cairo_paint(cr);
    cairo_restore(cr);
}

// ---------------- UI Subsurface Double-Buffered Dirty Rendering ----------------

static void render_ui(Output *o, bool sync_frame1);

static void ui_buf_release(void *data, struct wl_buffer *wl_buf) {
    (void)wl_buf;
    UiBuf *b = (UiBuf *)data;
    b->busy = false;
    if (b->owner && b->owner->ui_dirty && !b->owner->frame_pending && running) {
        render_ui(b->owner, false);
    }
}

static const struct wl_buffer_listener ui_buf_listener = {
    .release = ui_buf_release,
};

static bool ensure_ui_buf(Output *o, UiBuf *b, int w, int h) {
    b->owner = o;
    if (b->wl_buf && b->w == w && b->h == h) return true;
    if (b->cr) { cairo_destroy(b->cr); b->cr = NULL; }
    if (b->surf) { cairo_surface_destroy(b->surf); b->surf = NULL; }
    if (b->wl_buf) { wl_buffer_destroy(b->wl_buf); b->wl_buf = NULL; }
    if (b->data) { munmap(b->data, b->size); b->data = NULL; }

    int stride = cairo_format_stride_for_width(CAIRO_FORMAT_ARGB32, w);
    b->wl_buf = create_shm_buffer((uint32_t)w, (uint32_t)h, (uint32_t)stride,
                                  WL_SHM_FORMAT_ARGB8888, &b->data, &b->size);
    if (!b->wl_buf) return false;
    wl_buffer_add_listener(b->wl_buf, &ui_buf_listener, b);
    b->w = w;
    b->h = h;
    b->stride = stride;
    b->surf = cairo_image_surface_create_for_data(b->data, CAIRO_FORMAT_ARGB32, w, h, stride);
    b->cr = cairo_create(b->surf);
    b->busy = false;
    b->initialized = false;
    b->had_sel = false;
    b->had_hint = false;
    b->had_cross = false;
    return true;
}

static void ui_frame_done(void *data, struct wl_callback *cb, uint32_t time_ms) {
    (void)time_ms;
    Output *o = (Output *)data;
    wl_callback_destroy(cb);
    o->frame_cb = NULL;
    o->frame_pending = false;
    if (o->ui_dirty && running) {
        render_ui(o, false);
    }
}

static const struct wl_callback_listener ui_frame_listener = {
    .done = ui_frame_done,
};

static void draw_badge_pill(cairo_t *cr, PangoFontDescription *font, const char *text,
                            double cx, double top_y, bool center_x,
                            int max_w, int max_h, Rect *out_bounds) {
    PangoLayout *layout = pango_cairo_create_layout(cr);
    pango_layout_set_font_description(layout, font);
    pango_layout_set_text(layout, text, -1);
    int tw = 0, th = 0;
    pango_layout_get_pixel_size(layout, &tw, &th);

    double pad_x = 10.0, pad_y = 5.0;
    double pw = (double)tw + pad_x * 2.0;
    double ph = (double)th + pad_y * 2.0;
    double px = center_x ? (cx - pw * 0.5) : cx;
    double py = top_y;

    if (px < 8.0) px = 8.0;
    if (px + pw > (double)max_w - 8.0) px = (double)max_w - 8.0 - pw;
    if (py < 8.0) py = 8.0;
    if (py + ph > (double)max_h - 8.0) py = (double)max_h - 8.0 - ph;

    cairo_save(cr);
    cairo_set_operator(cr, CAIRO_OPERATOR_OVER);
    rounded_rect_path(cr, px, py, pw, ph, 7.0);
    cairo_set_source_rgba(cr, 0.082, 0.090, 0.118, 0.90);
    cairo_fill_preserve(cr);
    cairo_set_line_width(cr, 1.0);
    cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.14);
    cairo_stroke(cr);

    cairo_set_source_rgba(cr, 0.933, 0.941, 0.961, 0.96);
    cairo_move_to(cr, px + pad_x, py + pad_y);
    pango_cairo_show_layout(cr, layout);
    cairo_restore(cr);

    g_object_unref(layout);

    if (out_bounds) {
        *out_bounds = clamp_rect((Rect){
            (int)floor(px) - 3, (int)floor(py) - 3,
            (int)ceil(pw) + 6, (int)ceil(ph) + 6
        }, max_w, max_h);
    }
}

static void render_ui(Output *o, bool sync_frame1) {
    if (!running || !o->ui_surface || !o->configured || o->logical_w <= 0 || o->logical_h <= 0) return;
    if (!sync_frame1 && o->frame_pending) {
        o->ui_dirty = true;
        return;
    }

    int idx = -1;
    for (int i = 0; i < 2; i++) {
        if (!o->ui_bufs[i].busy) { idx = i; break; }
    }
    if (idx < 0) {
        o->ui_dirty = true;
        return;
    }

    UiBuf *b = &o->ui_bufs[idx];
    if (!ensure_ui_buf(o, b, o->logical_w, o->logical_h)) return;

    cairo_t *cr = b->cr;
    int W = b->w, H = b->h;
    bool full_damage = false;

    Rect dmg[12];
    int ndmg = 0;
    #define ADD_DMG(r) do { \
        Rect _cr = clamp_rect((r), W, H); \
        if (_cr.w > 0 && _cr.h > 0 && ndmg < 12) dmg[ndmg++] = _cr; \
    } while (0)

    if (!b->initialized) {
        cairo_save(cr);
        cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
        cairo_set_source_rgba(cr, VEIL_R, VEIL_G, VEIL_B, VEIL_A);
        cairo_paint(cr);
        cairo_restore(cr);
        b->initialized = true;
        b->had_sel = false;
        b->had_hint = false;
        b->had_cross = false;
        full_damage = true;
    } else {
        // Restore previously painted areas cleanly back to the obsidian veil
        if (b->had_sel) {
            fill_veil_rect(cr, b->prev_sel_dirty);
            ADD_DMG(b->prev_sel_dirty);
            b->had_sel = false;
        }
        if (b->had_hint) {
            fill_veil_rect(cr, b->prev_hint_dirty);
            ADD_DMG(b->prev_hint_dirty);
            b->had_hint = false;
        }
        if (b->had_cross) {
            Rect vx = clamp_rect((Rect){ b->prev_cx - 2, 0, 5, H }, W, H);
            Rect hy = clamp_rect((Rect){ 0, b->prev_cy - 2, W, 5 }, W, H);
            fill_veil_rect(cr, vx);
            fill_veil_rect(cr, hy);
            ADD_DMG(vx);
            ADD_DMG(hy);
            b->had_cross = false;
        }
    }

    bool is_active = (active_out == o);
    bool show_sel = is_active && dragging;

    if (show_sel) {
        double rx, ry, rw, rh;
        get_sel_rect(&rx, &ry, &rw, &rh);
        int ix = clamp_int((int)floor(rx), 0, W);
        int iy = clamp_int((int)floor(ry), 0, H);
        int ix2 = clamp_int((int)ceil(rx + rw), 0, W);
        int iy2 = clamp_int((int)ceil(ry + rh), 0, H);
        int iw = ix2 - ix;
        int ih = iy2 - iy;

        if (iw >= 1 && ih >= 1) {
            // 1. Cut transparent window through veil so 1:1 frozen screenshot shines cleanly
            cairo_save(cr);
            cairo_set_operator(cr, CAIRO_OPERATOR_CLEAR);
            cairo_rectangle(cr, ix, iy, iw, ih);
            cairo_fill(cr);
            cairo_restore(cr);

            // 2. Subtle outer dark contrast shadow so hairline pops on bright backgrounds
            cairo_save(cr);
            cairo_set_operator(cr, CAIRO_OPERATOR_OVER);
            cairo_set_line_width(cr, 1.0);
            cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, 0.55);
            cairo_rectangle(cr, ix - 1.5, iy - 1.5, iw + 3.0, ih + 3.0);
            cairo_stroke(cr);

            // 3. Crisp porcelain hairline border
            cairo_set_line_width(cr, 1.5);
            cairo_set_source_rgba(cr, 0.933, 0.941, 0.961, 0.95);
            cairo_rectangle(cr, ix - 0.5, iy - 0.5, iw + 1.0, ih + 1.0);
            cairo_stroke(cr);

            // 4. Studio corner L-brackets in Ferrite Iris (#8b88f9)
            double arm = 10.0;
            if (arm > iw * 0.35) arm = iw * 0.35;
            if (arm > ih * 0.35) arm = ih * 0.35;
            if (arm >= 3.0) {
                cairo_set_line_width(cr, 2.2);
                cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
                cairo_set_source_rgba(cr, 0.545, 0.533, 0.976, 0.98);
                double xL = ix - 0.5, xR = ix + iw + 0.5;
                double yT = iy - 0.5, yB = iy + ih + 0.5;
                // TL
                cairo_move_to(cr, xL, yT + arm); cairo_line_to(cr, xL, yT); cairo_line_to(cr, xL + arm, yT);
                // TR
                cairo_move_to(cr, xR - arm, yT); cairo_line_to(cr, xR, yT); cairo_line_to(cr, xR, yT + arm);
                // BL
                cairo_move_to(cr, xL, yB - arm); cairo_line_to(cr, xL, yB); cairo_line_to(cr, xL + arm, yB);
                // BR
                cairo_move_to(cr, xR - arm, yB); cairo_line_to(cr, xR, yB); cairo_line_to(cr, xR, yB - arm);
                cairo_stroke(cr);
            }
            cairo_restore(cr);

            // 5. Physical-pixel dimension badge above selection (or below if near top)
            int phys_w = (int)llround((double)iw * (double)o->cap_w / (double)W);
            int phys_h = (int)llround((double)ih * (double)o->cap_h / (double)H);
            if (phys_w < 1) phys_w = 1;
            if (phys_h < 1) phys_h = 1;
            char dim[48];
            snprintf(dim, sizeof(dim), "%d × %d", phys_w, phys_h);
            double badge_y = (iy >= 38) ? (double)(iy - 34) : (double)(iy2 + 10);
            if (badge_y + 30.0 > (double)H) badge_y = (double)(iy + 10);

            Rect badge_r = {0};
            draw_badge_pill(cr, font_badge, dim, (double)ix, badge_y, false, W, H, &badge_r);

            Rect box_r = clamp_rect((Rect){ ix - 6, iy - 6, iw + 12, ih + 12 }, W, H);
            int ux1 = box_r.x < badge_r.x ? box_r.x : badge_r.x;
            int uy1 = box_r.y < badge_r.y ? box_r.y : badge_r.y;
            int ux2 = (box_r.x + box_r.w) > (badge_r.x + badge_r.w) ? (box_r.x + box_r.w) : (badge_r.x + badge_r.w);
            int uy2 = (box_r.y + box_r.h) > (badge_r.y + badge_r.h) ? (box_r.y + box_r.h) : (badge_r.y + badge_r.h);
            b->prev_sel_dirty = clamp_rect((Rect){ ux1, uy1, ux2 - ux1, uy2 - uy1 }, W, H);
            b->had_sel = true;
            ADD_DMG(b->prev_sel_dirty);
        }
    } else {
        // Aiming mode: subtle full-screen crosshair guides + top-center hint pill
        if (is_active && ptr_inside) {
            int cx = clamp_int((int)llround(ptr_x), 0, W - 1);
            int cy = clamp_int((int)llround(ptr_y), 0, H - 1);
            cairo_save(cr);
            cairo_set_operator(cr, CAIRO_OPERATOR_OVER);
            cairo_set_line_width(cr, 1.0);
            cairo_set_source_rgba(cr, 0.933, 0.941, 0.961, 0.16);
            cairo_move_to(cr, cx + 0.5, 0);
            cairo_line_to(cr, cx + 0.5, H);
            cairo_move_to(cr, 0, cy + 0.5);
            cairo_line_to(cr, W, cy + 0.5);
            cairo_stroke(cr);
            cairo_restore(cr);

            b->had_cross = true;
            b->prev_cx = cx;
            b->prev_cy = cy;
            ADD_DMG(((Rect){ cx - 2, 0, 5, H }));
            ADD_DMG(((Rect){ 0, cy - 2, W, 5 }));
        }
        if (is_active || active_out == NULL) {
            Rect hint_r = {0};
            draw_badge_pill(cr, font_hint,
                            "Drag to select  ·  Click or Enter for full screen  ·  Esc to cancel",
                            (double)W * 0.5, 20.0, true, W, H, &hint_r);
            b->prev_hint_dirty = hint_r;
            b->had_hint = true;
            ADD_DMG(hint_r);
        }
    }

    cairo_surface_flush(b->surf);

    b->busy = true;
    o->ui_dirty = false;
    wl_surface_attach(o->ui_surface, b->wl_buf, 0, 0);
    if (full_damage) {
        wl_surface_damage_buffer(o->ui_surface, 0, 0, W, H);
    } else {
        for (int i = 0; i < ndmg; i++) {
            wl_surface_damage_buffer(o->ui_surface, dmg[i].x, dmg[i].y, dmg[i].w, dmg[i].h);
        }
    }
    if (!sync_frame1) {
        o->frame_cb = wl_surface_frame(o->ui_surface);
        wl_callback_add_listener(o->frame_cb, &ui_frame_listener, o);
        o->frame_pending = true;
    }
    wl_surface_commit(o->ui_surface);

    #undef ADD_DMG
}

// ---------------- Layer Shell ----------------

static void layer_configure(void *data, struct zwlr_layer_surface_v1 *ls,
                            uint32_t serial, uint32_t w, uint32_t h) {
    Output *o = (Output *)data;
    zwlr_layer_surface_v1_ack_configure(ls, serial);
    if (w > 0) o->logical_w = (int)w;
    if (h > 0) o->logical_h = (int)h;
    o->configured = true;

    if (o->bg_viewport && o->logical_w > 0 && o->logical_h > 0) {
        wp_viewport_set_destination(o->bg_viewport, o->logical_w, o->logical_h);
    }
    if (o->ui_viewport && o->logical_w > 0 && o->logical_h > 0) {
        wp_viewport_set_destination(o->ui_viewport, o->logical_w, o->logical_h);
    }
    if (o->logical_w > 0 && o->logical_h > 0) {
        struct wl_region *opaque = wl_compositor_create_region(compositor);
        wl_region_add(opaque, 0, 0, o->logical_w, o->logical_h);
        wl_surface_set_opaque_region(o->bg_surface, opaque);
        wl_region_destroy(opaque);
    }

    if (!o->frame1_committed) {
        // Atomic first frame: commit synced UI subsurface + frozen screenshot bg_surface together
        render_ui(o, true);
        wl_surface_attach(o->bg_surface, o->bg_buf, 0, 0);
        wl_surface_damage_buffer(o->bg_surface, 0, 0, (int32_t)o->cap_w, (int32_t)o->cap_h);
        wl_surface_commit(o->bg_surface);
        // Switch UI subsurface to desync so dragging NEVER re-commits the 49MB bg texture
        wl_subsurface_set_desync(o->ui_subsurface);
        o->frame1_committed = true;
    } else {
        o->ui_dirty = true;
        render_ui(o, false);
    }
}

static void layer_closed(void *data, struct zwlr_layer_surface_v1 *ls) {
    (void)data; (void)ls;
    running = false;
}

static const struct zwlr_layer_surface_v1_listener layer_listener = {
    .configure = layer_configure,
    .closed = layer_closed,
};

// ---------------- Screencopy ----------------

static void sc_buffer(void *data, struct zwlr_screencopy_frame_v1 *frame,
                      uint32_t format, uint32_t width, uint32_t height, uint32_t stride) {
    Output *o = (Output *)data;
    if (o->cap_buf) return;
    o->cap_fmt = format;
    o->cap_w = width;
    o->cap_h = height;
    o->cap_stride = stride;
    o->cap_buf = create_shm_buffer(width, height, stride, format, &o->cap_data, &o->cap_size);
    if (!o->cap_buf) {
        o->cap_failed = true;
        return;
    }
    zwlr_screencopy_frame_v1_copy(frame, o->cap_buf);
}

static void sc_flags(void *data, struct zwlr_screencopy_frame_v1 *frame, uint32_t flags) {
    (void)frame;
    Output *o = (Output *)data;
    o->y_invert = (flags & ZWLR_SCREENCOPY_FRAME_V1_FLAGS_Y_INVERT) != 0;
}

static void sc_ready(void *data, struct zwlr_screencopy_frame_v1 *frame,
                     uint32_t tv_sec_hi, uint32_t tv_sec_lo, uint32_t tv_nsec) {
    (void)frame; (void)tv_sec_hi; (void)tv_sec_lo; (void)tv_nsec;
    Output *o = (Output *)data;
    o->cap_done = true;
}

static void sc_failed(void *data, struct zwlr_screencopy_frame_v1 *frame) {
    (void)frame;
    Output *o = (Output *)data;
    o->cap_failed = true;
}

static void sc_damage(void *d, struct zwlr_screencopy_frame_v1 *f,
                      uint32_t x, uint32_t y, uint32_t w, uint32_t h) {
    (void)d; (void)f; (void)x; (void)y; (void)w; (void)h;
}
static void sc_linux_dmabuf(void *d, struct zwlr_screencopy_frame_v1 *f,
                            uint32_t fmt, uint32_t w, uint32_t h) {
    (void)d; (void)f; (void)fmt; (void)w; (void)h;
}
static void sc_buffer_done(void *d, struct zwlr_screencopy_frame_v1 *f) { (void)d; (void)f; }

static const struct zwlr_screencopy_frame_v1_listener sc_listener = {
    .buffer = sc_buffer,
    .flags = sc_flags,
    .ready = sc_ready,
    .failed = sc_failed,
    .damage = sc_damage,
    .linux_dmabuf = sc_linux_dmabuf,
    .buffer_done = sc_buffer_done,
};

// ---------------- Pixel Conversion & PNG Encoding ----------------

static void flip_rows_inplace(uint8_t *data, uint32_t h, uint32_t stride) {
    uint8_t *tmp = malloc(stride);
    if (!tmp) return;
    for (uint32_t y = 0; y < h / 2; y++) {
        uint8_t *r0 = data + (size_t)y * stride;
        uint8_t *r1 = data + (size_t)(h - 1 - y) * stride;
        memcpy(tmp, r0, stride);
        memcpy(r0, r1, stride);
        memcpy(r1, tmp, stride);
    }
    free(tmp);
}

static void unpack_row_to_rgb(const uint8_t *src, uint32_t fmt, int x0, int w, uint8_t *dst_rgb) {
    switch (fmt) {
    case WL_SHM_FORMAT_BGR888:
        // GL_RGB: bytes in memory are [R, G, B]
        memcpy(dst_rgb, src + (size_t)x0 * 3, (size_t)w * 3);
        break;
    case WL_SHM_FORMAT_RGB888:
        // Bytes in memory are [B, G, R]
        for (int i = 0; i < w; i++) {
            const uint8_t *p = src + (size_t)(x0 + i) * 3;
            dst_rgb[i * 3 + 0] = p[2];
            dst_rgb[i * 3 + 1] = p[1];
            dst_rgb[i * 3 + 2] = p[0];
        }
        break;
    case WL_SHM_FORMAT_XRGB8888:
    case WL_SHM_FORMAT_ARGB8888:
        // Little-endian [B, G, R, X/A]
        for (int i = 0; i < w; i++) {
            const uint8_t *p = src + (size_t)(x0 + i) * 4;
            dst_rgb[i * 3 + 0] = p[2];
            dst_rgb[i * 3 + 1] = p[1];
            dst_rgb[i * 3 + 2] = p[0];
        }
        break;
    case WL_SHM_FORMAT_XBGR8888:
    case WL_SHM_FORMAT_ABGR8888:
        // Little-endian [R, G, B, X/A]
        for (int i = 0; i < w; i++) {
            const uint8_t *p = src + (size_t)(x0 + i) * 4;
            dst_rgb[i * 3 + 0] = p[0];
            dst_rgb[i * 3 + 1] = p[1];
            dst_rgb[i * 3 + 2] = p[2];
        }
        break;
    default:
        // Fallback assume 4-byte BGRX
        for (int i = 0; i < w; i++) {
            const uint8_t *p = src + (size_t)(x0 + i) * 4;
            dst_rgb[i * 3 + 0] = p[2];
            dst_rgb[i * 3 + 1] = p[1];
            dst_rgb[i * 3 + 2] = p[0];
        }
        break;
    }
}

static bool prepare_display_buffer(Output *o) {
    if (o->y_invert) {
        flip_rows_inplace(o->cap_data, o->cap_h, o->cap_stride);
        o->y_invert = false;
    }
    if (shm_format_supported(o->cap_fmt)) {
        o->bg_buf = o->cap_buf;
        return true;
    }
    // Fallback: convert to universal XRGB8888 if compositor doesn't accept cap_fmt on wl_shm
    uint32_t stride = o->cap_w * 4;
    o->bg_buf = create_shm_buffer(o->cap_w, o->cap_h, stride, WL_SHM_FORMAT_XRGB8888,
                                  &o->bg_extra_data, &o->bg_extra_size);
    if (!o->bg_buf) return false;
    o->bg_owns_extra = true;
    uint8_t *row_rgb = malloc((size_t)o->cap_w * 3);
    if (!row_rgb) return false;
    for (uint32_t y = 0; y < o->cap_h; y++) {
        unpack_row_to_rgb(o->cap_data + (size_t)y * o->cap_stride, o->cap_fmt, 0, (int)o->cap_w, row_rgb);
        uint8_t *dst = o->bg_extra_data + (size_t)y * stride;
        for (uint32_t x = 0; x < o->cap_w; x++) {
            dst[x * 4 + 0] = row_rgb[x * 3 + 2];
            dst[x * 4 + 1] = row_rgb[x * 3 + 1];
            dst[x * 4 + 2] = row_rgb[x * 3 + 0];
            dst[x * 4 + 3] = 0xFF;
        }
    }
    free(row_rgb);
    return true;
}

static bool save_cropped_png(const Output *o, int px, int py, int pw, int ph, const char *path) {
    FILE *fp = fopen(path, "wb");
    if (!fp) {
        fprintf(stderr, "ferrite-shot: failed to open %s: %s\n", path, strerror(errno));
        return false;
    }

    png_structp png = png_create_write_struct(PNG_LIBPNG_VER_STRING, NULL, NULL, NULL);
    png_infop info = png ? png_create_info_struct(png) : NULL;
    if (!png || !info) {
        if (png) png_destroy_write_struct(&png, &info);
        fclose(fp);
        return false;
    }
    if (setjmp(png_jmpbuf(png))) {
        png_destroy_write_struct(&png, &info);
        fclose(fp);
        return false;
    }

    png_init_io(png, fp);
    png_set_compression_level(png, 3);
    png_set_filter(png, 0, PNG_FILTER_SUB);
    png_set_IHDR(png, info, (png_uint_32)pw, (png_uint_32)ph, 8, PNG_COLOR_TYPE_RGB,
                 PNG_INTERLACE_NONE, PNG_COMPRESSION_TYPE_DEFAULT, PNG_FILTER_TYPE_DEFAULT);
    png_write_info(png, info);

    if (o->cap_fmt == WL_SHM_FORMAT_BGR888) {
        // Direct zero-copy row write!
        for (int y = 0; y < ph; y++) {
            const uint8_t *row = o->cap_data + (size_t)(py + y) * o->cap_stride + (size_t)px * 3;
            png_write_row(png, (png_const_bytep)row);
        }
    } else {
        uint8_t *rgb = malloc((size_t)pw * 3);
        if (!rgb) {
            png_destroy_write_struct(&png, &info);
            fclose(fp);
            return false;
        }
        for (int y = 0; y < ph; y++) {
            const uint8_t *src = o->cap_data + (size_t)(py + y) * o->cap_stride;
            unpack_row_to_rgb(src, o->cap_fmt, px, pw, rgb);
            png_write_row(png, rgb);
        }
        free(rgb);
    }

    png_write_end(png, NULL);
    png_destroy_write_struct(&png, &info);
    return fclose(fp) == 0;
}

int serve_clipboard(const char *path);

static bool copy_png_to_clipboard(const char *path) {
    signal(SIGCHLD, SIG_DFL);
    for (int fallback = 0; fallback <= 1; ++fallback) {
        pid_t pid = fork();
        if (pid < 0) return false;
        if (pid == 0) {
            if (!fallback) {
                execl("/proc/self/exe", "ferrite-shot", "--serve-clipboard", path, (char *)NULL);
            } else {
                // Older compositors may only support wl-copy's PNG path.
                int fd = open(path, O_RDONLY);
                if (fd < 0 || dup2(fd, STDIN_FILENO) < 0) _exit(1);
                if (fd != STDIN_FILENO) close(fd);
                execlp("wl-copy", "wl-copy", "--type", "image/png", (char *)NULL);
            }
            _exit(127);
        }
        int st;
        while (waitpid(pid, &st, 0) < 0)
            if (errno != EINTR) return false;
        if (WIFEXITED(st) && WEXITSTATUS(st) == 0) return true;
    }
    return false;
}

// ---------------- Pointer & Keyboard ----------------

static Output *output_for_surface(struct wl_surface *s) {
    if (!s) return NULL;
    for (int i = 0; i < n_outputs; i++) {
        if (outputs[i].bg_surface == s || outputs[i].ui_surface == s) {
            return &outputs[i];
        }
    }
    return NULL;
}

static void set_crosshair_cursor(struct wl_pointer *ptr, uint32_t serial) {
    if (cursor_shape_dev) {
        wp_cursor_shape_device_v1_set_shape(
            cursor_shape_dev, serial, WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_CROSSHAIR);
        return;
    }
    if (!cursor_theme) {
        cursor_theme = wl_cursor_theme_load(NULL, 24, shm);
    }
    if (!cursor_theme) return;
    struct wl_cursor *cur = wl_cursor_theme_get_cursor(cursor_theme, "crosshair");
    if (!cur) cur = wl_cursor_theme_get_cursor(cursor_theme, "left_ptr");
    if (!cur || cur->image_count == 0) return;
    struct wl_cursor_image *img = cur->images[0];
    struct wl_buffer *buf = wl_cursor_image_get_buffer(img);
    if (!buf) return;
    if (!cursor_surface) cursor_surface = wl_compositor_create_surface(compositor);
    wl_pointer_set_cursor(ptr, serial, cursor_surface, (int32_t)img->hotspot_x, (int32_t)img->hotspot_y);
    wl_surface_attach(cursor_surface, buf, 0, 0);
    wl_surface_damage_buffer(cursor_surface, 0, 0, (int32_t)img->width, (int32_t)img->height);
    wl_surface_commit(cursor_surface);
}

static void ptr_enter(void *data, struct wl_pointer *ptr, uint32_t serial,
                      struct wl_surface *surf, wl_fixed_t sx, wl_fixed_t sy) {
    (void)data;
    if (!running) return;
    Output *o = output_for_surface(surf);
    if (!o) return;
    Output *prev = active_out;
    active_out = o;
    ptr_inside = true;
    ptr_x = wl_fixed_to_double(sx);
    ptr_y = wl_fixed_to_double(sy);
    set_crosshair_cursor(ptr, serial);
    if (prev && prev != o) {
        prev->ui_dirty = true;
        render_ui(prev, false);
    }
    o->ui_dirty = true;
    render_ui(o, false);
}

static void ptr_leave(void *data, struct wl_pointer *ptr, uint32_t serial,
                      struct wl_surface *surf) {
    (void)data; (void)ptr; (void)serial;
    if (!running) return;
    Output *o = output_for_surface(surf);
    if (o && o == active_out && !dragging) {
        ptr_inside = false;
        o->ui_dirty = true;
        render_ui(o, false);
    }
}

static void ptr_motion(void *data, struct wl_pointer *ptr, uint32_t time_ms,
                       wl_fixed_t sx, wl_fixed_t sy) {
    (void)data; (void)ptr; (void)time_ms;
    if (!running || !active_out) return;
    ptr_x = wl_fixed_to_double(sx);
    ptr_y = wl_fixed_to_double(sy);
    if (ptr_x < 0.0) ptr_x = 0.0;
    if (ptr_y < 0.0) ptr_y = 0.0;
    if (ptr_x > (double)active_out->logical_w) ptr_x = (double)active_out->logical_w;
    if (ptr_y > (double)active_out->logical_h) ptr_y = (double)active_out->logical_h;
    if (dragging) {
        sel_x1 = ptr_x;
        sel_y1 = ptr_y;
    }
    active_out->ui_dirty = true;
    render_ui(active_out, false);
}

static void ptr_button(void *data, struct wl_pointer *ptr, uint32_t serial,
                       uint32_t time_ms, uint32_t button, uint32_t state) {
    (void)data; (void)ptr; (void)serial; (void)time_ms;
    if (!running || !active_out) return;
    if (button == BTN_RIGHT && state == WL_POINTER_BUTTON_STATE_PRESSED) {
        accepted = false;
        running = false;
        return;
    }
    if (button == BTN_LEFT) {
        if (state == WL_POINTER_BUTTON_STATE_PRESSED) {
            dragging = true;
            sel_x0 = sel_x1 = ptr_x;
            sel_y0 = sel_y1 = ptr_y;
            active_out->ui_dirty = true;
            render_ui(active_out, false);
        } else if (state == WL_POINTER_BUTTON_STATE_RELEASED && dragging) {
            dragging = false;
            double rx, ry, rw, rh;
            get_sel_rect(&rx, &ry, &rw, &rh);
            if (rw < 4.0 && rh < 4.0) {
                capture_full_output = true;
            }
            accepted = true;
            running = false;
        }
    }
}

static void ptr_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a, wl_fixed_t v) { (void)d;(void)p;(void)t;(void)a;(void)v; }
static void ptr_frame(void *d, struct wl_pointer *p) { (void)d;(void)p; }
static void ptr_axis_source(void *d, struct wl_pointer *p, uint32_t s) { (void)d;(void)p;(void)s; }
static void ptr_axis_stop(void *d, struct wl_pointer *p, uint32_t t, uint32_t a) { (void)d;(void)p;(void)t;(void)a; }
static void ptr_axis_discrete(void *d, struct wl_pointer *p, uint32_t a, int32_t d2) { (void)d;(void)p;(void)a;(void)d2; }

static const struct wl_pointer_listener ptr_listener = {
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

static void kbd_keymap(void *d, struct wl_keyboard *k, uint32_t f, int32_t fd, uint32_t s) {
    (void)d; (void)k; (void)f; (void)s;
    if (fd >= 0) close(fd);
}
static void kbd_enter(void *d, struct wl_keyboard *k, uint32_t ser, struct wl_surface *s, struct wl_array *keys) {
    (void)d; (void)k; (void)ser; (void)keys;
    Output *o = output_for_surface(s);
    if (o && !active_out) active_out = o;
}
static void kbd_leave(void *d, struct wl_keyboard *k, uint32_t ser, struct wl_surface *s) {
    (void)d; (void)k; (void)ser; (void)s;
}
static void kbd_key(void *d, struct wl_keyboard *k, uint32_t ser, uint32_t time_ms,
                    uint32_t key, uint32_t state) {
    (void)d; (void)k; (void)ser; (void)time_ms;
    if (state != WL_KEYBOARD_KEY_STATE_PRESSED) return;
    if (key == KEY_ESC) {
        accepted = false;
        running = false;
    } else if (key == KEY_ENTER || key == KEY_KPENTER || key == KEY_SPACE) {
        if (!active_out && n_outputs > 0) active_out = &outputs[0];
        capture_full_output = true;
        accepted = true;
        running = false;
    }
}
static void kbd_mods(void *d, struct wl_keyboard *k, uint32_t s, uint32_t dep, uint32_t lat, uint32_t lck, uint32_t grp) {
    (void)d; (void)k; (void)s; (void)dep; (void)lat; (void)lck; (void)grp;
}
static void kbd_repeat(void *d, struct wl_keyboard *k, int32_t r, int32_t del) {
    (void)d; (void)k; (void)r; (void)del;
}

static const struct wl_keyboard_listener kbd_listener = {
    .keymap = kbd_keymap,
    .enter = kbd_enter,
    .leave = kbd_leave,
    .key = kbd_key,
    .modifiers = kbd_mods,
    .repeat_info = kbd_repeat,
};

static void seat_caps(void *data, struct wl_seat *s, uint32_t caps) {
    (void)data;
    if ((caps & WL_SEAT_CAPABILITY_POINTER) && !pointer) {
        pointer = wl_seat_get_pointer(s);
        wl_pointer_add_listener(pointer, &ptr_listener, NULL);
        if (cursor_shape_mgr && !cursor_shape_dev) {
            cursor_shape_dev = wp_cursor_shape_manager_v1_get_pointer(cursor_shape_mgr, pointer);
        }
    }
    if ((caps & WL_SEAT_CAPABILITY_KEYBOARD) && !keyboard) {
        keyboard = wl_seat_get_keyboard(s);
        wl_keyboard_add_listener(keyboard, &kbd_listener, NULL);
    }
}
static void seat_name(void *d, struct wl_seat *s, const char *n) { (void)d; (void)s; (void)n; }
static const struct wl_seat_listener seat_listener = {
    .capabilities = seat_caps,
    .name = seat_name,
};

// ---------------- Output / SHM / Registry ----------------

static void shm_format_cb(void *d, struct wl_shm *s, uint32_t fmt) {
    (void)d; (void)s;
    if (n_shm_formats < MAX_SHM_FORMATS) {
        shm_formats[n_shm_formats++] = fmt;
    }
}
static const struct wl_shm_listener shm_listener = { .format = shm_format_cb };

static void out_geom(void *d, struct wl_output *o, int32_t x, int32_t y, int32_t pw, int32_t ph,
                     int32_t sp, const char *mk, const char *md, int32_t tr) {
    (void)d; (void)o; (void)x; (void)y; (void)pw; (void)ph; (void)sp; (void)mk; (void)md; (void)tr;
}
static void out_mode(void *d, struct wl_output *o, uint32_t flags, int32_t w, int32_t h, int32_t r) {
    (void)o; (void)r;
    Output *out = (Output *)d;
    if (flags & WL_OUTPUT_MODE_CURRENT) {
        out->mode_w = w;
        out->mode_h = h;
    }
}
static void out_done(void *d, struct wl_output *o) { (void)d; (void)o; }
static void out_scale(void *d, struct wl_output *o, int32_t s) {
    (void)o;
    Output *out = (Output *)d;
    out->scale_int = s > 0 ? s : 1;
}
static void out_name(void *d, struct wl_output *o, const char *n) { (void)d; (void)o; (void)n; }
static void out_desc(void *d, struct wl_output *o, const char *s) { (void)d; (void)o; (void)s; }
static const struct wl_output_listener output_listener = {
    .geometry = out_geom,
    .mode = out_mode,
    .done = out_done,
    .scale = out_scale,
    .name = out_name,
    .description = out_desc,
};

static void xdg_out_pos(void *d, struct zxdg_output_v1 *xo, int32_t x, int32_t y) {
    (void)xo;
    Output *o = (Output *)d;
    o->logical_x = x;
    o->logical_y = y;
}
static void xdg_out_size(void *d, struct zxdg_output_v1 *xo, int32_t w, int32_t h) {
    (void)xo;
    Output *o = (Output *)d;
    if (w > 0 && h > 0) {
        o->logical_w = w;
        o->logical_h = h;
        o->xdg_size_set = true;
    }
}
static void xdg_out_done(void *d, struct zxdg_output_v1 *xo) { (void)d; (void)xo; }
static void xdg_out_name(void *d, struct zxdg_output_v1 *xo, const char *n) { (void)d; (void)xo; (void)n; }
static void xdg_out_desc(void *d, struct zxdg_output_v1 *xo, const char *s) { (void)d; (void)xo; (void)s; }
static const struct zxdg_output_v1_listener xdg_out_listener = {
    .logical_position = xdg_out_pos,
    .logical_size = xdg_out_size,
    .done = xdg_out_done,
    .name = xdg_out_name,
    .description = xdg_out_desc,
};

static void reg_global(void *data, struct wl_registry *reg, uint32_t name,
                       const char *iface, uint32_t ver) {
    (void)data;
    if (strcmp(iface, wl_compositor_interface.name) == 0) {
        compositor = wl_registry_bind(reg, name, &wl_compositor_interface, ver < 4 ? ver : 4);
    } else if (strcmp(iface, wl_subcompositor_interface.name) == 0) {
        subcompositor = wl_registry_bind(reg, name, &wl_subcompositor_interface, 1);
    } else if (strcmp(iface, wl_shm_interface.name) == 0) {
        shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
        wl_shm_add_listener(shm, &shm_listener, NULL);
    } else if (strcmp(iface, wl_seat_interface.name) == 0) {
        seat = wl_registry_bind(reg, name, &wl_seat_interface, ver < 5 ? ver : 5);
        wl_seat_add_listener(seat, &seat_listener, NULL);
    } else if (strcmp(iface, zwlr_layer_shell_v1_interface.name) == 0) {
        layer_shell = wl_registry_bind(reg, name, &zwlr_layer_shell_v1_interface, 1);
    } else if (strcmp(iface, zwlr_screencopy_manager_v1_interface.name) == 0) {
        screencopy_mgr = wl_registry_bind(reg, name, &zwlr_screencopy_manager_v1_interface, ver < 3 ? ver : 3);
    } else if (strcmp(iface, wp_viewporter_interface.name) == 0) {
        viewporter = wl_registry_bind(reg, name, &wp_viewporter_interface, 1);
    } else if (strcmp(iface, zxdg_output_manager_v1_interface.name) == 0) {
        xdg_output_mgr = wl_registry_bind(reg, name, &zxdg_output_manager_v1_interface, ver < 3 ? ver : 3);
    } else if (strcmp(iface, wp_cursor_shape_manager_v1_interface.name) == 0) {
        cursor_shape_mgr = wl_registry_bind(reg, name, &wp_cursor_shape_manager_v1_interface, 1);
    } else if (strcmp(iface, wl_output_interface.name) == 0 && n_outputs < MAX_OUTPUTS) {
        Output *o = &outputs[n_outputs++];
        memset(o, 0, sizeof(*o));
        o->name = name;
        o->scale_int = 1;
        o->wl_output = wl_registry_bind(reg, name, &wl_output_interface, ver < 4 ? ver : 4);
        wl_output_add_listener(o->wl_output, &output_listener, o);
    }
}

static void reg_remove(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener reg_listener = {
    .global = reg_global,
    .global_remove = reg_remove,
};

static void destroy_overlay_surfaces(void) {
    for (int i = 0; i < n_outputs; i++) {
        Output *o = &outputs[i];
        if (o->frame_cb) { wl_callback_destroy(o->frame_cb); o->frame_cb = NULL; }
        if (o->ui_subsurface) { wl_subsurface_destroy(o->ui_subsurface); o->ui_subsurface = NULL; }
        if (o->ui_viewport) { wp_viewport_destroy(o->ui_viewport); o->ui_viewport = NULL; }
        if (o->ui_surface) { wl_surface_destroy(o->ui_surface); o->ui_surface = NULL; }
        if (o->bg_layer) { zwlr_layer_surface_v1_destroy(o->bg_layer); o->bg_layer = NULL; }
        if (o->bg_viewport) { wp_viewport_destroy(o->bg_viewport); o->bg_viewport = NULL; }
        if (o->bg_surface) { wl_surface_destroy(o->bg_surface); o->bg_surface = NULL; }
    }
    if (display) wl_display_roundtrip(display);
}

static void make_default_out_path(char *buf, size_t sz) {
    const char *dir = getenv("FERRITE_SHOT_DIR");
    char dir_buf[512];
    if (!dir || !*dir) {
        const char *home = getenv("HOME");
        if (!home || !*home) home = "/tmp";
        snprintf(dir_buf, sizeof(dir_buf), "%s/Pictures/Screenshots", home);
        // Ensure ~/Pictures and ~/Pictures/Screenshots exist
        char pic_buf[512];
        snprintf(pic_buf, sizeof(pic_buf), "%s/Pictures", home);
        mkdir(pic_buf, 0755);
        mkdir(dir_buf, 0755);
        dir = dir_buf;
    } else {
        mkdir(dir, 0755);
    }
    time_t now = time(NULL);
    struct tm lt;
    localtime_r(&now, &lt);
    char stamp[32];
    strftime(stamp, sizeof(stamp), "%Y-%m-%d_%H-%M-%S", &lt);
    snprintf(buf, sz, "%s/ferrite-%s.png", dir, stamp);
}

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "--serve-clipboard"))
        return serve_clipboard(argv[2]);

    bool full_flag = false;
    int overlay_cursor = 1;
    const char *explicit_out = NULL;

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--full") == 0 || strcmp(argv[i], "-f") == 0) {
            full_flag = true;
        } else if (strcmp(argv[i], "--no-cursor") == 0) {
            overlay_cursor = 0;
        } else if ((strcmp(argv[i], "-o") == 0 || strcmp(argv[i], "--output") == 0) && i + 1 < argc) {
            explicit_out = argv[++i];
        } else if (strcmp(argv[i], "-h") == 0 || strcmp(argv[i], "--help") == 0) {
            printf("Usage: ferrite-shot [--full] [--no-cursor] [-o FILE]\n");
            return 0;
        }
    }

    // Prevent stacked duplicate screenshot overlays from accidental double-hotkey
    const char *rt = getenv("XDG_RUNTIME_DIR");
    if (!rt || !*rt) rt = "/tmp";
    char lock_path[256];
    snprintf(lock_path, sizeof(lock_path), "%s/ferrite-shot.lock", rt);
    int lock_fd = open(lock_path, O_CREAT | O_RDWR | O_CLOEXEC, 0600);
    if (lock_fd >= 0 && flock(lock_fd, LOCK_EX | LOCK_NB) != 0) {
        close(lock_fd);
        return 0;
    }

    display = wl_display_connect(NULL);
    if (!display) {
        fprintf(stderr, "ferrite-shot: failed to connect to Wayland display\n");
        return 1;
    }

    struct wl_registry *reg = wl_display_get_registry(display);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(display);

    if (!compositor || !shm || !screencopy_mgr || n_outputs == 0) {
        fprintf(stderr, "ferrite-shot: missing required Wayland globals\n");
        wl_display_disconnect(display);
        return 1;
    }

    // Bind xdg_output for exact logical geometry
    if (xdg_output_mgr) {
        for (int i = 0; i < n_outputs; i++) {
            outputs[i].xdg_output = zxdg_output_manager_v1_get_xdg_output(
                xdg_output_mgr, outputs[i].wl_output);
            zxdg_output_v1_add_listener(outputs[i].xdg_output, &xdg_out_listener, &outputs[i]);
        }
    }
    if (cursor_shape_mgr && pointer && !cursor_shape_dev) {
        cursor_shape_dev = wp_cursor_shape_manager_v1_get_pointer(cursor_shape_mgr, pointer);
    }

    // Step 1: Capture every output IMMEDIATELY before mapping any overlay or touching focus!
    // Open menus, popovers, tooltips, and the live mouse cursor are frozen verbatim.
    for (int i = 0; i < n_outputs; i++) {
        outputs[i].sc_frame = zwlr_screencopy_manager_v1_capture_output(
            screencopy_mgr, overlay_cursor, outputs[i].wl_output);
        zwlr_screencopy_frame_v1_add_listener(outputs[i].sc_frame, &sc_listener, &outputs[i]);
    }
    wl_display_flush(display);

    while (true) {
        bool all_done = true;
        for (int i = 0; i < n_outputs; i++) {
            if (!outputs[i].cap_done && !outputs[i].cap_failed) {
                all_done = false;
                break;
            }
        }
        if (all_done) break;
        if (wl_display_dispatch(display) < 0) break;
    }

    int good_outputs = 0;
    for (int i = 0; i < n_outputs; i++) {
        Output *o = &outputs[i];
        if (o->sc_frame) {
            zwlr_screencopy_frame_v1_destroy(o->sc_frame);
            o->sc_frame = NULL;
        }
        if (o->cap_done && o->cap_buf) {
            if (!o->xdg_size_set || o->logical_w <= 0 || o->logical_h <= 0) {
                o->logical_w = (int)(o->cap_w / (uint32_t)(o->scale_int > 0 ? o->scale_int : 1));
                o->logical_h = (int)(o->cap_h / (uint32_t)(o->scale_int > 0 ? o->scale_int : 1));
            }
            if (prepare_display_buffer(o)) {
                good_outputs++;
            }
        }
    }

    if (good_outputs == 0) {
        fprintf(stderr, "ferrite-shot: screencopy failed on all outputs\n");
        wl_display_disconnect(display);
        return 1;
    }

    if (full_flag || !layer_shell || !subcompositor || !viewporter) {
        active_out = &outputs[0];
        for (int i = 0; i < n_outputs; i++) {
            if (outputs[i].cap_done) { active_out = &outputs[i]; break; }
        }
        capture_full_output = true;
        accepted = true;
    } else {
        font_badge = pango_font_description_from_string("Inter SemiBold 10");
        font_hint = pango_font_description_from_string("Inter Medium 9.5");

        // Step 2: Map atomic freeze-frame overlay + desynced selection subsurface
        struct wl_region *empty_region = wl_compositor_create_region(compositor);
        for (int i = 0; i < n_outputs; i++) {
            Output *o = &outputs[i];
            if (!o->cap_done || !o->bg_buf) continue;

            o->bg_surface = wl_compositor_create_surface(compositor);
            o->bg_viewport = wp_viewporter_get_viewport(viewporter, o->bg_surface);
            o->bg_layer = zwlr_layer_shell_v1_get_layer_surface(
                layer_shell, o->bg_surface, o->wl_output,
                ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY, "ferrite-shot");
            zwlr_layer_surface_v1_set_anchor(
                o->bg_layer,
                ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP |
                ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM |
                ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT |
                ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
            zwlr_layer_surface_v1_set_exclusive_zone(o->bg_layer, -1);
            zwlr_layer_surface_v1_set_keyboard_interactivity(
                o->bg_layer, ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_EXCLUSIVE);
            zwlr_layer_surface_v1_add_listener(o->bg_layer, &layer_listener, o);

            o->ui_surface = wl_compositor_create_surface(compositor);
            wl_surface_set_input_region(o->ui_surface, empty_region);
            o->ui_viewport = wp_viewporter_get_viewport(viewporter, o->ui_surface);
            o->ui_subsurface = wl_subcompositor_get_subsurface(
                subcompositor, o->ui_surface, o->bg_surface);
            wl_subsurface_set_position(o->ui_subsurface, 0, 0);
            wl_subsurface_place_above(o->ui_subsurface, o->bg_surface);
            wl_subsurface_set_sync(o->ui_subsurface);

            wl_surface_commit(o->bg_surface);
        }
        wl_region_destroy(empty_region);
        wl_display_flush(display);

        // Step 3: Interactive selection loop
        while (running && wl_display_dispatch(display) >= 0) {
        }

        // Immediately remove overlay before PNG encoding so exit feels instant with zero flash
        destroy_overlay_surfaces();
    }

    int rc = 0;
    if (accepted && active_out && active_out->cap_done) {
        Output *o = active_out;
        int px = 0, py = 0, pw = (int)o->cap_w, ph = (int)o->cap_h;
        if (!capture_full_output && o->logical_w > 0 && o->logical_h > 0) {
            double rx, ry, rw, rh;
            get_sel_rect(&rx, &ry, &rw, &rh);
            double sx = (double)o->cap_w / (double)o->logical_w;
            double sy = (double)o->cap_h / (double)o->logical_h;
            int x1 = clamp_int((int)llround(rx * sx), 0, (int)o->cap_w);
            int y1 = clamp_int((int)llround(ry * sy), 0, (int)o->cap_h);
            int x2 = clamp_int((int)llround((rx + rw) * sx), 0, (int)o->cap_w);
            int y2 = clamp_int((int)llround((ry + rh) * sy), 0, (int)o->cap_h);
            if (x2 > x1 && y2 > y1) {
                px = x1;
                py = y1;
                pw = x2 - x1;
                ph = y2 - y1;
            }
        }

        char out_path[640];
        if (explicit_out && *explicit_out) {
            snprintf(out_path, sizeof(out_path), "%s", explicit_out);
        } else {
            make_default_out_path(out_path, sizeof(out_path));
        }

        if (save_cropped_png(o, px, py, pw, ph, out_path)) {
            if (!copy_png_to_clipboard(out_path)) {
                fprintf(stderr, "ferrite-shot: clipboard transfer failed for %s\n", out_path);
                rc = 1;
            }
            FILE *lf = fopen("/tmp/ferrite-shot.last", "w");
            if (lf) {
                fprintf(lf, "%s\n", out_path);
                fclose(lf);
            }
            printf("ferrite-shot: saved %s (%dx%d)\n", out_path, pw, ph);
            fflush(stdout);
        } else {
            rc = 1;
        }
    }

    if (font_badge) pango_font_description_free(font_badge);
    if (font_hint) pango_font_description_free(font_hint);
    if (cursor_surface) wl_surface_destroy(cursor_surface);
    if (cursor_theme) wl_cursor_theme_destroy(cursor_theme);
    if (cursor_shape_dev) wp_cursor_shape_device_v1_destroy(cursor_shape_dev);
    if (display) wl_display_disconnect(display);
    if (lock_fd >= 0) close(lock_fd);
    return rc;
}
