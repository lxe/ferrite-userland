/*
 * Ferrite-Dark GTK3 Theme Geometry & Visual Regression Test
 *
 * Uses the exact system libgtk-3 / cairo libraries linked by Thunar to:
 *  1. Parse theme/gtk-3.0/gtk.css with zero CSS parser errors.
 *  2. Realize real GTK3 widgets offscreen (including a Thunar-like wide/tall
 *     GtkTreeView inside both non-overlay and overlay GtkScrolledWindows, plus
 *     horizontal/vertical GtkScale and GtkProgressBar).
 *  3. Assert scrollbar cross-axis symmetry, absence of stepper buttons, and
 *     rendered pixel thickness on the horizontal & vertical scrollbar tracks.
 *  4. Optionally dump a PNG snapshot (--out <file.png>) for visual inspection.
 */

#include <cairo.h>
#include <gtk/gtk.h>
#include <math.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int g_css_errors = 0;
static int g_failures = 0;

static void on_css_parsing_error(GtkCssProvider *provider,
                                 GtkCssSection *section,
                                 const GError *error,
                                 gpointer user_data) {
    (void)provider;
    (void)user_data;
    guint line = section ? gtk_css_section_get_start_line(section) + 1 : 0;
    fprintf(stderr, "FAIL [css]: line %u: %s\n", line,
            error ? error->message : "unknown parse error");
    g_css_errors++;
}

static void check_cond(bool cond, const char *name, const char *detail) {
    if (cond) {
        printf("PASS [%s]: %s\n", name, detail);
    } else {
        fprintf(stderr, "FAIL [%s]: %s\n", name, detail);
        g_failures++;
    }
}

static void pump_events(int iterations) {
    for (int i = 0; i < iterations; i++) {
        while (gtk_events_pending()) {
            gtk_main_iteration_do(FALSE);
        }
        g_usleep(2000);
    }
}

static GtkWidget *make_thunar_like_scrolled(bool overlay,
                                            GtkWidget **out_hscroll,
                                            GtkWidget **out_vscroll) {
    GtkWidget *sw = gtk_scrolled_window_new(NULL, NULL);
    gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(sw),
                                   GTK_POLICY_ALWAYS,
                                   GTK_POLICY_ALWAYS);
    gtk_scrolled_window_set_overlay_scrolling(GTK_SCROLLED_WINDOW(sw),
                                              overlay ? TRUE : FALSE);
    gtk_widget_set_size_request(sw, 420, 170);

    GtkListStore *store = gtk_list_store_new(4, G_TYPE_STRING, G_TYPE_STRING,
                                             G_TYPE_STRING, G_TYPE_STRING);
    for (int i = 0; i < 24; i++) {
        GtkTreeIter iter;
        char name[128];
        snprintf(name, sizeof(name),
                 "very-long-directory-or-filename-entry-number-%02d-for-horizontal-scroll.rs",
                 i);
        gtk_list_store_append(store, &iter);
        gtk_list_store_set(store, &iter,
                           0, name,
                           1, "128.4 KiB",
                           2, "Rust source code",
                           3, "2026-12-13 14:40:00",
                           -1);
    }

    GtkWidget *tv = gtk_tree_view_new_with_model(GTK_TREE_MODEL(store));
    g_object_unref(store);

    const char *titles[4] = {"Name", "Size", "Type", "Date Modified"};
    const int widths[4] = {420, 110, 150, 170};
    for (int c = 0; c < 4; c++) {
        GtkCellRenderer *r = gtk_cell_renderer_text_new();
        GtkTreeViewColumn *col =
            gtk_tree_view_column_new_with_attributes(titles[c], r, "text", c, NULL);
        gtk_tree_view_column_set_sizing(col, GTK_TREE_VIEW_COLUMN_FIXED);
        gtk_tree_view_column_set_fixed_width(col, widths[c]);
        gtk_tree_view_append_column(GTK_TREE_VIEW(tv), col);
    }

    gtk_container_add(GTK_CONTAINER(sw), tv);
    if (out_hscroll) *out_hscroll = gtk_scrolled_window_get_hscrollbar(GTK_SCROLLED_WINDOW(sw));
    if (out_vscroll) *out_vscroll = gtk_scrolled_window_get_vscrollbar(GTK_SCROLLED_WINDOW(sw));
    return sw;
}

static int measure_rendered_band_height(cairo_surface_t *surf,
                                        int rx, int ry, int rw, int rh) {
    cairo_surface_flush(surf);
    int sw = cairo_image_surface_get_width(surf);
    int sh = cairo_image_surface_get_height(surf);
    int stride = cairo_image_surface_get_stride(surf);
    const unsigned char *data = cairo_image_surface_get_data(surf);
    if (!data || rw <= 4 || rh <= 0) return 0;

    if (rx < 0) rx = 0;
    if (ry < 0) ry = 0;
    if (rx + rw > sw) rw = sw - rx;
    if (ry + rh > sh) rh = sh - ry;
    if (rw <= 4 || rh <= 0) return 0;

    /* Background reference: top-right corner of the scrollbar area (unfilled trough). */
    int ref_x = rx + rw - 2;
    int ref_y = ry;
    const unsigned char *ref = data + ref_y * stride + ref_x * 4;

    int active_rows = 0;
    for (int y = ry; y < ry + rh; y++) {
        int diff_px = 0;
        const unsigned char *row = data + y * stride;
        for (int x = rx; x < rx + rw; x++) {
            const unsigned char *p = row + x * 4;
            int d = abs((int)p[0] - (int)ref[0]) +
                    abs((int)p[1] - (int)ref[1]) +
                    abs((int)p[2] - (int)ref[2]);
            if (d > 10) diff_px++;
        }
        if (diff_px >= 12) active_rows++;
    }
    return active_rows;
}

static int measure_rendered_band_width(cairo_surface_t *surf,
                                       int rx, int ry, int rw, int rh) {
    cairo_surface_flush(surf);
    int sw = cairo_image_surface_get_width(surf);
    int sh = cairo_image_surface_get_height(surf);
    int stride = cairo_image_surface_get_stride(surf);
    const unsigned char *data = cairo_image_surface_get_data(surf);
    if (!data || rw <= 0 || rh <= 4) return 0;

    if (rx < 0) rx = 0;
    if (ry < 0) ry = 0;
    if (rx + rw > sw) rw = sw - rx;
    if (ry + rh > sh) rh = sh - ry;
    if (rw <= 0 || rh <= 4) return 0;

    /* Background reference: bottom-left corner of the vertical scrollbar area. */
    int ref_x = rx;
    int ref_y = ry + rh - 2;
    const unsigned char *ref = data + ref_y * stride + ref_x * 4;

    int active_cols = 0;
    for (int x = rx; x < rx + rw; x++) {
        int diff_px = 0;
        for (int y = ry; y < ry + rh; y++) {
            const unsigned char *p = data + y * stride + x * 4;
            int d = abs((int)p[0] - (int)ref[0]) +
                    abs((int)p[1] - (int)ref[1]) +
                    abs((int)p[2] - (int)ref[2]);
            if (d > 10) diff_px++;
        }
        if (diff_px >= 12) active_cols++;
    }
    return active_cols;
}

int main(int argc, char **argv) {
    const char *css_path = "theme/gtk-3.0/gtk.css";
    const char *out_png = NULL;

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--css") == 0 && i + 1 < argc) {
            css_path = argv[++i];
        } else if (strcmp(argv[i], "--out") == 0 && i + 1 < argc) {
            out_png = argv[++i];
        }
    }

    gtk_init(&argc, &argv);

    GtkCssProvider *provider = gtk_css_provider_new();
    g_signal_connect(provider, "parsing-error", G_CALLBACK(on_css_parsing_error), NULL);
    GError *err = NULL;
    if (!gtk_css_provider_load_from_path(provider, css_path, &err)) {
        fprintf(stderr, "FAIL [load]: cannot load %s: %s\n", css_path,
                err ? err->message : "unknown error");
        if (err) g_error_free(err);
        return 1;
    }
    gtk_style_context_add_provider_for_screen(
        gdk_screen_get_default(),
        GTK_STYLE_PROVIDER(provider),
        GTK_STYLE_PROVIDER_PRIORITY_USER);

    char msg[256];
    snprintf(msg, sizeof(msg), "%s parsed with %d error(s)", css_path, g_css_errors);
    check_cond(g_css_errors == 0, "css-parse", msg);

    GtkWidget *win = gtk_offscreen_window_new();
    gtk_widget_set_size_request(win, 640, 520);
    gtk_style_context_add_class(gtk_widget_get_style_context(win), "thunar");

    GtkWidget *root = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
    gtk_container_set_border_width(GTK_CONTAINER(root), 14);
    gtk_container_add(GTK_CONTAINER(win), root);

    GtkWidget *lbl1 = gtk_label_new("Thunar-like ScrolledWindow (non-overlay, H+V scrollbars)");
    gtk_widget_set_halign(lbl1, GTK_ALIGN_START);
    gtk_box_pack_start(GTK_BOX(root), lbl1, FALSE, FALSE, 0);

    GtkWidget *hscroll = NULL, *vscroll = NULL;
    GtkWidget *sw1 = make_thunar_like_scrolled(false, &hscroll, &vscroll);
    gtk_box_pack_start(GTK_BOX(root), sw1, FALSE, FALSE, 0);

    GtkWidget *lbl2 = gtk_label_new("Overlay ScrolledWindow (H+V scrollbars)");
    gtk_widget_set_halign(lbl2, GTK_ALIGN_START);
    gtk_box_pack_start(GTK_BOX(root), lbl2, FALSE, FALSE, 0);

    GtkWidget *ohscroll = NULL, *ovscroll = NULL;
    GtkWidget *sw2 = make_thunar_like_scrolled(true, &ohscroll, &ovscroll);
    gtk_box_pack_start(GTK_BOX(root), sw2, FALSE, FALSE, 0);

    /* Orientation symmetry gallery: Scale + ProgressBar */
    GtkWidget *sym_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 20);
    gtk_box_pack_start(GTK_BOX(root), sym_row, FALSE, FALSE, 0);

    GtkWidget *hcol = gtk_box_new(GTK_ORIENTATION_VERTICAL, 10);
    gtk_widget_set_size_request(hcol, 260, -1);
    gtk_box_pack_start(GTK_BOX(sym_row), hcol, FALSE, FALSE, 0);

    GtkWidget *hscale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0, 100, 1);
    gtk_scale_set_draw_value(GTK_SCALE(hscale), FALSE);
    gtk_range_set_value(GTK_RANGE(hscale), 65);
    gtk_box_pack_start(GTK_BOX(hcol), hscale, FALSE, FALSE, 0);

    GtkWidget *hbar = gtk_progress_bar_new();
    gtk_progress_bar_set_fraction(GTK_PROGRESS_BAR(hbar), 0.72);
    gtk_box_pack_start(GTK_BOX(hcol), hbar, FALSE, FALSE, 0);

    GtkWidget *vscale = gtk_scale_new_with_range(GTK_ORIENTATION_VERTICAL, 0, 100, 1);
    gtk_scale_set_draw_value(GTK_SCALE(vscale), FALSE);
    gtk_range_set_value(GTK_RANGE(vscale), 65);
    gtk_widget_set_size_request(vscale, -1, 80);
    gtk_box_pack_start(GTK_BOX(sym_row), vscale, FALSE, FALSE, 0);

    GtkWidget *vbar = gtk_progress_bar_new();
    gtk_orientable_set_orientation(GTK_ORIENTABLE(vbar), GTK_ORIENTATION_VERTICAL);
    gtk_progress_bar_set_fraction(GTK_PROGRESS_BAR(vbar), 0.72);
    gtk_widget_set_size_request(vbar, -1, 80);
    gtk_box_pack_start(GTK_BOX(sym_row), vbar, FALSE, FALSE, 0);

    GtkWidget *btn = gtk_button_new_with_label("Sample Button");
    gtk_widget_set_valign(btn, GTK_ALIGN_CENTER);
    gtk_box_pack_start(GTK_BOX(sym_row), btn, FALSE, FALSE, 0);

    GtkWidget *sw_ctrl = gtk_switch_new();
    gtk_switch_set_active(GTK_SWITCH(sw_ctrl), TRUE);
    gtk_widget_set_valign(sw_ctrl, GTK_ALIGN_CENTER);
    gtk_box_pack_start(GTK_BOX(sym_row), sw_ctrl, FALSE, FALSE, 0);

    gtk_widget_show_all(win);
    pump_events(25);

    /* Render offscreen window to Cairo ARGB32 surface. */
    GtkAllocation win_alloc;
    gtk_widget_get_allocation(win, &win_alloc);
    int img_w = win_alloc.width > 0 ? win_alloc.width : 640;
    int img_h = win_alloc.height > 0 ? win_alloc.height : 520;
    cairo_surface_t *surf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, img_w, img_h);
    cairo_t *cr = cairo_create(surf);
    gtk_widget_draw(win, cr);
    cairo_destroy(cr);

    if (out_png) {
        cairo_status_t st = cairo_surface_write_to_png(surf, out_png);
        if (st == CAIRO_STATUS_SUCCESS) {
            printf("INFO: wrote snapshot to %s (%dx%d)\n", out_png, img_w, img_h);
        } else {
            fprintf(stderr, "WARN: failed to write %s: %s\n",
                    out_png, cairo_status_to_string(st));
        }
    }

    /* 1. Non-overlay scrollbar geometry */
    GtkAllocation ha, va;
    gtk_widget_get_allocation(hscroll, &ha);
    gtk_widget_get_allocation(vscroll, &va);

    snprintf(msg, sizeof(msg), "vscroll=%dx%d (expect width 5..12px)", va.width, va.height);
    check_cond(va.width >= 5 && va.width <= 12 && va.height >= 80, "vscroll-geom", msg);

    snprintf(msg, sizeof(msg), "hscroll=%dx%d (expect height 5..12px)", ha.width, ha.height);
    check_cond(ha.height >= 5 && ha.height <= 12 && ha.width >= 200, "hscroll-geom", msg);

    snprintf(msg, sizeof(msg), "hscroll.height=%d vs vscroll.width=%d (expect diff <= 1px)",
             ha.height, va.width);
    check_cond(abs(ha.height - va.width) <= 1, "scrollbar-symmetry", msg);

    /* 2. Rendered pixel thickness of both scrollbars */
    int hx = 0, hy = 0, vx = 0, vy = 0;
    gtk_widget_translate_coordinates(hscroll, win, 0, 0, &hx, &hy);
    gtk_widget_translate_coordinates(vscroll, win, 0, 0, &vx, &vy);

    int h_px = measure_rendered_band_height(surf, hx, hy, ha.width, ha.height);
    int v_px = measure_rendered_band_width(surf, vx, vy, va.width, va.height);

    snprintf(msg, sizeof(msg), "rendered hscroll pill height=%dpx (expect 3..7px)", h_px);
    check_cond(h_px >= 3 && h_px <= 7, "hscroll-pixels", msg);

    snprintf(msg, sizeof(msg), "rendered vscroll pill width=%dpx (expect 3..7px)", v_px);
    check_cond(v_px >= 3 && v_px <= 7, "vscroll-pixels", msg);

    /* 3. Overlay scrollbar preferred thickness */
    GtkRequisition oh_min, oh_nat, ov_min, ov_nat;
    gtk_widget_get_preferred_size(ohscroll, &oh_min, &oh_nat);
    gtk_widget_get_preferred_size(ovscroll, &ov_min, &ov_nat);
    snprintf(msg, sizeof(msg), "overlay hscroll nat_h=%dpx, vscroll nat_w=%dpx (expect both <= 12px)",
             oh_nat.height, ov_nat.width);
    check_cond(oh_nat.height >= 5 && oh_nat.height <= 12 &&
               ov_nat.width >= 5 && ov_nat.width <= 12 &&
               abs(oh_nat.height - ov_nat.width) <= 1,
               "overlay-scrollbar-symmetry", msg);

    /* 4. No stepper buttons */
    gboolean back_step = TRUE, fwd_step = TRUE;
    gtk_widget_style_get(hscroll,
                         "has-backward-stepper", &back_step,
                         "has-forward-stepper", &fwd_step,
                         NULL);
    snprintf(msg, sizeof(msg), "has-backward-stepper=%d has-forward-stepper=%d",
             back_step, fwd_step);
    check_cond(!back_step && !fwd_step, "no-steppers", msg);

    /* 5. ProgressBar orientation symmetry */
    GtkAllocation hba, vba;
    gtk_widget_get_allocation(hbar, &hba);
    gtk_widget_get_allocation(vbar, &vba);
    snprintf(msg, sizeof(msg), "hbar.height=%dpx vs vbar.width=%dpx (expect both 4..10px, diff <= 2px)",
             hba.height, vba.width);
    check_cond(hba.height >= 4 && hba.height <= 10 &&
               vba.width >= 4 && vba.width <= 10 &&
               abs(hba.height - vba.width) <= 2,
               "progressbar-symmetry", msg);

    /* 6. Scale orientation symmetry */
    GtkAllocation hsa, vsa;
    gtk_widget_get_allocation(hscale, &hsa);
    gtk_widget_get_allocation(vscale, &vsa);
    snprintf(msg, sizeof(msg), "hscale.height=%dpx vs vscale.width=%dpx (expect diff <= 4px)",
             hsa.height, vsa.width);
    check_cond(abs(hsa.height - vsa.width) <= 4, "scale-symmetry", msg);

    cairo_surface_destroy(surf);
    gtk_widget_destroy(win);
    g_object_unref(provider);

    if (g_failures > 0) {
        fprintf(stderr, "SUMMARY: %d check(s) FAILED\n", g_failures);
        return 1;
    }
    printf("SUMMARY: all checks PASSED\n");
    return 0;
}
