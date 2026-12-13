//! Minimal Ferrite-Obsidian OKLCH App Launcher (`Super+Space`) & Wallpaper Picker.
//!
//! Invoked via:
//!   - `ferrite-settings --launcher`          (single-instance toggle centered overlay)
//!   - `ferrite-settings --wallpaper-picker`  (change desktop wallpaper live + persist)

use crate::gtk::*;
use std::collections::HashMap;
use std::env;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs;
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::time::{Duration, Instant};

const THEME_CSS: &str = include_str!("../../../theme/gtk-3.0/gtk.css");

const LAUNCHER_CSS: &str = r#"
window.ferrite-launcher,
window.ferrite-launcher.background {
  background-color: transparent;
  background-image: none;
}

.fl-shell {
  background-color: transparent;
}

.fl-search-bar {
  padding: 13px 16px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.065);
}

.fl-search-bar entry {
  border: none;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #eef0f6;
  font-size: 15px;
  font-weight: 400;
  padding: 0 8px;
  min-height: 28px;
}

.fl-search-bar entry:focus {
  border: none;
  background-color: transparent;
  box-shadow: none;
}

.fl-keycap {
  padding: 2px 7px 3px 7px;
  border-radius: 6px;
  background-color: #101218;
  border: 1px solid rgba(255, 255, 255, 0.09);
  color: #636773;
  font-size: 11px;
  font-weight: 600;
}

.fl-scroll {
  background-color: transparent;
  padding: 6px 8px 10px 8px;
}

list.fl-list {
  background-color: transparent;
}

list.fl-list > row.fl-sec-row,
list.fl-list > row.fl-sec-row:hover {
  padding: 0;
  margin: 0;
  border: none;
  background-color: transparent;
  background-image: none;
}

.fl-sec-lbl {
  color: #636773;
  font-size: 10.5px;
  font-weight: 600;
  padding: 9px 10px 4px 10px;
}

list.fl-list > row.fl-app-row {
  padding: 7px 10px;
  margin: 1px 0;
  border-radius: 9px;
  border: 1px solid transparent;
  background-color: transparent;
  background-image: none;
  transition: background-color 90ms ease;
}

list.fl-list > row.fl-app-row:hover {
  background-color: rgba(255, 255, 255, 0.055);
}

list.fl-list > row.fl-app-row:selected,
list.fl-list > row.fl-app-row:selected:hover {
  background-color: rgba(139, 136, 249, 0.14);
  border-color: rgba(139, 136, 249, 0.28);
}

.fl-app-name {
  color: #eef0f6;
  font-size: 13.5px;
  font-weight: 500;
}

.fl-app-desc {
  color: #8d919e;
  font-size: 11.5px;
}

.fl-empty {
  color: #636773;
  font-size: 13px;
  padding: 28px 0;
}
"#;

const SHADOW_PAD: f64 = 20.0;
const CARD_R: f64 = 16.0;

#[derive(Clone, Debug)]
struct DesktopApp {
    id: String,
    name: String,
    comment: String,
    icon: String,
    exec: String,
    terminal: bool,
    section: &'static str,
    priority: u8,
}

fn launcher_socket_path() -> String {
    if let Ok(rt) = env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return format!("{rt}/ferrite-launcher.sock");
        }
    }
    "/tmp/ferrite-launcher.sock".into()
}

fn classify_app(id: &str, name: &str, categories: &str) -> (&'static str, u8) {
    let lid = id.to_ascii_lowercase();
    let lname = name.to_ascii_lowercase();
    if lid.contains("foot") || lname == "terminal" {
        return ("CORE", 1);
    }
    if lid.contains("helium") || lname.contains("helium") || categories.contains("WebBrowser") {
        return ("CORE", 2);
    }
    if lid.contains("thunar") || lname == "files" {
        return ("CORE", 3);
    }
    if lid.contains("antigravity") {
        return ("CORE", 4);
    }
    if lid.contains("nvim") || lname.contains("neovim") {
        return ("CORE", 5);
    }
    if lid.contains("ferrite-settings") || lname == "settings" {
        return ("SYSTEM", 10);
    }
    if lid.contains("btop") || lid.contains("htop") || lname.contains("monitor") {
        return ("SYSTEM", 11);
    }
    if lid.contains("shot") || lname.contains("screenshot") {
        return ("SYSTEM", 12);
    }
    if categories.contains("System") || categories.contains("Settings") {
        return ("SYSTEM", 20);
    }
    ("APPS", 30)
}

fn parse_desktop_file(path: &Path) -> Option<DesktopApp> {
    let text = fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut app_type = String::new();
    let mut name = String::new();
    let mut comment = String::new();
    let mut icon = String::new();
    let mut exec = String::new();
    let mut categories = String::new();
    let mut no_display = false;
    let mut hidden = false;
    let mut terminal = false;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        let v = v.trim();
        match k {
            "Type" => app_type = v.to_string(),
            "Name" if name.is_empty() => name = v.to_string(),
            "Comment" if comment.is_empty() => comment = v.to_string(),
            "GenericName" if comment.is_empty() => comment = v.to_string(),
            "Icon" if icon.is_empty() => icon = v.to_string(),
            "Exec" if exec.is_empty() => exec = v.to_string(),
            "Categories" => categories = v.to_string(),
            "NoDisplay" => no_display = v.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = v.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = v.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if app_type != "Application" || no_display || hidden || name.is_empty() || exec.is_empty() {
        return None;
    }

    let id = path.file_stem()?.to_string_lossy().to_string();
    let (section, priority) = classify_app(&id, &name, &categories);
    Some(DesktopApp {
        id,
        name,
        comment,
        icon: if icon.is_empty() { "ferrite-os".into() } else { icon },
        exec,
        terminal,
        section,
        priority,
    })
}

fn discover_apps() -> Vec<DesktopApp> {
    let home = env::var("HOME").unwrap_or_else(|_| "/root".into());
    let dirs = [
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
        PathBuf::from(format!("{home}/.local/share/applications")),
    ];

    // Later directories override earlier ones (user-local wins!)
    let mut by_id: HashMap<String, Option<DesktopApp>> = HashMap::new();
    for dir in &dirs {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|s| s.to_str()) != Some("desktop") {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else { continue };
            by_id.insert(stem.to_string(), parse_desktop_file(&p));
        }
    }

    let mut apps: Vec<DesktopApp> = by_id.into_values().flatten().collect();
    apps.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    apps
}

fn launch_desktop_app(app: &DesktopApp) {
    // Strip freedesktop %field codes cleanly
    let mut cleaned = Vec::new();
    for tok in app.exec.split_whitespace() {
        if tok.starts_with('%') && tok.len() == 2 {
            continue;
        }
        cleaned.push(tok.trim_matches('"'));
    }
    if cleaned.is_empty() {
        return;
    }
    let cmd_str = cleaned.join(" ");
    let home = env::var("HOME").unwrap_or_else(|_| "/".into());
    if app.terminal {
        let _ = Command::new("foot")
            .args(["sh", "-lc", &cmd_str])
            .current_dir(&home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    } else {
        let _ = Command::new("sh")
            .args(["-c", &cmd_str])
            .current_dir(&home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

struct LauncherState {
    list_box: *mut c_void,
    ipc_listener: Option<UnixListener>,
    opened_at: Instant,
    all_apps: Vec<DesktopApp>,
    visible_rows: Vec<(*mut c_void, usize)>, // (GtkListBoxRow*, index into all_apps)
    selected_pos: usize,
}

extern "C" fn on_launcher_draw(w: *mut c_void, cr: *mut c_void, _data: *mut c_void) -> c_int {
    unsafe {
        let aw = gtk_widget_get_allocated_width(w) as f64;
        let ah = gtk_widget_get_allocated_height(w) as f64;
        if aw < 40.0 || ah < 40.0 {
            return 0;
        }
        cairo_save(cr);
        cairo_set_operator(cr, 1); // SOURCE
        cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, 0.0);
        cairo_paint(cr);
        cairo_set_operator(cr, 2); // OVER

        let x = SHADOW_PAD;
        let y = SHADOW_PAD;
        let cw = (aw - 2.0 * SHADOW_PAD).max(20.0);
        let ch = (ah - 2.0 * SHADOW_PAD).max(20.0);

        for i in (1..=8).rev() {
            let spread = (i as f64) * 2.4;
            let dy = (i as f64) * 1.1;
            let alpha = 0.055 * (9.0 - i as f64) / 8.0;
            squircle_path(
                cr,
                x - spread * 0.5,
                y + dy - spread * 0.35,
                cw + spread,
                ch + spread,
                CARD_R + spread * 0.35,
            );
            cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, alpha);
            cairo_fill(cr);
        }

        squircle_path(cr, x + 0.5, y + 0.5, cw - 1.0, ch - 1.0, CARD_R);
        let fill_pat = cairo_pattern_create_linear(0.0, y, 0.0, y + ch);
        cairo_pattern_add_color_stop_rgba(fill_pat, 0.0, 0.118, 0.129, 0.165, 0.975);
        cairo_pattern_add_color_stop_rgba(fill_pat, 1.0, 0.082, 0.090, 0.118, 0.985);
        cairo_set_source(cr, fill_pat);
        cairo_fill_preserve(cr);
        cairo_pattern_destroy(fill_pat);

        let rim_pat = cairo_pattern_create_linear(0.0, y, 0.0, y + ch);
        cairo_pattern_add_color_stop_rgba(rim_pat, 0.0, 1.0, 1.0, 1.0, 0.17);
        cairo_pattern_add_color_stop_rgba(rim_pat, 0.4, 1.0, 1.0, 1.0, 0.10);
        cairo_pattern_add_color_stop_rgba(rim_pat, 1.0, 1.0, 1.0, 1.0, 0.075);
        cairo_set_line_width(cr, 1.0);
        cairo_set_source(cr, rim_pat);
        cairo_stroke(cr);
        cairo_pattern_destroy(rim_pat);

        cairo_restore(cr);
    }
    0
}

fn rebuild_launcher_rows(st: &mut LauncherState, query: &str) {
    let q = query.trim().to_ascii_lowercase();
    clear_box(st.list_box);
    st.visible_rows.clear();
    st.selected_pos = 0;

    let mut matched: Vec<(u8, usize)> = Vec::new();
    for (idx, app) in st.all_apps.iter().enumerate() {
        if q.is_empty() {
            matched.push((app.priority, idx));
        } else {
            let nl = app.name.to_ascii_lowercase();
            let cl = app.comment.to_ascii_lowercase();
            let il = app.id.to_ascii_lowercase();
            if nl.starts_with(&q) {
                matched.push((0, idx));
            } else if nl.contains(&q) || il.contains(&q) {
                matched.push((1, idx));
            } else if cl.contains(&q) {
                matched.push((2, idx));
            }
        }
    }
    matched.sort_by_key(|&(rank, idx)| (rank, idx));

    unsafe {
        if matched.is_empty() {
            let row = gtk_list_box_row_new();
            add_class(row, "fl-sec-row");
            gtk_list_box_row_set_selectable(row, 0);
            let lbl = make_label("No matching applications", "fl-empty");
            gtk_widget_set_halign(lbl, GTK_ALIGN_CENTER);
            gtk_container_add(row, lbl);
            gtk_container_add(st.list_box, row);
            gtk_widget_show_all(st.list_box);
            return;
        }

        let mut last_sec: &str = "";
        for &(_, idx) in &matched {
            let app = &st.all_apps[idx];
            if q.is_empty() && app.section != last_sec {
                last_sec = app.section;
                let srow = gtk_list_box_row_new();
                add_class(srow, "fl-sec-row");
                gtk_list_box_row_set_selectable(srow, 0);
                gtk_list_box_row_set_activatable(srow, 0);
                let slbl = make_label(app.section, "fl-sec-lbl");
                gtk_container_add(srow, slbl);
                gtk_container_add(st.list_box, srow);
            }

            let row = gtk_list_box_row_new();
            add_class(row, "fl-app-row");
            let hbox = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
            let ico = make_icon(&app.icon, 26);
            gtk_widget_set_valign(ico, GTK_ALIGN_CENTER);
            gtk_box_pack_start(hbox, ico, 0, 0, 0);

            let col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 1);
            gtk_widget_set_valign(col, GTK_ALIGN_CENTER);
            let nm = make_label(&app.name, "fl-app-name");
            gtk_box_pack_start(col, nm, 0, 0, 0);
            if !app.comment.is_empty() {
                let ds = make_label(&app.comment, "fl-app-desc");
                gtk_label_set_ellipsize(ds, 3);
                gtk_box_pack_start(col, ds, 0, 0, 0);
            }
            gtk_box_pack_start(hbox, col, 1, 1, 0);
            gtk_container_add(row, hbox);
            gtk_container_add(st.list_box, row);

            st.visible_rows.push((row, idx));
        }

        gtk_widget_show_all(st.list_box);
        if let Some(&(first_row, _)) = st.visible_rows.first() {
            gtk_list_box_select_row(st.list_box, first_row);
        }
    }
}

fn select_launcher_pos(st: &mut LauncherState, pos: usize) {
    if st.visible_rows.is_empty() {
        return;
    }
    st.selected_pos = pos.min(st.visible_rows.len() - 1);
    let (row, _) = st.visible_rows[st.selected_pos];
    unsafe { gtk_list_box_select_row(st.list_box, row) };
}

fn activate_selected(st: &LauncherState) {
    if let Some(&(_, idx)) = st.visible_rows.get(st.selected_pos) {
        launch_desktop_app(&st.all_apps[idx]);
    }
    unsafe { gtk_main_quit() };
}

extern "C" fn on_search_changed(entry: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut LauncherState) };
    let q = unsafe {
        let p = gtk_entry_get_text(entry);
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    };
    rebuild_launcher_rows(st, &q);
}

extern "C" fn on_row_activated(_lb: *mut c_void, row: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut LauncherState) };
    if let Some(pos) = st.visible_rows.iter().position(|&(r, _)| r == row) {
        st.selected_pos = pos;
        activate_selected(st);
    }
}

extern "C" fn on_row_selected(_lb: *mut c_void, row: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut LauncherState) };
    if let Some(pos) = st.visible_rows.iter().position(|&(r, _)| r == row) {
        st.selected_pos = pos;
    }
}

extern "C" fn on_launcher_key(_w: *mut c_void, ev: *mut GdkEventKey, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut LauncherState) };
    if ev.is_null() {
        return 0;
    }
    let key = unsafe { (*ev).keyval };
    match key {
        GDK_KEY_ESCAPE => {
            unsafe { gtk_main_quit() };
            1
        }
        GDK_KEY_RETURN | GDK_KEY_KP_ENTER => {
            activate_selected(st);
            1
        }
        GDK_KEY_DOWN | GDK_KEY_TAB => {
            if !st.visible_rows.is_empty() {
                let next = (st.selected_pos + 1) % st.visible_rows.len();
                select_launcher_pos(st, next);
            }
            1
        }
        GDK_KEY_UP | GDK_KEY_ISO_LEFT_TAB => {
            if !st.visible_rows.is_empty() {
                let prev = if st.selected_pos == 0 {
                    st.visible_rows.len() - 1
                } else {
                    st.selected_pos - 1
                };
                select_launcher_pos(st, prev);
            }
            1
        }
        _ => 0,
    }
}

extern "C" fn on_launcher_focus_out(_w: *mut c_void, _ev: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut LauncherState) };
    if st.opened_at.elapsed() < Duration::from_millis(240) {
        return 0;
    }
    unsafe { gtk_main_quit() };
    0
}

extern "C" fn on_launcher_destroy(_w: *mut c_void, _d: *mut c_void) {
    unsafe { gtk_main_quit() };
}

extern "C" fn on_launcher_tick(data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut LauncherState) };
    if let Some(ref listener) = st.ipc_listener {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(b"closed");
            unsafe { gtk_main_quit() };
            return 0;
        }
    }
    1
}

pub fn run_launcher() {
    // Single-instance toggle: pressing Super+Space again closes it!
    let sock_path = launcher_socket_path();
    if let Ok(mut stream) = UnixStream::connect(&sock_path) {
        let _ = stream.write_all(b"toggle");
        return;
    }
    let _ = fs::remove_file(&sock_path);
    let ipc_listener = UnixListener::bind(&sock_path).ok().map(|l| {
        let _ = l.set_nonblocking(true);
        l
    });
    let my_sock_ino = {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(&sock_path).ok().map(|m| m.ino())
    };

    unsafe {
        let prg = cstr("ferrite-launcher");
        let app_name = cstr("Ferrite Launcher");
        g_set_prgname(prg.as_ptr());
        g_set_application_name(app_name.as_ptr());

        let mut argc: c_int = 0;
        let mut argv: *mut *mut c_char = ptr::null_mut();
        gtk_init(&mut argc, &mut argv);
        init_ferrite_icon_paths();

        let full_css = format!("{THEME_CSS}\n{LAUNCHER_CSS}");
        let prov = gtk_css_provider_new();
        let css_c = cstr(&full_css);
        gtk_css_provider_load_from_data(prov, css_c.as_ptr(), -1, ptr::null_mut());
        gtk_style_context_add_provider_for_screen(
            gdk_screen_get_default(),
            prov,
            GTK_STYLE_PROVIDER_PRIORITY_USER,
        );
        g_object_unref(prov);

        let window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
        add_class(window, "ferrite-launcher");
        gtk_window_set_decorated(window, 0);
        gtk_window_set_resizable(window, 0);
        gtk_widget_set_app_paintable(window, 1);
        let screen = gdk_screen_get_default();
        if !screen.is_null() {
            let vis = gdk_screen_get_rgba_visual(screen);
            if !vis.is_null() {
                gtk_widget_set_visual(window, vis);
            }
        }

        if gtk_layer_is_supported() != 0 {
            gtk_layer_init_for_window(window);
            gtk_layer_set_layer(window, GTK_LAYER_SHELL_LAYER_OVERLAY);
            let ns = cstr("ferrite-launcher");
            gtk_layer_set_namespace(window, ns.as_ptr());
            gtk_layer_set_exclusive_zone(window, -1);
            gtk_layer_set_keyboard_mode(window, GTK_LAYER_SHELL_KEYBOARD_MODE_EXCLUSIVE);
        }

        let outer = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_widget_set_margin_top(outer, SHADOW_PAD as c_int);
        gtk_widget_set_margin_bottom(outer, SHADOW_PAD as c_int);
        gtk_widget_set_margin_start(outer, SHADOW_PAD as c_int);
        gtk_widget_set_margin_end(outer, SHADOW_PAD as c_int);
        gtk_widget_set_size_request(outer, 480, 468);

        let shell = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(shell, "fl-shell");

        // Top search bar
        let sbar = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        add_class(sbar, "fl-search-bar");
        let sico = make_icon("ferrite-search-symbolic", 16);
        add_class(sico, "sh-nav-icon");
        let entry = gtk_entry_new();
        let ph = cstr("Search applications…");
        gtk_entry_set_placeholder_text(entry, ph.as_ptr());
        let esc_cap = make_label("Esc", "fl-keycap");
        gtk_widget_set_valign(esc_cap, GTK_ALIGN_CENTER);
        gtk_box_pack_start(sbar, sico, 0, 0, 0);
        gtk_box_pack_start(sbar, entry, 1, 1, 0);
        gtk_box_pack_end(sbar, esc_cap, 0, 0, 0);
        gtk_box_pack_start(shell, sbar, 0, 0, 0);

        // Scrollable app list
        let sc = gtk_scrolled_window_new(ptr::null_mut(), ptr::null_mut());
        add_class(sc, "fl-scroll");
        gtk_scrolled_window_set_policy(sc, GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
        let list_box = gtk_list_box_new();
        add_class(list_box, "fl-list");
        gtk_list_box_set_selection_mode(list_box, GTK_SELECTION_SINGLE);
        gtk_container_add(sc, list_box);
        gtk_box_pack_start(shell, sc, 1, 1, 0);

        gtk_box_pack_start(outer, shell, 1, 1, 0);
        gtk_container_add(window, outer);

        let mut st = Box::new(LauncherState {
            list_box,
            ipc_listener,
            opened_at: Instant::now(),
            all_apps: discover_apps(),
            visible_rows: Vec::new(),
            selected_pos: 0,
        });
        rebuild_launcher_rows(&mut st, "");

        let st_ptr = Box::into_raw(st);
        let sv = st_ptr as *mut c_void;
        connect(window, "draw", on_launcher_draw as *const c_void, sv);
        connect(window, "destroy", on_launcher_destroy as *const c_void, sv);
        connect(window, "key-press-event", on_launcher_key as *const c_void, sv);
        connect(window, "focus-out-event", on_launcher_focus_out as *const c_void, sv);
        connect(entry, "changed", on_search_changed as *const c_void, sv);
        connect(list_box, "row-activated", on_row_activated as *const c_void, sv);
        connect(list_box, "row-selected", on_row_selected as *const c_void, sv);
        g_timeout_add(60, on_launcher_tick, sv);

        gtk_widget_show_all(window);
        gtk_widget_grab_focus(entry);
        gtk_main();

        drop(Box::from_raw(st_ptr));
    }

    {
        use std::os::unix::fs::MetadataExt;
        let cur_ino = fs::metadata(&sock_path).ok().map(|m| m.ino());
        if cur_ino.is_some() && cur_ino == my_sock_ino {
            let _ = fs::remove_file(&sock_path);
        }
    }
}

/// Interactive GTK3 wallpaper picker (invoked from Desktop right-click menu or Settings).
struct WallpaperPreview {
    img: *mut c_void,
    name_lbl: *mut c_void,
    meta_lbl: *mut c_void,
}

extern "C" fn on_wp_update_preview(chooser: *mut c_void, data: *mut c_void) {
    let pv = unsafe { &*(data as *const WallpaperPreview) };
    unsafe {
        let p = gtk_file_chooser_get_preview_filename(chooser);
        if p.is_null() {
            gtk_image_clear(pv.img);
            gtk_file_chooser_set_preview_widget_active(chooser, 0);
            return;
        }
        let path_str = CStr::from_ptr(p).to_string_lossy().into_owned();
        let mut w: c_int = 0;
        let mut h: c_int = 0;
        let fmt = gdk_pixbuf_get_file_info(p, &mut w, &mut h);
        let pb = if !fmt.is_null() {
            gdk_pixbuf_new_from_file_at_scale(p, 224, 180, 1, ptr::null_mut())
        } else {
            ptr::null_mut()
        };
        g_free(p as *mut c_void);

        if !pb.is_null() {
            gtk_image_set_from_pixbuf(pv.img, pb);
            g_object_unref(pb);
            let fname = Path::new(&path_str)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            set_label(pv.name_lbl, &fname);
            set_label(pv.meta_lbl, &format!("{w} × {h}"));
            gtk_file_chooser_set_preview_widget_active(chooser, 1);
        } else {
            gtk_image_clear(pv.img);
            gtk_file_chooser_set_preview_widget_active(chooser, 0);
        }
    }
}

pub fn run_wallpaper_picker() {
    unsafe {
        let prg = cstr("ferrite-wallpaper");
        g_set_prgname(prg.as_ptr());
        let mut argc: c_int = 0;
        let mut argv: *mut *mut c_char = ptr::null_mut();
        gtk_init(&mut argc, &mut argv);
        init_ferrite_icon_paths();

        let prov = gtk_css_provider_new();
        let css_c = cstr(THEME_CSS);
        gtk_css_provider_load_from_data(prov, css_c.as_ptr(), -1, ptr::null_mut());
        gtk_style_context_add_provider_for_screen(
            gdk_screen_get_default(),
            prov,
            GTK_STYLE_PROVIDER_PRIORITY_USER,
        );
        g_object_unref(prov);

        let title = cstr("Choose Wallpaper");
        let cancel = cstr("Cancel");
        let open = cstr("Set Wallpaper");
        // GTK_FILE_CHOOSER_ACTION_OPEN = 0, GTK_RESPONSE_CANCEL = -6, GTK_RESPONSE_ACCEPT = -3
        let dlg = gtk_file_chooser_dialog_new(
            title.as_ptr(),
            ptr::null_mut(),
            0,
            cancel.as_ptr(),
            -6 as c_int,
            open.as_ptr(),
            -3 as c_int,
            ptr::null::<c_char>(),
        );
        gtk_window_set_default_size(dlg, 880, 560);

        // Start in ~/Pictures (or ~/ if absent), never empty Recent
        let home = env::var("HOME").unwrap_or_else(|_| "/root".into());
        let pics = PathBuf::from(format!("{home}/Pictures"));
        let start_dir = if pics.is_dir() {
            pics
        } else {
            PathBuf::from(&home)
        };
        let dir_c = cstr(&start_dir.to_string_lossy());
        gtk_file_chooser_set_current_folder(dlg, dir_c.as_ptr());

        // Live image preview sidebar
        let pv_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
        add_class(pv_box, "fc-preview-pane");
        gtk_widget_set_size_request(pv_box, 256, -1);
        gtk_widget_set_valign(pv_box, GTK_ALIGN_CENTER);
        let pv_img = gtk_image_new();
        gtk_widget_set_halign(pv_img, GTK_ALIGN_CENTER);
        let pv_name = make_label("", "fc-preview-title");
        gtk_widget_set_halign(pv_name, GTK_ALIGN_CENTER);
        gtk_label_set_ellipsize(pv_name, 3);
        let pv_meta = make_label("", "fc-preview-meta");
        gtk_widget_set_halign(pv_meta, GTK_ALIGN_CENTER);
        gtk_box_pack_start(pv_box, pv_img, 0, 0, 0);
        gtk_box_pack_start(pv_box, pv_name, 0, 0, 0);
        gtk_box_pack_start(pv_box, pv_meta, 0, 0, 0);
        gtk_widget_show_all(pv_box);

        let pv_state = Box::into_raw(Box::new(WallpaperPreview {
            img: pv_img,
            name_lbl: pv_name,
            meta_lbl: pv_meta,
        }));
        gtk_file_chooser_set_use_preview_label(dlg, 0);
        gtk_file_chooser_set_preview_widget(dlg, pv_box);
        gtk_file_chooser_set_preview_widget_active(dlg, 0);
        connect(
            dlg,
            "update-preview",
            on_wp_update_preview as *const c_void,
            pv_state as *mut c_void,
        );

        let flt = gtk_file_filter_new();
        let fname = cstr("Images (PNG, JPEG, WebP)");
        gtk_file_filter_set_name(flt, fname.as_ptr());
        for mime in ["image/png", "image/jpeg", "image/webp"] {
            let m = cstr(mime);
            gtk_file_filter_add_mime_type(flt, m.as_ptr());
        }
        gtk_file_chooser_add_filter(dlg, flt);

        let resp = gtk_dialog_run(dlg);
        let chosen = if resp == -3 {
            let p = gtk_file_chooser_get_filename(dlg);
            if !p.is_null() {
                let s = CStr::from_ptr(p).to_string_lossy().into_owned();
                g_free(p as *mut c_void);
                Some(s)
            } else {
                None
            }
        } else {
            None
        };
        gtk_widget_destroy(dlg);
        drop(Box::from_raw(pv_state));

        if let Some(src) = chosen {
            let dir = PathBuf::from(format!("{home}/.local/share/ferrite"));
            let _ = fs::create_dir_all(&dir);
            let dst = dir.join("wallpaper.png");
            if fs::copy(&src, &dst).is_ok() {
                let _ = Command::new("pkill")
                    .args(["-x", "swaybg"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = Command::new("swaybg")
                    .args(["-i", &dst.to_string_lossy(), "-m", "fill"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
            }
        }
    }
}

/// Toggle GTK3 icon theme between colorful OKLCH `Ferrite-Icons` and grayscale `Ferrite-Icons-Mono`.
pub fn toggle_icon_theme() {
    let home = env::var("HOME").unwrap_or_else(|_| "/root".into());
    let path = PathBuf::from(format!("{home}/.config/gtk-3.0/settings.ini"));
    let text = fs::read_to_string(&path)
        .or_else(|_| fs::read_to_string("/etc/gtk-3.0/settings.ini"))
        .unwrap_or_else(|_| "[Settings]\n".into());
    let is_mono = text
        .lines()
        .any(|l| l.trim() == "gtk-icon-theme-name=Ferrite-Icons-Mono");
    let next = if is_mono {
        "Ferrite-Icons"
    } else {
        "Ferrite-Icons-Mono"
    };
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().starts_with("gtk-icon-theme-name="))
        .map(String::from)
        .collect();
    if !lines.iter().any(|l| l.trim() == "[Settings]") {
        lines.insert(0, "[Settings]".into());
    }
    lines.push(format!("gtk-icon-theme-name={next}"));
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&path, lines.join("\n") + "\n");
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "icon-theme", next])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let rc_path = PathBuf::from(format!("{home}/.config/labwc/rc.xml"));
    if let Ok(rc_xml) = fs::read_to_string(&rc_path) {
        let updated = rc_xml
            .replace("<icon>Ferrite-Icons-Mono</icon>", &format!("<icon>{next}</icon>"))
            .replace("<icon>Ferrite-Icons</icon>", &format!("<icon>{next}</icon>"));
        let _ = fs::write(&rc_path, updated);
    }
    let _ = Command::new("labwc")
        .arg("--reconfigure")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
