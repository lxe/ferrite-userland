// A separate Wayland client owns the selection after the overlay exits.
#include <glib.h>
#include <wayland-client.h>
#include <errno.h>
#include <signal.h>
#include <string.h>
#include <unistd.h>
#include "ext-data-control-v1-client-protocol.h"

static struct ext_data_control_manager_v1 *manager;
static struct wl_seat *seat;
static const char *types[] = {"image/png", "x-special/gnome-copied-files", "text/uri-list"};
static char *data[3];
static gsize png_len;

static void global(void *ctx, struct wl_registry *reg, uint32_t name,
                   const char *iface, uint32_t version) {
    (void)ctx; (void)version;
    if (!manager && !strcmp(iface, ext_data_control_manager_v1_interface.name))
        manager = wl_registry_bind(reg, name, &ext_data_control_manager_v1_interface, 1);
    if (!seat && !strcmp(iface, wl_seat_interface.name))
        seat = wl_registry_bind(reg, name, &wl_seat_interface, 1);
}

static void removed(void *ctx, struct wl_registry *reg, uint32_t name) {
    (void)ctx; (void)reg; (void)name;
}

static void send_data(void *ctx, struct ext_data_control_source_v1 *src,
                      const char *mime, int32_t fd) {
    (void)ctx; (void)src;
    for (size_t i = 0; i < G_N_ELEMENTS(types); ++i) {
        if (strcmp(mime, types[i])) continue;
        // A slow reader must not block other paste requests or cancellation.
        if (fork() == 0) {
            alarm(30);
            const char *p = data[i];
            size_t left = i == 0 ? png_len : strlen(p);
            while (left) {
                ssize_t n = write(fd, p, left);
                if (n < 0 && errno == EINTR) continue;
                if (n <= 0) _exit(1);
                left -= n;
                p += n;
            }
            _exit(0);
        }
        break;
    }
    close(fd);
}

static void cancelled(void *ctx, struct ext_data_control_source_v1 *src) {
    (void)ctx; (void)src;
    _exit(0);
}

int serve_clipboard(const char *path) {
    static const struct wl_registry_listener registry_listener = {global, removed};
    static const struct ext_data_control_source_v1_listener source_listener = {send_data, cancelled};
    struct wl_display *d = wl_display_connect(NULL);
    if (!d) return 1;
    struct wl_registry *registry = wl_display_get_registry(d);
    wl_registry_add_listener(registry, &registry_listener, NULL);
    if (wl_display_roundtrip(d) < 0 || !manager || !seat) return 1;

    char *absolute = g_canonicalize_filename(path, NULL);
    char *uri = g_filename_to_uri(absolute, NULL, NULL);
    if (!uri || !g_file_get_contents(absolute, &data[0], &png_len, NULL)) return 1;
    data[1] = g_strconcat("copy\n", uri, NULL);
    data[2] = g_strconcat(uri, "\r\n", NULL);
    g_free(absolute);
    g_free(uri);

    struct ext_data_control_device_v1 *device =
        ext_data_control_manager_v1_get_data_device(manager, seat);
    struct ext_data_control_source_v1 *source =
        ext_data_control_manager_v1_create_data_source(manager);
    ext_data_control_source_v1_add_listener(source, &source_listener, NULL);
    for (size_t i = 0; i < G_N_ELEMENTS(types); ++i)
        ext_data_control_source_v1_offer(source, types[i]);
    signal(SIGCHLD, SIG_IGN);
    ext_data_control_device_v1_set_selection(device, source);
    if (wl_display_roundtrip(d) < 0 || daemon(0, 0) < 0) return 1;
    while (wl_display_dispatch(d) != -1) {}
    return 0;
}
