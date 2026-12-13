//! Native GTK4 File Manager window (`ferrite-files`) with tabs and Split View (`F3`).

use ferrite_ui::file_item::{DirStats, FileItem};
use ferrite_ui::file_ops::{
    create_folder, delete_paths_permanently, load_file_clipboard, open_file_item, open_terminal_in,
    paste_into, rename_path, save_file_clipboard, trash_paths, ClipAction,
};
use ferrite_ui::file_pane::{FilePane, FilePaneConfig, SelectionKind};
use ferrite_ui::places::PlacesSidebar;
use ferrite_ui::{
    append_well_kv, configure_window, format_size, free_space_bytes, make_close_button,
    make_tool_button, make_well,
};
use gtk4::gdk;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

struct TabState {
    dir: PathBuf,
    history: Vec<PathBuf>,
    hist_pos: usize,
}

impl TabState {
    fn new(dir: PathBuf) -> Self {
        let canon = fs::canonicalize(&dir).unwrap_or(dir);
        Self {
            dir: canon.clone(),
            history: vec![canon],
            hist_pos: 0,
        }
    }

    fn label(&self) -> String {
        if self.dir == Path::new("/") {
            "File System".into()
        } else {
            self.dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.dir.to_string_lossy().into_owned())
        }
    }
}

struct ToggleMenuItem {
    button: gtk4::Button,
    check_lbl: gtk4::Label,
    state: Rc<Cell<bool>>,
}

impl ToggleMenuItem {
    fn new(label: &str, shortcut: &str, initial: bool, on_toggle: impl Fn(bool) + 'static) -> Self {
        let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let check_lbl = gtk4::Label::new(Some("✓"));
        check_lbl.add_css_class(if initial {
            "ferrite-menu-check"
        } else {
            "ferrite-menu-check-off"
        });
        check_lbl.set_halign(gtk4::Align::Center);

        let l = gtk4::Label::new(Some(label));
        l.set_halign(gtk4::Align::Start);
        l.set_hexpand(true);

        h.append(&check_lbl);
        h.append(&l);
        if !shortcut.is_empty() {
            let s = gtk4::Label::new(Some(shortcut));
            s.add_css_class("ferrite-menu-shortcut");
            s.set_halign(gtk4::Align::End);
            h.append(&s);
        }

        let button = gtk4::Button::new();
        button.add_css_class("ferrite-menu-item");
        button.set_child(Some(&h));

        let state = Rc::new(Cell::new(initial));
        let st_c = state.clone();
        let chk_c = check_lbl.clone();
        button.connect_clicked(move |_| {
            let next = !st_c.get();
            st_c.set(next);
            apply_check_style(&chk_c, next);
            on_toggle(next);
        });

        Self {
            button,
            check_lbl,
            state,
        }
    }

    fn set_active(&self, v: bool) {
        self.state.set(v);
        apply_check_style(&self.check_lbl, v);
    }

    fn is_active(&self) -> bool {
        self.state.get()
    }
}

fn apply_check_style(lbl: &gtk4::Label, active: bool) {
    lbl.remove_css_class("ferrite-menu-check");
    lbl.remove_css_class("ferrite-menu-check-off");
    lbl.add_css_class(if active {
        "ferrite-menu-check"
    } else {
        "ferrite-menu-check-off"
    });
}

struct ManagerState {
    window: gtk4::ApplicationWindow,
    paned: gtk4::Paned,
    pane_left: Rc<FilePane>,
    pane_right: Rc<FilePane>,
    split_active: Cell<bool>,
    active_side: Cell<u8>, // 0 = left, 1 = right
    sidebar: Rc<PlacesSidebar>,
    path_entry: gtk4::Entry,
    back_btn: gtk4::Button,
    fwd_btn: gtk4::Button,
    up_btn: gtk4::Button,
    tab_bar: gtk4::Box,
    status_lbl: gtk4::Label,
    error_lbl: gtk4::Label,
    tabs: RefCell<Vec<TabState>>,
    active_tab: Cell<usize>,
    right_state: RefCell<TabState>,
    ctx_popover: RefCell<Option<gtk4::Popover>>,
}

impl ManagerState {
    fn active_pane(&self) -> &Rc<FilePane> {
        if self.split_active.get() && self.active_side.get() == 1 {
            &self.pane_right
        } else {
            &self.pane_left
        }
    }

    fn set_active_side(self: &Rc<Self>, side: u8) {
        let side = if self.split_active.get() { side } else { 0 };
        self.active_side.set(side);
        self.sync_pane_chrome();
    }

    fn sync_pane_chrome(self: &Rc<Self>) {
        let split = self.split_active.get();
        let side = self.active_side.get();
        self.pane_left.root.remove_css_class("ferrite-split-pane");
        self.pane_left.root.remove_css_class("ferrite-split-pane-active");
        self.pane_right.root.remove_css_class("ferrite-split-pane");
        self.pane_right.root.remove_css_class("ferrite-split-pane-active");
        if split {
            self.pane_left.root.add_css_class(if side == 0 {
                "ferrite-split-pane-active"
            } else {
                "ferrite-split-pane"
            });
            self.pane_right.root.add_css_class(if side == 1 {
                "ferrite-split-pane-active"
            } else {
                "ferrite-split-pane"
            });
        }

        let pane = self.active_pane();
        let dir = pane.current_dir();
        self.update_path_bar(&dir);
        self.sidebar.sync_selection(&dir);
        self.update_nav_buttons();
        let stats = pane.stats();
        let sel = pane.selected_items();
        self.update_status(&dir, &stats, &sel);
    }

    fn update_path_bar(&self, canon: &Path) {
        let mut disp = canon.to_string_lossy().into_owned();
        if !disp.ends_with('/') {
            disp.push('/');
        }
        self.path_entry.set_text(&disp);
        let home = std::env::var("HOME").unwrap_or_default();
        let entry_icon = if !home.is_empty() && canon == Path::new(&home) {
            "user-home-symbolic"
        } else if canon == Path::new("/") {
            "drive-harddisk-symbolic"
        } else if disp.contains("/ferrite-netfs/") {
            "folder-remote-symbolic"
        } else {
            "folder-symbolic"
        };
        self.path_entry
            .set_icon_from_icon_name(gtk4::EntryIconPosition::Primary, Some(entry_icon));

        let title = if canon == Path::new("/") {
            "File System — Files".to_string()
        } else {
            let n = canon
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or(disp);
            format!("{n} — Files")
        };
        self.window.set_title(Some(&title));
    }

    fn navigate_side(self: &Rc<Self>, side: u8, dir: PathBuf, push_hist: bool) {
        let canon = fs::canonicalize(&dir).unwrap_or(dir);
        if !canon.is_dir() {
            return;
        }
        self.clear_error();
        if side == 1 && self.split_active.get() {
            {
                let mut rs = self.right_state.borrow_mut();
                rs.dir = canon.clone();
                let hp = rs.hist_pos;
                if push_hist && rs.history.get(hp) != Some(&canon) {
                    rs.history.truncate(hp + 1);
                    rs.history.push(canon.clone());
                    rs.hist_pos = rs.history.len() - 1;
                }
            }
            self.pane_right.load_dir(&canon);
        } else {
            {
                let mut tabs = self.tabs.borrow_mut();
                let idx = self.active_tab.get();
                if let Some(tab) = tabs.get_mut(idx) {
                    tab.dir = canon.clone();
                    if push_hist && tab.history.get(tab.hist_pos) != Some(&canon) {
                        tab.history.truncate(tab.hist_pos + 1);
                        tab.history.push(canon.clone());
                        tab.hist_pos = tab.history.len() - 1;
                    }
                }
            }
            self.pane_left.load_dir(&canon);
            self.rebuild_tab_bar();
        }
        if side == self.active_side.get() || !self.split_active.get() {
            self.update_path_bar(&canon);
            self.sidebar.sync_selection(&canon);
            self.update_nav_buttons();
        }
    }

    fn navigate(self: &Rc<Self>, dir: PathBuf, push_hist: bool) {
        let side = if self.split_active.get() {
            self.active_side.get()
        } else {
            0
        };
        self.navigate_side(side, dir, push_hist);
    }

    fn set_split_view(self: &Rc<Self>, enable: bool) {
        if self.split_active.get() == enable {
            return;
        }
        self.split_active.set(enable);
        if enable {
            let cur = self.pane_left.current_dir();
            *self.right_state.borrow_mut() = TabState::new(cur.clone());
            self.pane_right.set_show_hidden(self.pane_left.show_hidden());
            self.pane_right.load_dir(&cur);
            self.pane_right.root.set_visible(true);
            let half = (self.paned.width() / 2).max(360);
            self.paned.set_position(half);
            self.active_side.set(1);
            self.sync_pane_chrome();
            self.pane_right.column_view.grab_focus();
        } else {
            self.pane_right.root.set_visible(false);
            self.active_side.set(0);
            self.sync_pane_chrome();
            self.pane_left.column_view.grab_focus();
        }
    }

    fn go_back(self: &Rc<Self>) {
        let side = if self.split_active.get() {
            self.active_side.get()
        } else {
            0
        };
        let target = if side == 1 {
            let mut rs = self.right_state.borrow_mut();
            if rs.hist_pos > 0 {
                rs.hist_pos -= 1;
                Some(rs.history[rs.hist_pos].clone())
            } else {
                None
            }
        } else {
            let mut tabs = self.tabs.borrow_mut();
            let idx = self.active_tab.get();
            tabs.get_mut(idx).and_then(|t| {
                if t.hist_pos > 0 {
                    t.hist_pos -= 1;
                    Some(t.history[t.hist_pos].clone())
                } else {
                    None
                }
            })
        };
        if let Some(dir) = target {
            self.navigate_side(side, dir, false);
        }
    }

    fn go_forward(self: &Rc<Self>) {
        let side = if self.split_active.get() {
            self.active_side.get()
        } else {
            0
        };
        let target = if side == 1 {
            let mut rs = self.right_state.borrow_mut();
            if rs.hist_pos + 1 < rs.history.len() {
                rs.hist_pos += 1;
                Some(rs.history[rs.hist_pos].clone())
            } else {
                None
            }
        } else {
            let mut tabs = self.tabs.borrow_mut();
            let idx = self.active_tab.get();
            tabs.get_mut(idx).and_then(|t| {
                if t.hist_pos + 1 < t.history.len() {
                    t.hist_pos += 1;
                    Some(t.history[t.hist_pos].clone())
                } else {
                    None
                }
            })
        };
        if let Some(dir) = target {
            self.navigate_side(side, dir, false);
        }
    }

    fn go_up(self: &Rc<Self>) {
        if let Some(parent) = self.active_pane().current_dir().parent().map(PathBuf::from) {
            self.navigate(parent, true);
        }
    }

    fn open_new_tab(self: &Rc<Self>, dir: PathBuf) {
        let new_idx = {
            let mut tabs = self.tabs.borrow_mut();
            tabs.push(TabState::new(dir.clone()));
            tabs.len() - 1
        };
        self.active_tab.set(new_idx);
        self.active_side.set(0);
        self.navigate_side(0, dir, false);
        self.sync_pane_chrome();
    }

    fn switch_tab(self: &Rc<Self>, idx: usize) {
        let dir = {
            let tabs = self.tabs.borrow();
            tabs.get(idx).map(|t| t.dir.clone())
        };
        if let Some(d) = dir {
            self.active_tab.set(idx);
            self.active_side.set(0);
            self.navigate_side(0, d, false);
            self.sync_pane_chrome();
        }
    }

    fn close_tab(self: &Rc<Self>, idx: usize) {
        let remaining = {
            let mut tabs = self.tabs.borrow_mut();
            if tabs.len() <= 1 {
                self.window.close();
                return;
            }
            if idx < tabs.len() {
                tabs.remove(idx);
            }
            tabs.len()
        };
        let next_idx = self.active_tab.get().min(remaining - 1);
        self.switch_tab(next_idx);
    }

    fn rebuild_tab_bar(self: &Rc<Self>) {
        while let Some(ch) = self.tab_bar.first_child() {
            self.tab_bar.remove(&ch);
        }
        let tabs = self.tabs.borrow();
        if tabs.len() <= 1 {
            self.tab_bar.set_visible(false);
            return;
        }
        self.tab_bar.set_visible(true);
        let active = self.active_tab.get();
        for (i, tab) in tabs.iter().enumerate() {
            let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            b.set_valign(gtk4::Align::Center);
            let lbl = gtk4::Label::new(Some(&tab.label()));
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            lbl.set_max_width_chars(20);

            let close_t = gtk4::Button::from_icon_name("window-close-symbolic");
            close_t.add_css_class("ferrite-tab-close");
            close_t.set_valign(gtk4::Align::Center);
            close_t.set_focusable(false);
            let st_cl = self.clone();
            close_t.connect_clicked(move |_| st_cl.close_tab(i));

            b.append(&lbl);
            b.append(&close_t);

            let btn = gtk4::Button::new();
            btn.set_child(Some(&b));
            btn.add_css_class("ferrite-tab");
            if i == active {
                btn.add_css_class("ferrite-tab-active");
            }
            btn.set_focusable(false);
            let st_sw = self.clone();
            btn.connect_clicked(move |_| st_sw.switch_tab(i));
            self.tab_bar.append(&btn);
        }
    }

    fn update_nav_buttons(&self) {
        if self.split_active.get() && self.active_side.get() == 1 {
            let rs = self.right_state.borrow();
            self.back_btn.set_sensitive(rs.hist_pos > 0);
            self.fwd_btn.set_sensitive(rs.hist_pos + 1 < rs.history.len());
            self.up_btn.set_sensitive(rs.dir.parent().is_some());
        } else {
            let tabs = self.tabs.borrow();
            let idx = self.active_tab.get();
            if let Some(t) = tabs.get(idx) {
                self.back_btn.set_sensitive(t.hist_pos > 0);
                self.fwd_btn.set_sensitive(t.hist_pos + 1 < t.history.len());
                self.up_btn.set_sensitive(t.dir.parent().is_some());
            }
        }
    }

    fn update_status(&self, dir: &Path, stats: &DirStats, sel: &[FileItem]) {
        let mut parts = Vec::new();
        if !sel.is_empty() {
            let sel_bytes: u64 = sel.iter().filter(|x| !x.is_dir()).map(|x| x.size()).sum();
            let sel_txt = if sel.len() == 1 {
                if sel[0].is_dir() {
                    format!("1 folder selected ({})", sel[0].display_name())
                } else {
                    format!("1 item selected ({})", format_size(sel_bytes))
                }
            } else if sel_bytes > 0 {
                format!("{} items selected ({})", sel.len(), format_size(sel_bytes))
            } else {
                format!("{} items selected", sel.len())
            };
            parts.push(sel_txt);
        } else {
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
            if parts.is_empty() {
                parts.push("Empty folder".into());
            }
        }
        if let Some(free) = free_space_bytes(dir) {
            parts.push(format!("Free space: {}", format_size(free)));
        }
        self.status_lbl.set_text(&parts.join("  |  "));
    }

    fn show_error(&self, msg: &str) {
        self.error_lbl.set_text(msg);
        self.error_lbl.set_visible(true);
    }

    fn clear_error(&self) {
        self.error_lbl.set_visible(false);
    }

    fn reload_panes(&self) {
        self.pane_left.reload();
        if self.split_active.get() {
            self.pane_right.reload();
        }
    }

    fn action_copy_or_cut(&self, action: ClipAction) {
        let sel = self.active_pane().selected_items();
        if sel.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = sel.iter().map(|i| i.path()).collect();
        save_file_clipboard(action, &paths);
        if let Some(disp) = gdk::Display::default() {
            let joined = paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("\n");
            disp.clipboard().set_text(&joined);
        }
    }

    fn action_copy_paths(&self) {
        let pane = self.active_pane();
        let sel = pane.selected_items();
        let paths: Vec<String> = if sel.is_empty() {
            vec![pane.current_dir().to_string_lossy().into_owned()]
        } else {
            sel.iter()
                .map(|i| i.path().to_string_lossy().into_owned())
                .collect()
        };
        if let Some(disp) = gdk::Display::default() {
            disp.clipboard().set_text(&paths.join("\n"));
        }
    }

    fn action_paste(self: &Rc<Self>) {
        let Some(clip) = load_file_clipboard() else {
            return;
        };
        let dest = self.active_pane().current_dir();
        match paste_into(&clip, &dest) {
            Ok(_) => {
                self.clear_error();
                self.reload_panes();
            }
            Err(e) => self.show_error(&e),
        }
    }

    fn action_trash(self: &Rc<Self>) {
        let sel = self.active_pane().selected_items();
        if sel.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = sel.iter().map(|i| i.path()).collect();
        match trash_paths(&paths) {
            Ok(_) => {
                self.clear_error();
                self.reload_panes();
            }
            Err(e) => self.show_error(&e),
        }
    }

    fn action_delete_permanent_dialog(self: &Rc<Self>) {
        let sel = self.active_pane().selected_items();
        if sel.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = sel.iter().map(|i| i.path()).collect();
        let dlg = gtk4::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .decorated(false)
            .default_width(380)
            .title("Delete Permanently")
            .build();

        let v = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        v.set_margin_top(20);
        v.set_margin_bottom(18);
        v.set_margin_start(20);
        v.set_margin_end(20);

        let title = gtk4::Label::new(Some("Delete permanently?"));
        title.add_css_class("sh-page-title");
        title.set_halign(gtk4::Align::Start);

        let desc_txt = if paths.len() == 1 {
            format!(
                "“{}” will be permanently removed and cannot be undone.",
                sel[0].display_name()
            )
        } else {
            format!(
                "{} selected items will be permanently removed and cannot be undone.",
                paths.len()
            )
        };
        let desc = gtk4::Label::new(Some(&desc_txt));
        desc.add_css_class("sh-page-sub");
        desc.set_halign(gtk4::Align::Start);
        desc.set_wrap(true);

        let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        btns.set_halign(gtk4::Align::End);
        let cancel = gtk4::Button::with_label("Cancel");
        let del = gtk4::Button::with_label("Delete");
        del.add_css_class("destructive-action");
        btns.append(&cancel);
        btns.append(&del);

        v.append(&title);
        v.append(&desc);
        v.append(&btns);
        dlg.set_child(Some(&v));

        let d1 = dlg.clone();
        cancel.connect_clicked(move |_| d1.close());
        let d2 = dlg.clone();
        let st = self.clone();
        del.connect_clicked(move |_| {
            match delete_paths_permanently(&paths) {
                Ok(_) => {
                    st.clear_error();
                    st.reload_panes();
                }
                Err(e) => st.show_error(&e),
            }
            d2.close();
        });
        dlg.present();
    }

    fn action_new_folder_dialog(self: &Rc<Self>) {
        let dir = self.active_pane().current_dir();
        let st = self.clone();
        show_text_prompt(
            &self.window,
            "New Folder",
            "Folder name",
            "",
            "Create",
            move |name| match create_folder(&dir, &name) {
                Ok(_) => {
                    st.clear_error();
                    st.reload_panes();
                }
                Err(e) => st.show_error(&e),
            },
        );
    }

    fn action_rename_dialog(self: &Rc<Self>) {
        let sel = self.active_pane().selected_items();
        if sel.len() != 1 {
            return;
        }
        let src = sel[0].path();
        let orig = sel[0].name();
        let st = self.clone();
        show_text_prompt(
            &self.window,
            "Rename",
            "New name",
            &orig,
            "Rename",
            move |new_name| match rename_path(&src, &new_name) {
                Ok(_) => {
                    st.clear_error();
                    st.reload_panes();
                }
                Err(e) => st.show_error(&e),
            },
        );
    }

    fn action_properties_dialog(&self) {
        let pane = self.active_pane();
        let sel = pane.selected_items();
        let target = if sel.len() == 1 {
            sel[0].path()
        } else {
            pane.current_dir()
        };
        let Ok(lmeta) = fs::symlink_metadata(&target) else {
            return;
        };
        let meta = fs::metadata(&target).unwrap_or_else(|_| lmeta.clone());
        let name = target
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| target.to_string_lossy().into_owned());

        let dlg = gtk4::Window::builder()
            .transient_for(&self.window)
            .modal(true)
            .decorated(false)
            .default_width(420)
            .title(&format!("{name} — Properties"))
            .build();

        let v = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
        v.set_margin_top(18);
        v.set_margin_bottom(18);
        v.set_margin_start(20);
        v.set_margin_end(20);

        let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let t = gtk4::Label::new(Some(&name));
        t.add_css_class("sh-page-title");
        t.set_halign(gtk4::Align::Start);
        t.set_hexpand(true);
        t.set_ellipsize(pango::EllipsizeMode::Middle);
        let close = make_close_button();
        let d_cl = dlg.clone();
        close.connect_clicked(move |_| d_cl.close());
        hdr.append(&t);
        hdr.append(&close);
        v.append(&hdr);

        let well = make_well();
        let kind = if lmeta.file_type().is_symlink() {
            "Symbolic link"
        } else if meta.is_dir() {
            "Folder"
        } else {
            "File"
        };
        append_well_kv(&well, "Kind", kind, false);
        append_well_kv(&well, "Location", &target.to_string_lossy(), true);
        if !meta.is_dir() {
            append_well_kv(
                &well,
                "Size",
                &format!("{} ({} bytes)", format_size(meta.len()), meta.len()),
                true,
            );
        }
        if lmeta.file_type().is_symlink() {
            if let Ok(link) = fs::read_link(&target) {
                append_well_kv(&well, "Target", &link.to_string_lossy(), true);
            }
        }
        let mode = meta.permissions().mode() & 0o7777;
        append_well_kv(&well, "Permissions", &format!("{mode:04o}"), true);
        v.append(&well);

        let ok_btn = gtk4::Button::with_label("Done");
        ok_btn.add_css_class("suggested-action");
        ok_btn.set_halign(gtk4::Align::End);
        let d_ok = dlg.clone();
        ok_btn.connect_clicked(move |_| d_ok.close());
        v.append(&ok_btn);

        dlg.set_child(Some(&v));
        dlg.present();
    }

    fn show_context_menu(self: &Rc<Self>, side: u8, x: f64, y: f64) {
        self.set_active_side(side);
        if let Some(old) = self.ctx_popover.borrow_mut().take() {
            old.unparent();
        }
        let pane = self.active_pane();
        let sel = pane.selected_items();
        let has_sel = !sel.is_empty();
        let single_dir = sel.len() == 1 && sel[0].is_dir();
        let has_clip = load_file_clipboard().is_some();

        let pop = gtk4::Popover::new();
        pop.set_parent(&pane.column_view);
        pop.set_has_arrow(false);
        pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));

        let menu = gtk4::Box::new(gtk4::Orientation::Vertical, 2);

        if has_sel {
            let st = self.clone();
            let p = pop.clone();
            let sel_open = sel.clone();
            menu.append(&make_menu_row("Open", "Enter", move || {
                p.popdown();
                if sel_open.len() == 1 && sel_open[0].is_dir() {
                    st.navigate(sel_open[0].path(), true);
                } else {
                    for it in &sel_open {
                        if !it.is_dir() {
                            open_file_item(it);
                        }
                    }
                }
            }));
        }
        if single_dir {
            let st = self.clone();
            let p = pop.clone();
            let dir = sel[0].path();
            menu.append(&make_menu_row("Open in New Tab", "", move || {
                p.popdown();
                st.open_new_tab(dir.clone());
            }));
        }

        let term_dir = if single_dir {
            sel[0].path()
        } else {
            pane.current_dir()
        };
        let p_term = pop.clone();
        menu.append(&make_menu_row("Open Terminal Here", "", move || {
            p_term.popdown();
            open_terminal_in(&term_dir);
        }));

        menu.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        if has_sel {
            let st = self.clone();
            let p = pop.clone();
            menu.append(&make_menu_row("Cut", "Ctrl+X", move || {
                p.popdown();
                st.action_copy_or_cut(ClipAction::Cut);
            }));
            let st = self.clone();
            let p = pop.clone();
            menu.append(&make_menu_row("Copy", "Ctrl+C", move || {
                p.popdown();
                st.action_copy_or_cut(ClipAction::Copy);
            }));
        }
        if has_clip {
            let st = self.clone();
            let p = pop.clone();
            menu.append(&make_menu_row("Paste", "Ctrl+V", move || {
                p.popdown();
                st.action_paste();
            }));
        }
        let st_cp = self.clone();
        let p_cp = pop.clone();
        menu.append(&make_menu_row("Copy Path", "Ctrl+Shift+C", move || {
            p_cp.popdown();
            st_cp.action_copy_paths();
        }));

        menu.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

        if sel.len() == 1 {
            let st = self.clone();
            let p = pop.clone();
            menu.append(&make_menu_row("Rename…", "F2", move || {
                p.popdown();
                st.action_rename_dialog();
            }));
        }
        let st_nf = self.clone();
        let p_nf = pop.clone();
        menu.append(&make_menu_row("New Folder…", "Ctrl+Shift+N", move || {
            p_nf.popdown();
            st_nf.action_new_folder_dialog();
        }));

        if has_sel {
            menu.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
            let st = self.clone();
            let p = pop.clone();
            menu.append(&make_menu_row("Move to Trash", "Del", move || {
                p.popdown();
                st.action_trash();
            }));
            let st = self.clone();
            let p = pop.clone();
            menu.append(&make_menu_row("Delete Permanently…", "Shift+Del", move || {
                p.popdown();
                st.action_delete_permanent_dialog();
            }));
        }

        menu.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        let st_pr = self.clone();
        let p_pr = pop.clone();
        menu.append(&make_menu_row("Properties…", "Alt+Enter", move || {
            p_pr.popdown();
            st_pr.action_properties_dialog();
        }));

        pop.set_child(Some(&menu));
        *self.ctx_popover.borrow_mut() = Some(pop.clone());
        pop.popup();
    }
}

fn make_menu_row(label: &str, shortcut: &str, on_click: impl Fn() + 'static) -> gtk4::Button {
    let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    let l = gtk4::Label::new(Some(label));
    l.set_halign(gtk4::Align::Start);
    l.set_hexpand(true);
    h.append(&l);
    if !shortcut.is_empty() {
        let s = gtk4::Label::new(Some(shortcut));
        s.add_css_class("ferrite-menu-shortcut");
        s.set_halign(gtk4::Align::End);
        h.append(&s);
    }
    let btn = gtk4::Button::new();
    btn.add_css_class("ferrite-menu-item");
    btn.set_child(Some(&h));
    btn.connect_clicked(move |_| on_click());
    btn
}

fn show_text_prompt(
    parent: &gtk4::ApplicationWindow,
    title: &str,
    placeholder: &str,
    initial: &str,
    accept_label: &str,
    on_submit: impl Fn(String) + 'static,
) {
    let dlg = gtk4::Window::builder()
        .transient_for(parent)
        .modal(true)
        .decorated(false)
        .default_width(380)
        .title(title)
        .build();

    let v = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    v.set_margin_top(18);
    v.set_margin_bottom(18);
    v.set_margin_start(20);
    v.set_margin_end(20);

    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("sh-page-title");
    lbl.set_halign(gtk4::Align::Start);

    let entry = gtk4::Entry::new();
    entry.set_placeholder_text(Some(placeholder));
    entry.set_text(initial);

    let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btns.set_halign(gtk4::Align::End);
    let cancel = gtk4::Button::with_label("Cancel");
    let ok = gtk4::Button::with_label(accept_label);
    ok.add_css_class("suggested-action");
    btns.append(&cancel);
    btns.append(&ok);

    v.append(&lbl);
    v.append(&entry);
    v.append(&btns);
    dlg.set_child(Some(&v));

    let d1 = dlg.clone();
    cancel.connect_clicked(move |_| d1.close());

    let submit = Rc::new(on_submit);
    let d2 = dlg.clone();
    let e2 = entry.clone();
    let s2 = submit.clone();
    ok.connect_clicked(move |_| {
        let txt = e2.text().to_string();
        d2.close();
        s2(txt);
    });
    let d3 = dlg.clone();
    let s3 = submit;
    entry.connect_activate(move |e| {
        let txt = e.text().to_string();
        d3.close();
        s3(txt);
    });

    let key = gtk4::EventControllerKey::new();
    let d4 = dlg.clone();
    key.connect_key_pressed(move |_, k, _, _| {
        if k == gdk::Key::Escape {
            d4.close();
            return gtk4::glib::Propagation::Stop;
        }
        gtk4::glib::Propagation::Proceed
    });
    dlg.add_controller(key);

    dlg.present();
    entry.grab_focus();
    if let Some(dot) = initial.rfind('.') {
        if dot > 0 {
            entry.select_region(0, dot as i32);
        } else {
            entry.select_region(0, -1);
        }
    } else {
        entry.select_region(0, -1);
    }
}

pub fn build_window(app: &gtk4::Application, start_dir: PathBuf) {
    let window = gtk4::ApplicationWindow::new(app);
    configure_window(&window, "Files", 980, 640);

    let root_v = gtk4::Box::new(gtk4::Orientation::Vertical, 0);

    // ---- Topbar (WindowHandle drag + nav + compact pathbar + menu + close) ----
    let handle = gtk4::WindowHandle::new();
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    top.add_css_class("ferrite-topbar");

    let back_btn = make_tool_button("go-previous-symbolic", "Back (Alt+Left)");
    let fwd_btn = make_tool_button("go-next-symbolic", "Forward (Alt+Right)");
    let up_btn = make_tool_button("go-up-symbolic", "Parent Folder (Alt+Up)");
    let home_btn = make_tool_button("go-home-symbolic", "Home");

    let path_entry = gtk4::Entry::new();
    path_entry.add_css_class("ferrite-path-entry");
    path_entry.set_hexpand(true);
    path_entry.set_valign(gtk4::Align::Center);
    path_entry.set_margin_start(8);
    path_entry.set_margin_end(8);

    let menu_btn = gtk4::MenuButton::new();
    menu_btn.set_icon_name("open-menu-symbolic");
    menu_btn.add_css_class("ferrite-menu-btn");
    menu_btn.set_tooltip_text(Some("Menu"));
    menu_btn.set_focusable(false);

    let close_btn = make_close_button();

    top.append(&back_btn);
    top.append(&fwd_btn);
    top.append(&up_btn);
    top.append(&home_btn);
    top.append(&path_entry);
    top.append(&menu_btn);
    top.append(&close_btn);
    handle.set_child(Some(&top));
    root_v.append(&handle);

    // ---- Tab Strip (auto-hidden when 1 tab) ----
    let tab_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    tab_bar.add_css_class("ferrite-tabbar");
    tab_bar.set_visible(false);
    root_v.append(&tab_bar);

    // ---- Main Body: Places Sidebar + Split-capable FilePane ----
    let body = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    body.set_hexpand(true);
    body.set_vexpand(true);

    let pane_left = FilePane::new(FilePaneConfig {
        selection: SelectionKind::Multiple,
        show_image_preview: false,
        folders_first: true,
        show_hidden: false,
        filter_exts: Vec::new(),
    });
    let pane_right = FilePane::new(FilePaneConfig {
        selection: SelectionKind::Multiple,
        show_image_preview: false,
        folders_first: true,
        show_hidden: false,
        filter_exts: Vec::new(),
    });
    pane_right.root.set_visible(false);

    let paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
    paned.add_css_class("ferrite-split");
    paned.set_hexpand(true);
    paned.set_vexpand(true);
    paned.set_start_child(Some(&pane_left.root));
    paned.set_end_child(Some(&pane_right.root));
    paned.set_resize_start_child(true);
    paned.set_resize_end_child(true);
    paned.set_shrink_start_child(false);
    paned.set_shrink_end_child(false);

    let state_slot: Rc<RefCell<Option<Rc<ManagerState>>>> = Rc::new(RefCell::new(None));
    let slot_sb = state_slot.clone();
    let sidebar = Rc::new(PlacesSidebar::new(move |dir| {
        if let Some(st) = slot_sb.borrow().as_ref() {
            st.navigate(dir, true);
        }
    }));

    body.append(&sidebar.root);
    body.append(&paned);
    root_v.append(&body);

    // ---- Statusbar ----
    let statusbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    statusbar.add_css_class("ferrite-statusbar");
    let status_lbl = gtk4::Label::new(None);
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_hexpand(true);
    let error_lbl = gtk4::Label::new(None);
    error_lbl.add_css_class("sh-pill");
    error_lbl.add_css_class("sh-pill-err");
    error_lbl.set_visible(false);
    statusbar.append(&status_lbl);
    statusbar.append(&error_lbl);
    root_v.append(&statusbar);

    window.set_child(Some(&root_v));

    let st = Rc::new(ManagerState {
        window: window.clone(),
        paned: paned.clone(),
        pane_left: pane_left.clone(),
        pane_right: pane_right.clone(),
        split_active: Cell::new(false),
        active_side: Cell::new(0),
        sidebar: sidebar.clone(),
        path_entry: path_entry.clone(),
        back_btn: back_btn.clone(),
        fwd_btn: fwd_btn.clone(),
        up_btn: up_btn.clone(),
        tab_bar: tab_bar.clone(),
        status_lbl: status_lbl.clone(),
        error_lbl: error_lbl.clone(),
        tabs: RefCell::new(vec![TabState::new(start_dir.clone())]),
        active_tab: Cell::new(0),
        right_state: RefCell::new(TabState::new(start_dir.clone())),
        ctx_popover: RefCell::new(None),
    });
    *state_slot.borrow_mut() = Some(st.clone());

    // ---- Overflow Popover Menu ----
    let menu_pop = gtk4::Popover::new();
    let mbox = gtk4::Box::new(gtk4::Orientation::Vertical, 2);

    let st_m1 = st.clone();
    let mp1 = menu_pop.clone();
    mbox.append(&make_menu_row("New Tab", "Ctrl+T", move || {
        mp1.popdown();
        let d = st_m1.active_pane().current_dir();
        st_m1.open_new_tab(d);
    }));
    let st_m2 = st.clone();
    let mp2 = menu_pop.clone();
    mbox.append(&make_menu_row("New Folder…", "Ctrl+Shift+N", move || {
        mp2.popdown();
        st_m2.action_new_folder_dialog();
    }));
    let st_m3 = st.clone();
    let mp3 = menu_pop.clone();
    mbox.append(&make_menu_row("Open Terminal Here", "", move || {
        mp3.popdown();
        open_terminal_in(&st_m3.active_pane().current_dir());
    }));

    mbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));

    let st_sp = st.clone();
    let mp_sp = menu_pop.clone();
    let split_toggle = Rc::new(ToggleMenuItem::new("Split View", "F3", false, move |on| {
        mp_sp.popdown();
        st_sp.set_split_view(on);
    }));
    mbox.append(&split_toggle.button);

    let st_pv = st.clone();
    let mp_pv = menu_pop.clone();
    let preview_toggle = Rc::new(ToggleMenuItem::new("Image Preview", "Ctrl+P", false, move |on| {
        mp_pv.popdown();
        st_pv.pane_left.set_show_preview(on);
        st_pv.pane_right.set_show_preview(on);
    }));
    mbox.append(&preview_toggle.button);

    let st_hd = st.clone();
    let mp_hd = menu_pop.clone();
    let hidden_toggle = Rc::new(ToggleMenuItem::new("Show Hidden Files", "Ctrl+H", false, move |on| {
        mp_hd.popdown();
        st_hd.pane_left.set_show_hidden(on);
        st_hd.pane_right.set_show_hidden(on);
    }));
    mbox.append(&hidden_toggle.button);

    mbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    let st_ref = st.clone();
    let mp_ref = menu_pop.clone();
    mbox.append(&make_menu_row("Refresh", "F5", move || {
        mp_ref.popdown();
        st_ref.sidebar.rebuild();
        st_ref.sidebar.sync_selection(&st_ref.active_pane().current_dir());
        st_ref.reload_panes();
    }));

    menu_pop.set_child(Some(&mbox));
    menu_btn.set_popover(Some(&menu_pop));

    // ---- Wire Callbacks for Left & Right Panes ----
    for (side, pane) in [(0u8, &pane_left), (1u8, &pane_right)] {
        let st_act = st.clone();
        pane.set_on_activate(move |item: FileItem| {
            st_act.set_active_side(side);
            if item.is_dir() {
                st_act.navigate_side(side, item.path(), true);
            } else {
                open_file_item(&item);
            }
        });

        let st_sel = st.clone();
        pane.set_on_selection_changed(move |sel| {
            if st_sel.active_side.get() == side || !st_sel.split_active.get() {
                let p = if side == 1 { &st_sel.pane_right } else { &st_sel.pane_left };
                st_sel.update_status(&p.current_dir(), &p.stats(), sel);
            }
        });

        let st_load = st.clone();
        pane.set_on_loaded(move |dir, stats| {
            if st_load.active_side.get() == side || !st_load.split_active.get() {
                let p = if side == 1 { &st_load.pane_right } else { &st_load.pane_left };
                let sel = p.selected_items();
                st_load.update_status(dir, stats, &sel);
            }
        });

        // Clicking either pane activates it in Split View
        let lclick = gtk4::GestureClick::new();
        lclick.set_button(1);
        let st_lc = st.clone();
        lclick.connect_pressed(move |_, _, _, _| {
            if st_lc.split_active.get() && st_lc.active_side.get() != side {
                st_lc.set_active_side(side);
            }
        });
        pane.column_view.add_controller(lclick);

        // Right-click context menu
        let rclick = gtk4::GestureClick::new();
        rclick.set_button(3);
        let st_rc = st.clone();
        rclick.connect_pressed(move |_, _, x, y| {
            st_rc.show_context_menu(side, x, y);
        });
        pane.column_view.add_controller(rclick);
    }

    // Mouse Back / Forward side buttons (buttons 8 & 9)
    let side_click = gtk4::GestureClick::new();
    side_click.set_button(0);
    let st_sc = st.clone();
    side_click.connect_pressed(move |g, _, _, _| match g.current_button() {
        8 => st_sc.go_back(),
        9 => st_sc.go_forward(),
        _ => {}
    });
    window.add_controller(side_click);

    // ---- Toolbar Signals ----
    let st_b = st.clone();
    back_btn.connect_clicked(move |_| st_b.go_back());
    let st_f = st.clone();
    fwd_btn.connect_clicked(move |_| st_f.go_forward());
    let st_u = st.clone();
    up_btn.connect_clicked(move |_| st_u.go_up());
    let st_h = st.clone();
    home_btn.connect_clicked(move |_| {
        let h = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()));
        st_h.navigate(h, true);
    });

    let st_path = st.clone();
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
            st_path.navigate(expanded, true);
            st_path.active_pane().column_view.grab_focus();
        } else {
            st_path.show_error("Folder does not exist");
        }
    });

    let w_cl = window.clone();
    close_btn.connect_clicked(move |_| w_cl.close());

    // ---- Keyboard Shortcuts ----
    let key_ctl = gtk4::EventControllerKey::new();
    let st_k = st.clone();
    let split_k = split_toggle.clone();
    let pv_k = preview_toggle.clone();
    let hid_k = hidden_toggle.clone();
    key_ctl.connect_key_pressed(move |_, key, _, mods| {
        let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        let alt = mods.contains(gdk::ModifierType::ALT_MASK);
        let editing_path = st_k.path_entry.has_focus();

        if ctrl && key == gdk::Key::l {
            st_k.path_entry.grab_focus();
            st_k.path_entry.select_region(0, -1);
            return gtk4::glib::Propagation::Stop;
        }
        if key == gdk::Key::Escape && editing_path {
            st_k.update_path_bar(&st_k.active_pane().current_dir());
            st_k.active_pane().column_view.grab_focus();
            return gtk4::glib::Propagation::Stop;
        }
        if editing_path {
            return gtk4::glib::Propagation::Proceed;
        }

        if ctrl && key == gdk::Key::q {
            st_k.window.close();
            return gtk4::glib::Propagation::Stop;
        }
        if key == gdk::Key::F3 {
            let next = !split_k.is_active();
            split_k.set_active(next);
            st_k.set_split_view(next);
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && key == gdk::Key::p {
            let next = !pv_k.is_active();
            pv_k.set_active(next);
            st_k.pane_left.set_show_preview(next);
            st_k.pane_right.set_show_preview(next);
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && key == gdk::Key::t {
            let d = st_k.active_pane().current_dir();
            st_k.open_new_tab(d);
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && key == gdk::Key::w {
            st_k.close_tab(st_k.active_tab.get());
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && key == gdk::Key::h {
            let next = !hid_k.is_active();
            hid_k.set_active(next);
            st_k.pane_left.set_show_hidden(next);
            st_k.pane_right.set_show_hidden(next);
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && key == gdk::Key::a {
            st_k.active_pane().select_all();
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && shift && (key == gdk::Key::C || key == gdk::Key::c) {
            st_k.action_copy_paths();
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && shift && (key == gdk::Key::N || key == gdk::Key::n) {
            st_k.action_new_folder_dialog();
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && key == gdk::Key::c {
            st_k.action_copy_or_cut(ClipAction::Copy);
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && key == gdk::Key::x {
            st_k.action_copy_or_cut(ClipAction::Cut);
            return gtk4::glib::Propagation::Stop;
        }
        if ctrl && key == gdk::Key::v {
            st_k.action_paste();
            return gtk4::glib::Propagation::Stop;
        }
        if key == gdk::Key::F5 || (ctrl && key == gdk::Key::r) {
            st_k.sidebar.rebuild();
            st_k.sidebar.sync_selection(&st_k.active_pane().current_dir());
            st_k.reload_panes();
            return gtk4::glib::Propagation::Stop;
        }
        if key == gdk::Key::F2 {
            st_k.action_rename_dialog();
            return gtk4::glib::Propagation::Stop;
        }
        if key == gdk::Key::Delete {
            if shift {
                st_k.action_delete_permanent_dialog();
            } else {
                st_k.action_trash();
            }
            return gtk4::glib::Propagation::Stop;
        }
        if alt && key == gdk::Key::Return {
            st_k.action_properties_dialog();
            return gtk4::glib::Propagation::Stop;
        }
        if alt && key == gdk::Key::Left {
            st_k.go_back();
            return gtk4::glib::Propagation::Stop;
        }
        if alt && key == gdk::Key::Right {
            st_k.go_forward();
            return gtk4::glib::Propagation::Stop;
        }
        if (alt && key == gdk::Key::Up) || key == gdk::Key::BackSpace {
            st_k.go_up();
            return gtk4::glib::Propagation::Stop;
        }
        gtk4::glib::Propagation::Proceed
    });
    window.add_controller(key_ctl);

    st.navigate_side(0, start_dir, false);
    gtk4::prelude::GtkWindowExt::set_focus(&window, Some(&pane_left.column_view));
    window.present();
    let cv_focus = pane_left.column_view.clone();
    gtk4::glib::idle_add_local_once(move || {
        cv_focus.grab_focus();
    });
}
