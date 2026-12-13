/*
 * ferrite-portal — Native XDG Desktop Portal FileChooser backend for Ferrite OS.
 *
 * Implements `org.freedesktop.impl.portal.FileChooser` (OpenFile, SaveFile) on
 * `/org/freedesktop/portal/desktop` under `org.freedesktop.impl.portal.desktop.ferrite`
 * by delegating to `ferrite-settings --file-picker` so Chrome/Helium, Electron,
 * Firefox, GTK apps, and Ferrite apps all share the exact same Thunar-matched
 * Ferrite File Picker.
 */
#define _GNU_SOURCE
#include <ctype.h>
#include <errno.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <systemd/sd-bus.h>
#include <unistd.h>

static volatile sig_atomic_t g_quit = 0;

static void on_sig(int sig) {
    (void)sig;
    g_quit = 1;
}

static void percent_encode_uri(const char *path, char *out, size_t out_sz) {
    static const char hex[] = "0123456789ABCDEF";
    size_t j = 0;
    const char *pfx = "file://";
    for (size_t k = 0; pfx[k] && j + 1 < out_sz; k++) {
        out[j++] = pfx[k];
    }
    for (size_t i = 0; path[i] && j + 4 < out_sz; i++) {
        unsigned char c = (unsigned char)path[i];
        if (isalnum(c) || c == '/' || c == '-' || c == '_' || c == '.' || c == '~') {
            out[j++] = (char)c;
        } else {
            out[j++] = '%';
            out[j++] = hex[c >> 4];
            out[j++] = hex[c & 0x0f];
        }
    }
    out[j] = '\0';
}

struct fc_opts {
    bool is_save;
    bool is_dir;
    char title[256];
    char accept_label[128];
    char current_folder[1024];
    char current_name[256];
    char filter_label[128];
    char filter_exts[512];
};

static void append_ext(struct fc_opts *o, const char *glob) {
    /* Extract extension from patterns like "*.png" or "*.JPG" */
    const char *dot = strrchr(glob, '.');
    if (!dot || dot[1] == '\0' || strcmp(dot, ".*") == 0)
        return;
    char ext[32];
    size_t n = 0;
    for (const char *p = dot + 1; *p && n + 1 < sizeof(ext); p++) {
        if (*p == '*' || *p == '?' || *p == '[')
            return;
        ext[n++] = (char)tolower((unsigned char)*p);
    }
    ext[n] = '\0';
    if (n == 0)
        return;
    /* Deduplicate */
    if (strstr(o->filter_exts, ext) != NULL)
        return;
    size_t cur = strlen(o->filter_exts);
    if (cur + n + 2 < sizeof(o->filter_exts)) {
        if (cur > 0)
            o->filter_exts[cur++] = ',';
        memcpy(o->filter_exts + cur, ext, n + 1);
    }
}

static void parse_filters(sd_bus_message *m, struct fc_opts *o) {
    /* a(sa(us)) */
    if (sd_bus_message_enter_container(m, 'a', "(sa(us))") < 0)
        return;
    while (sd_bus_message_enter_container(m, 'r', "sa(us)") > 0) {
        const char *label = NULL;
        if (sd_bus_message_read(m, "s", &label) >= 0 && label && label[0] && !o->filter_label[0]) {
            snprintf(o->filter_label, sizeof(o->filter_label), "%s", label);
        }
        if (sd_bus_message_enter_container(m, 'a', "(us)") >= 0) {
            while (sd_bus_message_enter_container(m, 'r', "us") > 0) {
                uint32_t kind = 0;
                const char *pat = NULL;
                if (sd_bus_message_read(m, "us", &kind, &pat) >= 0 && kind == 0 && pat) {
                    append_ext(o, pat);
                }
                sd_bus_message_exit_container(m);
            }
            sd_bus_message_exit_container(m);
        }
        sd_bus_message_exit_container(m);
    }
    sd_bus_message_exit_container(m);
}

static void parse_options(sd_bus_message *m, struct fc_opts *o) {
    if (sd_bus_message_enter_container(m, 'a', "{sv}") < 0)
        return;
    while (sd_bus_message_enter_container(m, 'e', "sv") > 0) {
        const char *key = NULL;
        if (sd_bus_message_read(m, "s", &key) < 0 || !key) {
            sd_bus_message_skip(m, NULL);
            sd_bus_message_exit_container(m);
            continue;
        }
        if (strcmp(key, "accept_label") == 0) {
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                const char *v = NULL;
                if (sd_bus_message_read(m, "s", &v) >= 0 && v)
                    snprintf(o->accept_label, sizeof(o->accept_label), "%s", v);
                sd_bus_message_exit_container(m);
            } else {
                sd_bus_message_skip(m, "v");
            }
        } else if (strcmp(key, "directory") == 0) {
            if (sd_bus_message_enter_container(m, 'v', "b") >= 0) {
                int v = 0;
                if (sd_bus_message_read(m, "b", &v) >= 0)
                    o->is_dir = (v != 0);
                sd_bus_message_exit_container(m);
            } else {
                sd_bus_message_skip(m, "v");
            }
        } else if (strcmp(key, "current_name") == 0) {
            if (sd_bus_message_enter_container(m, 'v', "s") >= 0) {
                const char *v = NULL;
                if (sd_bus_message_read(m, "s", &v) >= 0 && v)
                    snprintf(o->current_name, sizeof(o->current_name), "%s", v);
                sd_bus_message_exit_container(m);
            } else {
                sd_bus_message_skip(m, "v");
            }
        } else if (strcmp(key, "current_folder") == 0) {
            if (sd_bus_message_enter_container(m, 'v', "ay") >= 0) {
                const void *ptr = NULL;
                size_t sz = 0;
                if (sd_bus_message_read_array(m, 'y', &ptr, &sz) >= 0 && ptr && sz > 0) {
                    size_t n = sz < sizeof(o->current_folder) - 1 ? sz : sizeof(o->current_folder) - 1;
                    memcpy(o->current_folder, ptr, n);
                    o->current_folder[n] = '\0';
                }
                sd_bus_message_exit_container(m);
            } else {
                sd_bus_message_skip(m, "v");
            }
        } else if (strcmp(key, "filters") == 0) {
            if (sd_bus_message_enter_container(m, 'v', "a(sa(us))") >= 0) {
                parse_filters(m, o);
                sd_bus_message_exit_container(m);
            } else {
                sd_bus_message_skip(m, "v");
            }
        } else {
            sd_bus_message_skip(m, "v");
        }
        sd_bus_message_exit_container(m);
    }
    sd_bus_message_exit_container(m);
}

static int run_picker_cmd(const struct fc_opts *o, char *out_path, size_t out_sz) {
    int pfd[2];
    if (pipe(pfd) < 0)
        return -1;

    pid_t pid = fork();
    if (pid < 0) {
        close(pfd[0]);
        close(pfd[1]);
        return -1;
    }
    if (pid == 0) {
        close(pfd[0]);
        dup2(pfd[1], STDOUT_FILENO);
        close(pfd[1]);

        const char *argv[24];
        int argc = 0;
        argv[argc++] = "/usr/local/bin/ferrite-settings";
        argv[argc++] = "--file-picker";
        argv[argc++] = "--mode";
        argv[argc++] = o->is_save ? "save" : (o->is_dir ? "folder" : "open");
        if (o->title[0]) {
            argv[argc++] = "--title";
            argv[argc++] = o->title;
        }
        if (o->accept_label[0]) {
            argv[argc++] = "--accept";
            argv[argc++] = o->accept_label;
        }
        if (o->current_folder[0]) {
            argv[argc++] = "--dir";
            argv[argc++] = o->current_folder;
        }
        if (o->current_name[0]) {
            argv[argc++] = "--name";
            argv[argc++] = o->current_name;
        }
        if (o->filter_exts[0]) {
            argv[argc++] = "--filter-exts";
            argv[argc++] = o->filter_exts;
            if (o->filter_label[0]) {
                argv[argc++] = "--filter-label";
                argv[argc++] = o->filter_label;
            }
        }
        argv[argc] = NULL;
        execv(argv[0], (char *const *)argv);
        _exit(127);
    }

    close(pfd[1]);
    size_t total = 0;
    while (total + 1 < out_sz) {
        ssize_t r = read(pfd[0], out_path + total, out_sz - 1 - total);
        if (r <= 0)
            break;
        total += (size_t)r;
    }
    out_path[total] = '\0';
    close(pfd[0]);

    int status = 0;
    while (waitpid(pid, &status, 0) < 0 && errno == EINTR) {}

    while (total > 0 && (out_path[total - 1] == '\n' || out_path[total - 1] == '\r'))
        out_path[--total] = '\0';

    if (WIFEXITED(status) && WEXITSTATUS(status) == 0 && total > 0)
        return 0;
    return 1;
}

static int handle_file_chooser(sd_bus_message *m, bool is_save, sd_bus_error *ret_err) {
    (void)ret_err;
    const char *handle = NULL, *app_id = NULL, *parent_win = NULL, *title = NULL;
    int r = sd_bus_message_read(m, "osss", &handle, &app_id, &parent_win, &title);
    if (r < 0)
        return r;

    struct fc_opts opts;
    memset(&opts, 0, sizeof(opts));
    opts.is_save = is_save;
    snprintf(opts.title, sizeof(opts.title), "%s",
             (title && title[0]) ? title : (is_save ? "Save File" : "Open File"));
    parse_options(m, &opts);

    char chosen[2048];
    int ok = run_picker_cmd(&opts, chosen, sizeof(chosen));

    sd_bus_message *reply = NULL;
    r = sd_bus_message_new_method_return(m, &reply);
    if (r < 0)
        return r;

    if (ok == 0) {
        char uri[4096];
        percent_encode_uri(chosen, uri, sizeof(uri));
        sd_bus_message_append(reply, "u", (uint32_t)0);
        sd_bus_message_open_container(reply, 'a', "{sv}");
        sd_bus_message_open_container(reply, 'e', "sv");
        sd_bus_message_append(reply, "s", "uris");
        sd_bus_message_open_container(reply, 'v', "as");
        sd_bus_message_open_container(reply, 'a', "s");
        sd_bus_message_append(reply, "s", uri);
        sd_bus_message_close_container(reply);
        sd_bus_message_close_container(reply);
        sd_bus_message_close_container(reply);
        sd_bus_message_close_container(reply);
    } else {
        sd_bus_message_append(reply, "u", (uint32_t)1);
        sd_bus_message_open_container(reply, 'a', "{sv}");
        sd_bus_message_close_container(reply);
    }

    r = sd_bus_send(NULL, reply, NULL);
    sd_bus_message_unref(reply);
    return r;
}

static int method_open_file(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)userdata;
    return handle_file_chooser(m, false, ret_err);
}

static int method_save_file(sd_bus_message *m, void *userdata, sd_bus_error *ret_err) {
    (void)userdata;
    return handle_file_chooser(m, true, ret_err);
}

static int prop_version(sd_bus *bus, const char *path, const char *iface,
                        const char *prop, sd_bus_message *reply, void *userdata,
                        sd_bus_error *ret_err) {
    (void)bus; (void)path; (void)iface; (void)prop; (void)userdata; (void)ret_err;
    return sd_bus_message_append(reply, "u", (uint32_t)3);
}

static const sd_bus_vtable filechooser_vtable[] = {
    SD_BUS_VTABLE_START(0),
    SD_BUS_METHOD("OpenFile", "osssa{sv}", "ua{sv}", method_open_file, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_METHOD("SaveFile", "osssa{sv}", "ua{sv}", method_save_file, SD_BUS_VTABLE_UNPRIVILEGED),
    SD_BUS_PROPERTY("version", "u", prop_version, 0, SD_BUS_VTABLE_PROPERTY_CONST),
    SD_BUS_VTABLE_END
};

int main(void) {
    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);
    signal(SIGPIPE, SIG_IGN);

    sd_bus *bus = NULL;
    int r = sd_bus_open_user(&bus);
    if (r < 0) {
        fprintf(stderr, "ferrite-portal: failed to connect to session bus: %s\n", strerror(-r));
        return 1;
    }

    r = sd_bus_add_object_vtable(bus, NULL, "/org/freedesktop/portal/desktop",
                                 "org.freedesktop.impl.portal.FileChooser",
                                 filechooser_vtable, NULL);
    if (r < 0) {
        fprintf(stderr, "ferrite-portal: add vtable failed: %s\n", strerror(-r));
        sd_bus_unref(bus);
        return 1;
    }

    r = sd_bus_request_name(bus, "org.freedesktop.impl.portal.desktop.ferrite", 0);
    if (r < 0) {
        fprintf(stderr, "ferrite-portal: request_name failed: %s\n", strerror(-r));
        sd_bus_unref(bus);
        return 1;
    }

    fprintf(stderr, "ferrite-portal: serving org.freedesktop.impl.portal.FileChooser\n");
    while (!g_quit) {
        r = sd_bus_process(bus, NULL);
        if (r < 0)
            break;
        if (r > 0)
            continue;
        r = sd_bus_wait(bus, 500000);
        if (r < 0 && -r != EINTR)
            break;
    }

    sd_bus_unref(bus);
    return 0;
}
