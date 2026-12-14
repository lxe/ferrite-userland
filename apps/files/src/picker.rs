//! Native GTK4 File Picker & Wallpaper Picker mode (also backs `ferrite-portal`).

use ferrite_ui::components::FerResizableShell;
use ferrite_ui::file_item::FileItem;
use ferrite_ui::file_pane::{FilePane, FilePaneConfig, SelectionKind};
use ferrite_ui::places::PlacesSidebar;
use ferrite_ui::{configure_window, format_size, free_space_bytes, init_ferrite_theme, make_close_button, make_tool_button};
use gtk4::gdk;
use gtk4::gio;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerMode {
    OpenFile,
    SaveFile,
    SelectFolder,
}

#[derive(Clone)]
pub struct PickerOpts {
    pub mode: PickerMode,
    pub title: String,
    pub accept_label: String,
    pub start_dir: Option<PathBuf>,
    pub default_name: String,
    pub filter_exts: Vec<String>,
    pub filter_label: String,
    pub show_preview: bool,
    pub apply_wallpaper: bool,
}

struct PickerState {
    window: gtk4::ApplicationWindow,
    opts: PickerOpts,
    pane: Rc<FilePane>,
    sidebar: Rc<PlacesSidebar>,
    path_entry: gtk4::Entry,
    save_entry: gtk4::Entry,
    back_btn: gtk4::Button,
    fwd_btn: gtk4::Button,
    up_btn: gtk4::Button,
    accept_btn: gtk4::Button,
    status_lbl: gtk4::Label,
    history: RefCell<Vec<PathBuf>>,
    hist_pos: Cell<usize>,
    filter_active: Cell<bool>,
    chosen: RefCell<Option<PathBuf>>,
}

impl PickerState {
    fn navigate(self: &Rc<Self>, dir: PathBuf, push_hist: bool) {
        let canon = fs::canonicalize(&dir).unwrap_or(dir);
        if !canon.is_dir() {
            return;
        }
        if push_hist {
            let mut h = self.history.borrow_mut();
            let pos = self.hist_pos.get();
            if h.get(pos) != Some(&canon) {
                h.truncate(pos + 1);
                h.push(canon.clone());
                self.hist_pos.set(h.len() - 1);
            }
        }
        let mut disp = canon.to_string_lossy().into_owned();
        if !disp.ends_with('/') {
            disp.push('/');
        }
        self.path_entry.set_text(&disp);
        let home = std::env::var("HOME").unwrap_or_default();
        let entry_icon = if !home.is_empty() && canon == std::path::Path::new(&home) {
            "user-home-symbolic"
        } else if canon == std::path::Path::new("/") {
            "drive-harddisk-symbolic"
        } else if disp.contains("/ferrite-netfs/") {
            "folder-remote-symbolic"
        } else {
            "folder-symbolic"
        };
        self.path_entry
            .set_icon_from_icon_name(gtk4::EntryIconPosition::Primary, Some(entry_icon));
        self.pane.load_dir(&canon);
        self.sidebar.sync_selection(&canon);
        self.update_nav_buttons();
        self.update_accept_sensitivity();
    }

    fn update_nav_buttons(&self) {
        let pos = self.hist_pos.get();
        let len = self.history.borrow().len();
        self.back_btn.set_sensitive(pos > 0);
        self.fwd_btn.set_sensitive(pos + 1 < len);
        self.up_btn.set_sensitive(self.pane.current_dir().parent().is_some());
    }

    fn update_accept_sensitivity(&self) {
        let sel = self.pane.selected_items();
        let enabled = match self.opts.mode {
            PickerMode::SelectFolder => true,
            PickerMode::SaveFile => !self.save_entry.text().trim().is_empty(),
            PickerMode::OpenFile => sel.len() == 1 && !sel[0].is_dir(),
        };
        self.accept_btn.set_sensitive(enabled);
    }

    fn confirm(self: &Rc<Self>) {
        let sel = self.pane.selected_items();
        let picked = match self.opts.mode {
            PickerMode::SelectFolder => {
                if sel.len() == 1 && sel[0].is_dir() {
                    Some(sel[0].path())
                } else {
                    Some(self.pane.current_dir())
                }
            }
            PickerMode::SaveFile => {
                let name = self.save_entry.text().trim().to_string();
                if name.is_empty() {
                    None
                } else if name.starts_with('/') {
                    Some(PathBuf::from(name))
                } else {
                    Some(self.pane.current_dir().join(name))
                }
            }
            PickerMode::OpenFile => {
                if sel.len() == 1 {
                    if sel[0].is_dir() {
                        self.navigate(sel[0].path(), true);
                        return;
                    }
                    Some(sel[0].path())
                } else {
                    None
                }
            }
        };

        if let Some(p) = picked {
            if self.opts.apply_wallpaper {
                apply_wallpaper_file(&p);
            }
            *self.chosen.borrow_mut() = Some(p);
            self.window.close();
        }
    }
}

fn apply_wallpaper_file(src: &PathBuf) {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
    let dir = PathBuf::from(format!("{home}/.local/share/ferrite"));
    let _ = fs::create_dir_all(&dir);
    let dst = dir.join("wallpaper.png");
    if fs::copy(src, &dst).is_ok() {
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

pub fn run(opts: PickerOpts) -> i32 {
    let result: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));
    let app = gtk4::Application::builder()
        .application_id("org.ferrite.Picker")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| init_ferrite_theme());

    let res_clone = result.clone();
    app.connect_activate(move |app| {
        let window = gtk4::ApplicationWindow::new(app);
        let (win_w, win_h) = if opts.show_preview { (1080, 640) } else { (960, 620) };
        configure_window(&window, &opts.title, win_w, win_h);

        let root_v = gtk4::Box::new(gtk4::Orientation::Vertical, 0);

        // ---- Topbar (WindowHandle for dragging + nav + pathbar + close) ----
        let handle = gtk4::WindowHandle::new();
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        top.add_css_class("ferrite-topbar");

        let back_btn = make_tool_button("go-previous-symbolic", "Back (Alt+Left)");
        let fwd_btn = make_tool_button("go-next-symbolic", "Forward (Alt+Right)");
        let up_btn = make_tool_button("go-up-symbolic", "Parent Folder (Alt+Up)");
        let home_btn = make_tool_button("go-home-symbolic", "Home");

        let path_entry = gtk4::Entry::new();
        path_entry.add_css_class("ferrite-path-entry");
        path_entry.set_hexpand(true);
        path_entry.set_valign(gtk4::Align::Center);
        path_entry.set_margin_start(28);
        path_entry.set_margin_end(28);

        let title_lbl = gtk4::Label::new(Some(&opts.title));
        title_lbl.add_css_class("ferrite-cell-muted");
        title_lbl.set_margin_end(8);

        let close_btn = make_close_button();

        top.append(&back_btn);
        top.append(&fwd_btn);
        top.append(&up_btn);
        top.append(&home_btn);
        top.append(&path_entry);
        top.append(&title_lbl);
        top.append(&close_btn);
        handle.set_child(Some(&top));
        root_v.append(&handle);

        // ---- Save filename entry (placed in bottom footer bar next to Cancel/Save) ----
        let save_entry = gtk4::Entry::new();
        save_entry.set_hexpand(true);
        save_entry.set_valign(gtk4::Align::Center);
        save_entry.set_placeholder_text(Some("Filename…"));
        if !opts.default_name.is_empty() {
            save_entry.set_text(&opts.default_name);
        }

        // ---- Body: Resizable Sidebar + Virtualized FilePane (with persistent Preview!) ----
        let pane = FilePane::new(FilePaneConfig {
            selection: SelectionKind::Single,
            show_image_preview: opts.show_preview,
            folders_first: false,
            show_hidden: false,
            filter_exts: opts.filter_exts.clone(),
        });

        let state_slot: Rc<RefCell<Option<Rc<PickerState>>>> = Rc::new(RefCell::new(None));
        let slot_sb = state_slot.clone();
        let sidebar = Rc::new(PlacesSidebar::new(move |dir| {
            if let Some(st) = slot_sb.borrow().as_ref() {
                st.navigate(dir, true);
            }
        }));

        let shell = FerResizableShell::new(&sidebar.root, &pane.root, 200, 156);
        root_v.append(&shell.paned);

        // ---- Bottom Action Bar ----
        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        footer.add_css_class("ferrite-statusbar");
        footer.add_css_class("ferrite-picker-footer");
        footer.set_margin_top(0);

        let status_lbl = gtk4::Label::new(None);
        status_lbl.set_halign(gtk4::Align::Start);
        status_lbl.set_valign(gtk4::Align::Center);

        if opts.mode == PickerMode::SaveFile {
            let name_lbl = gtk4::Label::new(Some("Name:"));
            name_lbl.add_css_class("ferrite-cell-muted");
            name_lbl.set_valign(gtk4::Align::Center);
            footer.append(&name_lbl);
            footer.append(&save_entry);
        } else {
            status_lbl.set_hexpand(true);
            footer.append(&status_lbl);
        }

        let has_filter = !opts.filter_exts.is_empty();
        let filter_label = if opts.filter_label.is_empty() {
            "Filtered".to_string()
        } else {
            opts.filter_label.clone()
        };
        let filter_btn = gtk4::Button::with_label(&filter_label);
        filter_btn.set_valign(gtk4::Align::Center);
        if has_filter {
            footer.append(&filter_btn);
        }

        let cancel_btn = gtk4::Button::with_label("Cancel");
        cancel_btn.set_valign(gtk4::Align::Center);
        let accept_btn = gtk4::Button::with_label(&opts.accept_label);
        accept_btn.set_valign(gtk4::Align::Center);
        accept_btn.add_css_class("suggested-action");
        footer.append(&cancel_btn);
        footer.append(&accept_btn);
        root_v.append(&footer);

        window.set_child(Some(&root_v));

        let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()));
        let start = opts
            .start_dir
            .clone()
            .filter(|d| d.is_dir())
            .unwrap_or(home);
        let start_canon = fs::canonicalize(&start).unwrap_or(start);

        let st = Rc::new(PickerState {
            window: window.clone(),
            opts: opts.clone(),
            pane: pane.clone(),
            sidebar: sidebar.clone(),
            path_entry: path_entry.clone(),
            save_entry: save_entry.clone(),
            back_btn: back_btn.clone(),
            fwd_btn: fwd_btn.clone(),
            up_btn: up_btn.clone(),
            accept_btn: accept_btn.clone(),
            status_lbl: status_lbl.clone(),
            history: RefCell::new(vec![start_canon.clone()]),
            hist_pos: Cell::new(0),
            filter_active: Cell::new(has_filter),
            chosen: RefCell::new(None),
        });
        *state_slot.borrow_mut() = Some(st.clone());

        // Wire pane callbacks
        let st_act = st.clone();
        pane.set_on_activate(move |item: FileItem| {
            if item.is_dir() {
                st_act.navigate(item.path(), true);
            } else {
                st_act.confirm();
            }
        });

        let st_sel = st.clone();
        pane.set_on_selection_changed(move |sel| {
            if st_sel.opts.mode == PickerMode::SaveFile && sel.len() == 1 && !sel[0].is_dir() {
                st_sel.save_entry.set_text(&sel[0].name());
            }
            st_sel.update_accept_sensitivity();
        });

        let st_load = st.clone();
        pane.set_on_loaded(move |dir, stats| {
            let mut parts = Vec::new();
            if stats.folder_count > 0 {
                parts.push(if stats.folder_count == 1 {
                    "1 folder".into()
                } else {
                    format!("{} folders", stats.folder_count)
                });
            }
            if stats.file_count > 0 {
                parts.push(format!(
                    "{} {}: {}",
                    stats.file_count,
                    if stats.file_count == 1 { "file" } else { "files" },
                    format_size(stats.total_file_bytes)
                ));
            }
            if let Some(free) = free_space_bytes(dir) {
                parts.push(format!("Free: {}", format_size(free)));
            }
            st_load.status_lbl.set_text(&parts.join("  |  "));
        });

        // Wire toolbar & buttons
        let st_b = st.clone();
        back_btn.connect_clicked(move |_| {
            let pos = st_b.hist_pos.get();
            if pos > 0 {
                st_b.hist_pos.set(pos - 1);
                let target = st_b.history.borrow()[pos - 1].clone();
                st_b.navigate(target, false);
            }
        });

        let st_f = st.clone();
        fwd_btn.connect_clicked(move |_| {
            let pos = st_f.hist_pos.get();
            let len = st_f.history.borrow().len();
            if pos + 1 < len {
                st_f.hist_pos.set(pos + 1);
                let target = st_f.history.borrow()[pos + 1].clone();
                st_f.navigate(target, false);
            }
        });

        let st_u = st.clone();
        up_btn.connect_clicked(move |_| {
            if let Some(p) = st_u.pane.current_dir().parent().map(PathBuf::from) {
                st_u.navigate(p, true);
            }
        });

        let st_h = st.clone();
        home_btn.connect_clicked(move |_| {
            let h = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()));
            st_h.navigate(h, true);
        });

        let st_p = st.clone();
        path_entry.connect_activate(move |e| {
            let txt = e.text().trim().to_string();
            let expanded = if let Some(rest) = txt.strip_prefix("~/") {
                PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into())).join(rest)
            } else if txt == "~" {
                PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
            } else {
                PathBuf::from(txt)
            };
            if expanded.is_dir() {
                st_p.navigate(expanded, true);
            }
        });

        let st_se = st.clone();
        save_entry.connect_changed(move |_| st_se.update_accept_sensitivity());
        let st_sa = st.clone();
        save_entry.connect_activate(move |_| st_sa.confirm());

        let st_flt = st.clone();
        let flt_lbl = filter_label.clone();
        filter_btn.connect_clicked(move |btn| {
            let next = !st_flt.filter_active.get();
            st_flt.filter_active.set(next);
            if next {
                btn.set_label(&flt_lbl);
                st_flt.pane.set_filter_exts(st_flt.opts.filter_exts.clone());
            } else {
                btn.set_label("All Files");
                st_flt.pane.set_filter_exts(Vec::new());
            }
        });

        let w_c = window.clone();
        close_btn.connect_clicked(move |_| w_c.close());
        let w_c2 = window.clone();
        cancel_btn.connect_clicked(move |_| w_c2.close());

        let st_ok = st.clone();
        accept_btn.connect_clicked(move |_| st_ok.confirm());

        // Keyboard shortcuts: Esc cancel, Ctrl+H hidden, Ctrl+L pathbar
        let key_ctl = gtk4::EventControllerKey::new();
        let st_k = st.clone();
        key_ctl.connect_key_pressed(move |_, key, _, mods| {
            if key == gdk::Key::Escape {
                st_k.window.close();
                return gtk4::glib::Propagation::Stop;
            }
            if mods.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::h {
                st_k.pane.set_show_hidden(!st_k.pane.show_hidden());
                return gtk4::glib::Propagation::Stop;
            }
            if mods.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::l {
                st_k.path_entry.grab_focus();
                st_k.path_entry.select_region(0, -1);
                return gtk4::glib::Propagation::Stop;
            }
            gtk4::glib::Propagation::Proceed
        });
        window.add_controller(key_ctl);

        // Capture chosen path on close
        let st_close = st.clone();
        let res_out = res_clone.clone();
        window.connect_close_request(move |_| {
            *res_out.borrow_mut() = st_close.chosen.borrow().clone();
            gtk4::glib::Propagation::Proceed
        });

        st.navigate(start_canon, false);
        if opts.mode == PickerMode::SaveFile {
            gtk4::prelude::GtkWindowExt::set_focus(&window, Some(&save_entry));
        } else {
            gtk4::prelude::GtkWindowExt::set_focus(&window, Some(&pane.column_view));
        }
        window.present();
        let is_save = opts.mode == PickerMode::SaveFile;
        let se_f = save_entry.clone();
        let cv_f = pane.column_view.clone();
        gtk4::glib::idle_add_local_once(move || {
            if is_save {
                se_f.grab_focus();
            } else {
                cv_f.grab_focus();
            }
        });
    });

    app.run_with_args::<&str>(&[]);

    if let Some(p) = result.borrow().as_ref() {
        println!("{}", p.display());
        0
    } else {
        1
    }
}
