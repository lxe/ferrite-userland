#ifndef FERRITE_BAR_SNI_TRAY_H
#define FERRITE_BAR_SNI_TRAY_H

#include <cairo/cairo.h>
#include <stdbool.h>
#include <stdint.h>

#define SNI_MAX_ITEMS 24
#define SNI_MAX_MENU_ITEMS 64

typedef struct {
    int32_t id;
    char label[128];
    bool enabled;
    bool visible;
    bool is_separator;
    bool has_submenu;
    int toggle_type;  // 0=none, 1=checkmark, 2=radio
    int toggle_state; // -1=indeterminate, 0=off, 1=on
} SniMenuItem;

typedef struct {
    char bus_name[128];
    char menu_path[192];
    char title[128];
    int32_t parent_id;
    int32_t parent_stack[8];
    int stack_depth;
    SniMenuItem items[SNI_MAX_MENU_ITEMS];
    int count;
    double anchor_x;
} SniMenu;

typedef struct {
    char bus_name[128];
    char unique_owner[128];
    char object_path[192];
    char service_id[320];
    char id[128];
    char title[128];
    char tooltip[192];
    char status[32];
    char icon_name[192];
    char attention_icon_name[192];
    char icon_theme_path[256];
    char menu_path[192];
    bool item_is_menu;
    bool properties_loaded;
    cairo_surface_t *pixmap_surface;
    cairo_surface_t *attention_pixmap_surface;
    cairo_surface_t *cached_icon;
    int cached_icon_px;
    double x, y, w, h;
} SniItem;

typedef void (*SniChangeCallback)(void);
typedef void (*SniMenuReadyCallback)(const SniMenu *menu);

bool sni_tray_init(SniChangeCallback on_change, SniMenuReadyCallback on_menu_ready);
void sni_tray_shutdown(void);
void sni_tray_maybe_reconnect(void);
int sni_tray_get_poll_fd(short *events_out, int *timeout_ms_out);
void sni_tray_dispatch(void);

int sni_tray_count(void);
SniItem *sni_tray_item(int idx);
bool sni_tray_item_visible(const SniItem *item);
cairo_surface_t *sni_tray_resolve_icon(SniItem *item, int target_px);
cairo_surface_t *sni_resolve_app_icon(const char *app_id, int target_px);

void sni_tray_activate(SniItem *item, int x, int y, double anchor_x);
void sni_tray_secondary_activate(SniItem *item, int x, int y);
void sni_tray_context_menu(SniItem *item, int x, int y, double anchor_x);
void sni_tray_scroll(SniItem *item, int delta);

void sni_tray_menu_click(const SniMenu *menu, int32_t item_id);
void sni_tray_menu_open_submenu(const SniMenu *menu, int32_t submenu_id);
void sni_tray_menu_go_back(const SniMenu *menu);

#endif
