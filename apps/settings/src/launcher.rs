//! Minimal Ferrite-Obsidian OKLCH GTK4 App Launcher (`Super+Space`), Wallpaper delegation,
//! and Icon Theme sync (GTK3 + GTK4 + gsettings + labwc).

use ferrite_ui::{init_ferrite_env, init_ferrite_theme};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

const CARD_MARGIN_TOP: i32 = 28;
const CARD_MARGIN_SIDE: i32 = 40;
const CARD_MARGIN_BOTTOM: i32 = 48;
const CARD_RADIUS: f64 = 16.0;

fn squircle_path(cr: &gtk4::cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let p = (r * 1.32).min(w * 0.5).min(h * 0.5);
    let k = p * 0.16;
    cr.new_path();
    cr.move_to(x + p, y);
    cr.line_to(x + w - p, y);
    cr.curve_to(x + w - k, y, x + w, y + k, x + w, y + p);
    cr.line_to(x + w, y + h - p);
    cr.curve_to(x + w, y + h - k, x + w - k, y + h, x + w - p, y + h);
    cr.line_to(x + p, y + h);
    cr.curve_to(x + k, y + h, x, y + h - k, x, y + h - p);
    cr.line_to(x, y + p);
    cr.curve_to(x, y + k, x + k, y, x + p, y);
    cr.close_path();
}

const LAUNCHER_CSS: &str = r#"
window.ferrite-launcher,
window.ferrite-launcher.background {
  background-color: transparent;
  background-image: none;
}

.fl-card {
  background-color: transparent;
  background-image: none;
  border: none;
  border-radius: 16px;
  box-shadow: none;
  margin: 28px 40px 48px 40px;
}

.fl-search-bar {
  margin: 0 1px;
  padding: 12px 16px;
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

.fl-search-bar entry:focus-within {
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
  padding: 8px 10px 3px 10px;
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
  background-color: rgba(255, 255, 255, 0.095);
  border-color: rgba(255, 255, 255, 0.11);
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
    if lid.contains("ferrite-files") || lid.contains("thunar") || lname == "files" {
        return ("CORE", 3);
    }
    if lid.contains("antigravity") {
        return ("CORE", 4);
    }
    if lid.contains("superharness") {
        return ("CORE", 5);
    }
    if lid.contains("nvim") || lname.contains("neovim") {
        return ("CORE", 6);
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
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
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
        icon: if icon.is_empty() {
            "ferrite-os".into()
        } else {
            icon
        },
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

    let mut by_id: HashMap<String, Option<DesktopApp>> = HashMap::new();
    for dir in &dirs {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|s| s.to_str()) != Some("desktop") {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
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
    window: gtk4::ApplicationWindow,
    list_box: gtk4::ListBox,
    all_apps: Vec<DesktopApp>,
    visible_rows: RefCell<Vec<(gtk4::ListBoxRow, usize)>>,
    selected_pos: Cell<usize>,
    opened_at: Instant,
}

impl LauncherState {
    fn rebuild(&self, query: &str) {
        let q = query.trim().to_ascii_lowercase();
        self.visible_rows.borrow_mut().clear();
        while let Some(ch) = self.list_box.first_child() {
            self.list_box.remove(&ch);
        }
        self.selected_pos.set(0);

        let mut matched: Vec<(u8, usize)> = Vec::new();
        for (idx, app) in self.all_apps.iter().enumerate() {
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

        if matched.is_empty() {
            let row = gtk4::ListBoxRow::new();
            row.add_css_class("fl-sec-row");
            row.set_selectable(false);
            row.set_activatable(false);
            let lbl = gtk4::Label::new(Some("No matching applications"));
            lbl.add_css_class("fl-empty");
            lbl.set_halign(gtk4::Align::Center);
            row.set_child(Some(&lbl));
            self.list_box.append(&row);
            return;
        }

        let mut new_vis: Vec<(gtk4::ListBoxRow, usize)> = Vec::with_capacity(matched.len());
        let mut last_sec = "";
        for &(_, idx) in &matched {
            let app = &self.all_apps[idx];
            if q.is_empty() && app.section != last_sec {
                last_sec = app.section;
                let srow = gtk4::ListBoxRow::new();
                srow.add_css_class("fl-sec-row");
                srow.set_selectable(false);
                srow.set_activatable(false);
                srow.set_focusable(false);
                let slbl = gtk4::Label::new(Some(app.section));
                slbl.add_css_class("fl-sec-lbl");
                slbl.set_halign(gtk4::Align::Start);
                srow.set_child(Some(&slbl));
                self.list_box.append(&srow);
            }

            let row = gtk4::ListBoxRow::new();
            row.add_css_class("fl-app-row");
            let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            let ico = if app.icon.starts_with('/') {
                let i = gtk4::Image::from_file(&app.icon);
                i.set_pixel_size(26);
                i
            } else {
                let i = gtk4::Image::from_icon_name(&app.icon);
                i.set_pixel_size(26);
                i
            };
            ico.set_valign(gtk4::Align::Center);
            h.append(&ico);

            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
            col.set_valign(gtk4::Align::Center);
            col.set_hexpand(true);
            let nm = gtk4::Label::new(Some(&app.name));
            nm.add_css_class("fl-app-name");
            nm.set_halign(gtk4::Align::Start);
            col.append(&nm);
            if !app.comment.is_empty() {
                let ds = gtk4::Label::new(Some(&app.comment));
                ds.add_css_class("fl-app-desc");
                ds.set_halign(gtk4::Align::Start);
                ds.set_ellipsize(pango::EllipsizeMode::End);
                col.append(&ds);
            }
            h.append(&col);
            row.set_child(Some(&h));
            self.list_box.append(&row);
            new_vis.push((row, idx));
        }

        let first_row = new_vis.first().map(|(r, _)| r.clone());
        *self.visible_rows.borrow_mut() = new_vis;
        if let Some(ref r) = first_row {
            self.list_box.select_row(Some(r));
        }
    }

    fn select_pos(&self, pos: usize) {
        let row = {
            let vis = self.visible_rows.borrow();
            if vis.is_empty() {
                return;
            }
            let clamped = pos.min(vis.len() - 1);
            self.selected_pos.set(clamped);
            vis[clamped].0.clone()
        };
        self.list_box.select_row(Some(&row));
        row.grab_focus();
    }

    fn activate_selected(&self) {
        let vis = self.visible_rows.borrow();
        if let Some(&(_, idx)) = vis.get(self.selected_pos.get()) {
            launch_desktop_app(&self.all_apps[idx]);
        }
        self.window.close();
    }
}

pub fn run_launcher() {
    init_ferrite_env();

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

    let ipc_cell = Rc::new(RefCell::new(ipc_listener));
    let app = gtk4::Application::builder()
        .application_id("org.ferrite.Launcher")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_startup(|_| {
        init_ferrite_theme();
        if let Some(display) = gdk::Display::default() {
            let prov = gtk4::CssProvider::new();
            prov.load_from_string(LAUNCHER_CSS);
            gtk4::style_context_add_provider_for_display(
                &display,
                &prov,
                gtk4::STYLE_PROVIDER_PRIORITY_USER,
            );
        }
    });

    let ipc_act = ipc_cell.clone();
    app.connect_activate(move |app| {
        let window = gtk4::ApplicationWindow::new(app);
        window.add_css_class("ferrite-launcher");
        window.set_title(Some("Ferrite Launcher"));
        window.set_decorated(false);
        window.set_resizable(false);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_layer(Layer::Overlay);
            window.set_namespace(Some("ferrite-launcher"));
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(KeyboardMode::Exclusive);
        }

        let overlay = gtk4::Overlay::new();

        // Crisp Cairo-rendered G2-continuous superellipse squircle backdrop + multi-layer shadow
        let bg = gtk4::DrawingArea::new();
        bg.set_content_width(480 + CARD_MARGIN_SIDE * 2);
        bg.set_content_height(480 + CARD_MARGIN_TOP + CARD_MARGIN_BOTTOM);
        bg.set_hexpand(true);
        bg.set_vexpand(true);
        bg.set_can_target(false);
        bg.set_draw_func(|_, cr, w, h| {
            let aw = w as f64;
            let ah = h as f64;
            let bx = CARD_MARGIN_SIDE as f64;
            let by = CARD_MARGIN_TOP as f64;
            let bw = aw - (CARD_MARGIN_SIDE * 2) as f64;
            let bh = ah - (CARD_MARGIN_TOP + CARD_MARGIN_BOTTOM) as f64;
            if bw < 32.0 || bh < 32.0 {
                return;
            }

            // Clear to full transparency
            let _ = cr.save();
            cr.set_operator(gtk4::cairo::Operator::Clear);
            let _ = cr.paint();
            let _ = cr.restore();

            // Soft multi-pass G2 squircle drop shadow (ambient + elevated key shadow)
            const SHADOW_STEPS: usize = 16;
            for step in (1..=SHADOW_STEPS).rev() {
                let t = (step as f64) / (SHADOW_STEPS as f64);
                let spread = t * 22.0;
                let y_off = 2.0 + t * 14.0;
                let alpha = 0.042 * (1.0 - t).powf(1.35) + 0.005;
                squircle_path(
                    cr,
                    bx - spread * 0.72,
                    by - spread * 0.42 + y_off,
                    bw + spread * 1.44,
                    bh + spread * 1.18,
                    CARD_RADIUS + spread * 0.48,
                );
                cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
                let _ = cr.fill();
            }

            // Crisp opaque obsidian G2 squircle fill (clipped cleanly — zero edge fringing)
            let _ = cr.save();
            squircle_path(cr, bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, CARD_RADIUS);
            let fill_grad = gtk4::cairo::LinearGradient::new(0.0, by, 0.0, by + bh);
            fill_grad.add_color_stop_rgba(0.0, 0.110, 0.122, 0.157, 1.0);
            fill_grad.add_color_stop_rgba(1.0, 0.082, 0.090, 0.118, 1.0);
            let _ = cr.set_source(&fill_grad);
            let _ = cr.fill_preserve();

            // Cohesive 1px antialiased G2 squircle rim (subtle top specular -> uniform sides/bottom)
            let rim_grad = gtk4::cairo::LinearGradient::new(0.0, by + 0.5, 0.0, by + bh - 0.5);
            rim_grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.16);
            rim_grad.add_color_stop_rgba(0.28, 1.0, 1.0, 1.0, 0.095);
            rim_grad.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.08);
            let _ = cr.set_source(&rim_grad);
            cr.set_line_width(1.0);
            let _ = cr.stroke();
            let _ = cr.restore();
        });
        overlay.set_child(Some(&bg));

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        card.add_css_class("fl-card");
        card.set_size_request(480, 480);
        card.set_overflow(gtk4::Overflow::Hidden);

        // Search bar
        let sbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        sbar.add_css_class("fl-search-bar");
        let sico = gtk4::Image::from_icon_name("ferrite-search-symbolic");
        sico.set_pixel_size(16);
        let entry = gtk4::Entry::new();
        entry.set_placeholder_text(Some("Search applications…"));
        entry.set_hexpand(true);
        let esc_cap = gtk4::Label::new(Some("Esc"));
        esc_cap.add_css_class("fl-keycap");
        esc_cap.set_valign(gtk4::Align::Center);
        sbar.append(&sico);
        sbar.append(&entry);
        sbar.append(&esc_cap);
        card.append(&sbar);

        // App list
        let list_box = gtk4::ListBox::new();
        list_box.add_css_class("fl-list");
        list_box.set_selection_mode(gtk4::SelectionMode::Single);
        list_box.set_activate_on_single_click(true);

        let sc = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .vexpand(true)
            .child(&list_box)
            .build();
        sc.add_css_class("fl-scroll");
        card.append(&sc);

        overlay.add_overlay(&card);
        overlay.set_measure_overlay(&card, true);
        window.set_child(Some(&overlay));

        let st = Rc::new(LauncherState {
            window: window.clone(),
            list_box: list_box.clone(),
            all_apps: discover_apps(),
            visible_rows: RefCell::new(Vec::new()),
            selected_pos: Cell::new(0),
            opened_at: Instant::now(),
        });
        st.rebuild("");

        let st_chg = st.clone();
        entry.connect_changed(move |e| st_chg.rebuild(&e.text()));

        let st_act_e = st.clone();
        entry.connect_activate(move |_| st_act_e.activate_selected());

        let st_ra = st.clone();
        list_box.connect_row_activated(move |_, row| {
            let pos = st_ra
                .visible_rows
                .borrow()
                .iter()
                .position(|(r, _)| r == row);
            if let Some(p) = pos {
                st_ra.selected_pos.set(p);
                st_ra.activate_selected();
            }
        });

        let st_rs = st.clone();
        list_box.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            let Ok(vis) = st_rs.visible_rows.try_borrow() else {
                return;
            };
            if let Some(p) = vis.iter().position(|(r, _)| r == row) {
                st_rs.selected_pos.set(p);
            }
        });

        // Keyboard navigation (capture phase so Up/Down/Tab work seamlessly while typing in entry)
        let key_ctl = gtk4::EventControllerKey::new();
        key_ctl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let st_k = st.clone();
        let entry_k = entry.clone();
        key_ctl.connect_key_pressed(move |_, key, _, _| match key {
            gdk::Key::Escape => {
                st_k.window.close();
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                st_k.activate_selected();
                glib::Propagation::Stop
            }
            gdk::Key::Down | gdk::Key::Tab => {
                let len = st_k.visible_rows.borrow().len();
                if len > 0 {
                    let next = (st_k.selected_pos.get() + 1) % len;
                    st_k.select_pos(next);
                    entry_k.grab_focus();
                }
                glib::Propagation::Stop
            }
            gdk::Key::Up | gdk::Key::ISO_Left_Tab => {
                let len = st_k.visible_rows.borrow().len();
                if len > 0 {
                    let cur = st_k.selected_pos.get();
                    let prev = if cur == 0 { len - 1 } else { cur - 1 };
                    st_k.select_pos(prev);
                    entry_k.grab_focus();
                }
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        window.add_controller(key_ctl);

        // Note: Do NOT connect `is_active_notify` on a Wayland layer-shell Exclusive surface;
        // `xdg_toplevel` activation does not apply to layer surfaces and closes prematurely.
        // Launcher dismisses cleanly on Escape, Return, click, or Super+Space toggle IPC.

        // Poll toggle IPC socket
        let ipc_tick = ipc_act.clone();
        let w_tick = window.clone();
        glib::timeout_add_local(Duration::from_millis(60), move || {
            if let Some(ref listener) = *ipc_tick.borrow() {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.write_all(b"closed");
                    w_tick.close();
                    return glib::ControlFlow::Break;
                }
            }
            glib::ControlFlow::Continue
        });

        window.present();
        let e_f = entry.clone();
        glib::idle_add_local_once(move || {
            e_f.grab_focus();
        });
    });

    app.run_with_args::<&str>(&[]);

    {
        use std::os::unix::fs::MetadataExt;
        let cur_ino = fs::metadata(&sock_path).ok().map(|m| m.ino());
        if cur_ino.is_some() && cur_ino == my_sock_ino {
            let _ = fs::remove_file(&sock_path);
        }
    }
}

/// Delegate wallpaper picking to native GTK4 `ferrite-files --wallpaper-picker`.
pub fn run_wallpaper_picker() {
    let _ = Command::new("ferrite-files")
        .arg("--wallpaper-picker")
        .status();
}

/// Check whether the monochrome icon theme (`Ferrite-Icons-Mono`) is currently active.
pub fn is_mono_icon_theme() -> bool {
    ferrite_ui::detect_active_icon_theme() == "Ferrite-Icons-Mono"
}

/// Apply either monochrome (`Ferrite-Icons-Mono`) or full-color (`Ferrite-Icons`) across GTK3, GTK4, gsettings, and labwc.
pub fn set_icon_theme(mono: bool) -> &'static str {
    let home = env::var("HOME").unwrap_or_else(|_| "/root".into());
    let next = if mono {
        "Ferrite-Icons-Mono"
    } else {
        "Ferrite-Icons"
    };

    for (user_ini, sys_ini) in [
        (
            PathBuf::from(format!("{home}/.config/gtk-3.0/settings.ini")),
            "/etc/gtk-3.0/settings.ini",
        ),
        (
            PathBuf::from(format!("{home}/.config/gtk-4.0/settings.ini")),
            "/etc/gtk-4.0/settings.ini",
        ),
    ] {
        let text = fs::read_to_string(&user_ini)
            .or_else(|_| fs::read_to_string(sys_ini))
            .unwrap_or_else(|_| "[Settings]\n".into());
        let mut lines: Vec<String> = text
            .lines()
            .filter(|l| !l.trim().starts_with("gtk-icon-theme-name="))
            .map(String::from)
            .collect();
        if !lines.iter().any(|l| l.trim() == "[Settings]") {
            lines.insert(0, "[Settings]".into());
        }
        lines.push(format!("gtk-icon-theme-name={next}"));
        if let Some(parent) = user_ini.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&user_ini, lines.join("\n") + "\n");
    }

    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.interface", "icon-theme", next])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    let rc_path = PathBuf::from(format!("{home}/.config/labwc/rc.xml"));
    if let Ok(rc_xml) = fs::read_to_string(&rc_path) {
        let updated = rc_xml
            .replace(
                "<icon>Ferrite-Icons-Mono</icon>",
                &format!("<icon>{next}</icon>"),
            )
            .replace(
                "<icon>Ferrite-Icons</icon>",
                &format!("<icon>{next}</icon>"),
            );
        let _ = fs::write(&rc_path, updated);
    }
    let _ = Command::new("labwc")
        .arg("--reconfigure")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    next
}

pub fn toggle_icon_theme() {
    let mono = !is_mono_icon_theme();
    let _ = set_icon_theme(mono);
}
