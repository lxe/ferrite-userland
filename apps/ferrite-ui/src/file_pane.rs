//! High-performance virtualized GTK4 `FilePane` built on `GtkColumnView` + `GioListStore`
//! + `GtkSortListModel` (native `GtkSectionModel` Finder Date Groups!) + optional Image Preview.

use crate::file_item::{is_image_path, scan_directory, DirStats, FileItem};
use crate::format_size;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    Single,
    Multiple,
}

pub struct FilePaneConfig {
    pub selection: SelectionKind,
    pub show_image_preview: bool,
    pub folders_first: bool,
    pub show_hidden: bool,
    pub filter_exts: Vec<String>,
}

impl Default for FilePaneConfig {
    fn default() -> Self {
        Self {
            selection: SelectionKind::Multiple,
            show_image_preview: false,
            folders_first: true,
            show_hidden: false,
            filter_exts: Vec::new(),
        }
    }
}

pub struct FilePane {
    pub root: gtk4::Box,
    pub column_view: gtk4::ColumnView,
    store: gio::ListStore,
    sort_model: gtk4::SortListModel,
    selection_model: gtk4::SelectionModel,
    date_col: gtk4::ColumnViewColumn,
    header_factory: gtk4::SignalListItemFactory,
    preview_pane: gtk4::Box,
    preview_picture: gtk4::Picture,
    preview_title: gtk4::Label,
    preview_meta: gtk4::Label,
    empty_label: gtk4::Label,
    stack: gtk4::Stack,
    current_dir: Rc<RefCell<PathBuf>>,
    show_hidden: Rc<Cell<bool>>,
    folders_first: Rc<Cell<bool>>,
    filter_exts: Rc<RefCell<Vec<String>>>,
    show_preview: Rc<Cell<bool>>,
    stats: Rc<RefCell<DirStats>>,
    monitor: Rc<RefCell<Option<gio::FileMonitor>>>,
    reload_pending: Rc<Cell<bool>>,
    on_selection_cb: Rc<RefCell<Option<Box<dyn Fn(&[FileItem])>>>>,
    on_loaded_cb: Rc<RefCell<Option<Box<dyn Fn(&Path, &DirStats)>>>>,
}

impl FilePane {
    pub fn new(cfg: FilePaneConfig) -> Rc<Self> {
        let store = gio::ListStore::new::<FileItem>();
        let folders_first = Rc::new(Cell::new(cfg.folders_first));
        let show_hidden = Rc::new(Cell::new(cfg.show_hidden));
        let filter_exts = Rc::new(RefCell::new(cfg.filter_exts));
        let show_preview = Rc::new(Cell::new(cfg.show_image_preview));

        let col_view = gtk4::ColumnView::new(None::<gtk4::SelectionModel>);
        col_view.add_css_class("ferrite-file-view");
        col_view.set_single_click_activate(false);
        col_view.set_reorderable(false);
        col_view.set_show_column_separators(false);
        col_view.set_show_row_separators(false);
        if cfg.selection == SelectionKind::Multiple {
            col_view.set_enable_rubberband(true);
        }

        // ---- Column 1: Name (16px icon + display name + symlink badge) ----
        let name_factory = gtk4::SignalListItemFactory::new();
        name_factory.connect_setup(|_, obj| {
            let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            h.set_valign(gtk4::Align::Center);
            let icon = gtk4::Image::new();
            icon.set_pixel_size(16);
            let label = gtk4::Label::new(None);
            label.add_css_class("ferrite-cell-name");
            label.set_halign(gtk4::Align::Start);
            label.set_hexpand(true);
            label.set_ellipsize(pango::EllipsizeMode::End);
            let sym = gtk4::Label::new(Some("↗"));
            sym.add_css_class("ferrite-symlink-badge");
            sym.set_visible(false);
            h.append(&icon);
            h.append(&label);
            h.append(&sym);
            li.set_child(Some(&h));
        });
        name_factory.connect_bind(|_, obj| {
            let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let Some(item) = li.item().and_downcast::<FileItem>() else {
                return;
            };
            let Some(h) = li.child().and_downcast::<gtk4::Box>() else {
                return;
            };
            if let Some(icon) = h.first_child().and_downcast::<gtk4::Image>() {
                let iname = item.icon_name();
                if iname.starts_with('/') {
                    icon.set_from_file(Some(&iname));
                } else {
                    icon.set_icon_name(Some(&iname));
                }
                if let Some(label) = icon.next_sibling().and_downcast::<gtk4::Label>() {
                    label.set_text(&item.display_name());
                    if let Some(sym) = label.next_sibling().and_downcast::<gtk4::Label>() {
                        sym.set_visible(item.is_symlink());
                    }
                }
            }
        });
        let name_col = gtk4::ColumnViewColumn::new(Some("Name"), Some(name_factory));
        name_col.set_expand(true);
        name_col.set_resizable(true);
        let ff_name = folders_first.clone();
        name_col.set_sorter(Some(&gtk4::CustomSorter::new(move |a, b| {
            let a = a.downcast_ref::<FileItem>().unwrap();
            let b = b.downcast_ref::<FileItem>().unwrap();
            cmp_folders_first(a, b, ff_name.get())
                .then_with(|| a.name_lower().cmp(&b.name_lower()))
                .into()
        })));
        col_view.append_column(&name_col);

        // ---- Column 2: Size (right-aligned) ----
        let size_factory = gtk4::SignalListItemFactory::new();
        size_factory.connect_setup(|_, obj| {
            let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let lbl = gtk4::Label::new(None);
            lbl.add_css_class("ferrite-cell-muted");
            lbl.set_halign(gtk4::Align::End);
            lbl.set_xalign(1.0);
            li.set_child(Some(&lbl));
        });
        size_factory.connect_bind(|_, obj| {
            let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let Some(item) = li.item().and_downcast::<FileItem>() else {
                return;
            };
            if let Some(lbl) = li.child().and_downcast::<gtk4::Label>() {
                lbl.set_text(&item.size_display());
            }
        });
        let size_col = gtk4::ColumnViewColumn::new(Some("Size"), Some(size_factory));
        size_col.set_fixed_width(92);
        size_col.set_resizable(true);
        let ff_size = folders_first.clone();
        size_col.set_sorter(Some(&gtk4::CustomSorter::new(move |a, b| {
            let a = a.downcast_ref::<FileItem>().unwrap();
            let b = b.downcast_ref::<FileItem>().unwrap();
            cmp_folders_first(a, b, ff_size.get())
                .then_with(|| a.size().cmp(&b.size()))
                .then_with(|| a.name_lower().cmp(&b.name_lower()))
                .into()
        })));
        col_view.append_column(&size_col);

        // ---- Column 3: Type ----
        let type_factory = gtk4::SignalListItemFactory::new();
        type_factory.connect_setup(|_, obj| {
            let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let lbl = gtk4::Label::new(None);
            lbl.add_css_class("ferrite-cell-muted");
            lbl.set_halign(gtk4::Align::Start);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            li.set_child(Some(&lbl));
        });
        type_factory.connect_bind(|_, obj| {
            let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let Some(item) = li.item().and_downcast::<FileItem>() else {
                return;
            };
            if let Some(lbl) = li.child().and_downcast::<gtk4::Label>() {
                lbl.set_text(&item.mime_desc());
            }
        });
        let type_col = gtk4::ColumnViewColumn::new(Some("Type"), Some(type_factory));
        type_col.set_fixed_width(150);
        type_col.set_resizable(true);
        let ff_type = folders_first.clone();
        type_col.set_sorter(Some(&gtk4::CustomSorter::new(move |a, b| {
            let a = a.downcast_ref::<FileItem>().unwrap();
            let b = b.downcast_ref::<FileItem>().unwrap();
            cmp_folders_first(a, b, ff_type.get())
                .then_with(|| a.mime_desc().cmp(&b.mime_desc()))
                .then_with(|| a.name_lower().cmp(&b.name_lower()))
                .into()
        })));
        col_view.append_column(&type_col);

        // ---- Column 4: Date Modified (Default sort: Descending + Native Section Headers!) ----
        let date_factory = gtk4::SignalListItemFactory::new();
        date_factory.connect_setup(|_, obj| {
            let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let lbl = gtk4::Label::new(None);
            lbl.add_css_class("ferrite-cell-muted");
            lbl.set_halign(gtk4::Align::Start);
            li.set_child(Some(&lbl));
        });
        date_factory.connect_bind(|_, obj| {
            let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else {
                return;
            };
            let Some(item) = li.item().and_downcast::<FileItem>() else {
                return;
            };
            if let Some(lbl) = li.child().and_downcast::<gtk4::Label>() {
                lbl.set_text(&item.date_display());
            }
        });
        let date_col = gtk4::ColumnViewColumn::new(Some("Date Modified"), Some(date_factory));
        date_col.set_fixed_width(148);
        date_col.set_resizable(true);
        let ff_date = folders_first.clone();
        date_col.set_sorter(Some(&gtk4::CustomSorter::new(move |a, b| {
            let a = a.downcast_ref::<FileItem>().unwrap();
            let b = b.downcast_ref::<FileItem>().unwrap();
            // Note: GTK's ColumnViewSorter automatically inverts this when order == Descending!
            // Keep folder-first grouping handled by section_sorter when active.
            let _ = ff_date.get();
            a.mtime()
                .cmp(&b.mtime())
                .then_with(|| b.name_lower().cmp(&a.name_lower()))
                .into()
        })));
        col_view.append_column(&date_col);

        // ---- Native GTK4 Section Header Factory (GtkListHeader -> Finder Date Groups!) ----
        let header_factory = gtk4::SignalListItemFactory::new();
        header_factory.connect_setup(|_, obj| {
            let Some(hdr) = obj.downcast_ref::<gtk4::ListHeader>() else {
                return;
            };
            let lbl = gtk4::Label::new(None);
            lbl.add_css_class("ferrite-group-header");
            lbl.set_halign(gtk4::Align::Start);
            hdr.set_child(Some(&lbl));
        });
        let ff_hdr = folders_first.clone();
        header_factory.connect_bind(move |_, obj| {
            let Some(hdr) = obj.downcast_ref::<gtk4::ListHeader>() else {
                return;
            };
            let Some(item) = hdr.item().and_downcast::<FileItem>() else {
                return;
            };
            if let Some(lbl) = hdr.child().and_downcast::<gtk4::Label>() {
                if ff_hdr.get() && item.is_dir() {
                    lbl.set_text("Folders");
                } else {
                    lbl.set_text(&item.date_group_label());
                }
            }
        });

        // Wire SortListModel -> SelectionModel -> ColumnView
        let cv_sorter = col_view.sorter();
        let sort_model = gtk4::SortListModel::new(Some(store.clone()), cv_sorter.clone());

        let selection_model: gtk4::SelectionModel = match cfg.selection {
            SelectionKind::Multiple => gtk4::MultiSelection::new(Some(sort_model.clone())).upcast(),
            SelectionKind::Single => {
                let s = gtk4::SingleSelection::new(Some(sort_model.clone()));
                s.set_autoselect(false);
                s.set_can_unselect(true);
                s.upcast()
            }
        };
        col_view.set_model(Some(&selection_model));

        // Scrolled container + empty-folder placeholder stack
        let scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .hexpand(true)
            .vexpand(true)
            .child(&col_view)
            .build();

        let empty_label = gtk4::Label::new(Some("This folder is empty"));
        empty_label.add_css_class("ferrite-empty-state");
        empty_label.set_halign(gtk4::Align::Center);
        empty_label.set_valign(gtk4::Align::Center);

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.add_named(&scroll, Some("list"));
        stack.add_named(&empty_label, Some("empty"));
        stack.set_visible_child_name("list");

        // Live Image Preview Rail (auto-shown when selecting an image if enabled)
        let preview_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        preview_pane.add_css_class("ferrite-preview-pane");
        preview_pane.set_width_request(280);
        preview_pane.set_valign(gtk4::Align::Fill);

        let pv_center = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        pv_center.set_valign(gtk4::Align::Center);
        pv_center.set_vexpand(true);

        let preview_picture = gtk4::Picture::new();
        preview_picture.set_can_shrink(true);
        preview_picture.set_content_fit(gtk4::ContentFit::Contain);
        preview_picture.set_size_request(244, 150);

        let preview_title = gtk4::Label::new(None);
        preview_title.add_css_class("ferrite-preview-title");
        preview_title.set_halign(gtk4::Align::Center);
        preview_title.set_ellipsize(pango::EllipsizeMode::Middle);
        preview_title.set_max_width_chars(28);

        let preview_meta = gtk4::Label::new(None);
        preview_meta.add_css_class("ferrite-preview-meta");
        preview_meta.set_halign(gtk4::Align::Center);

        pv_center.append(&preview_picture);
        pv_center.append(&preview_title);
        pv_center.append(&preview_meta);
        preview_pane.append(&pv_center);
        preview_pane.set_visible(false);

        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.append(&stack);
        root.append(&preview_pane);

        let pane = Rc::new(Self {
            root,
            column_view: col_view,
            store,
            sort_model,
            selection_model,
            date_col,
            header_factory,
            preview_pane,
            preview_picture,
            preview_title,
            preview_meta,
            empty_label,
            stack,
            current_dir: Rc::new(RefCell::new(PathBuf::from("/"))),
            show_hidden,
            folders_first,
            filter_exts,
            show_preview,
            stats: Rc::new(RefCell::new(DirStats::default())),
            monitor: Rc::new(RefCell::new(None)),
            reload_pending: Rc::new(Cell::new(false)),
            on_selection_cb: Rc::new(RefCell::new(None)),
            on_loaded_cb: Rc::new(RefCell::new(None)),
        });

        // Sync section_sorter + header_factory whenever active sort column/order changes
        if let Some(sorter) = cv_sorter.and_downcast::<gtk4::ColumnViewSorter>() {
            let p_weak = Rc::downgrade(&pane);
            sorter.connect_changed(move |s, _| {
                if let Some(p) = p_weak.upgrade() {
                    p.sync_date_grouping(s);
                }
            });
        }

        // Default sort: Date Modified descending (with Finder Date Groups!)
        pane.column_view
            .sort_by_column(Some(&pane.date_col), gtk4::SortType::Descending);
        if let Some(s) = pane
            .column_view
            .sorter()
            .and_downcast::<gtk4::ColumnViewSorter>()
        {
            pane.sync_date_grouping(&s);
        }

        // Selection changed -> update preview & notify caller
        let p_weak = Rc::downgrade(&pane);
        pane.selection_model
            .connect_selection_changed(move |_, _, _| {
                if let Some(p) = p_weak.upgrade() {
                    p.handle_selection_changed();
                }
            });

        pane
    }

    fn sync_date_grouping(&self, sorter: &gtk4::ColumnViewSorter) {
        let is_date = sorter
            .primary_sort_column()
            .is_some_and(|c| c == self.date_col);
        if is_date {
            let ascending = sorter.primary_sort_order() == gtk4::SortType::Ascending;
            let ff = self.folders_first.get();
            let sec_sorter = gtk4::CustomSorter::new(move |a, b| {
                let a = a.downcast_ref::<FileItem>().unwrap();
                let b = b.downcast_ref::<FileItem>().unwrap();
                if ff {
                    match (a.is_dir(), b.is_dir()) {
                        (true, false) => return Ordering::Less.into(),
                        (false, true) => return Ordering::Greater.into(),
                        (true, true) => return Ordering::Equal.into(),
                        (false, false) => {}
                    }
                }
                let ord = a.date_group_rank().cmp(&b.date_group_rank());
                if ascending {
                    ord.reverse().into()
                } else {
                    ord.into()
                }
            });
            self.sort_model.set_section_sorter(Some(&sec_sorter));
            self.column_view
                .set_header_factory(Some(&self.header_factory));
        } else {
            self.sort_model.set_section_sorter(None::<&gtk4::Sorter>);
            self.column_view
                .set_header_factory(None::<&gtk4::ListItemFactory>);
        }
    }

    pub fn set_on_activate(&self, cb: impl Fn(FileItem) + 'static) {
        let model = self.selection_model.clone();
        self.column_view.connect_activate(move |_, pos| {
            if let Some(item) = model.item(pos).and_downcast::<FileItem>() {
                cb(item);
            }
        });
    }

    pub fn set_on_selection_changed(&self, cb: impl Fn(&[FileItem]) + 'static) {
        *self.on_selection_cb.borrow_mut() = Some(Box::new(cb));
    }

    pub fn set_on_loaded(&self, cb: impl Fn(&Path, &DirStats) + 'static) {
        *self.on_loaded_cb.borrow_mut() = Some(Box::new(cb));
    }

    pub fn current_dir(&self) -> PathBuf {
        self.current_dir.borrow().clone()
    }

    pub fn stats(&self) -> DirStats {
        self.stats.borrow().clone()
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden.get()
    }

    pub fn set_show_hidden(self: &Rc<Self>, v: bool) {
        if self.show_hidden.get() != v {
            self.show_hidden.set(v);
            self.reload();
        }
    }

    pub fn folders_first(&self) -> bool {
        self.folders_first.get()
    }

    pub fn set_folders_first(self: &Rc<Self>, v: bool) {
        if self.folders_first.get() != v {
            self.folders_first.set(v);
            if let Some(s) = self
                .column_view
                .sorter()
                .and_downcast::<gtk4::ColumnViewSorter>()
            {
                self.sync_date_grouping(&s);
                s.changed(gtk4::SorterChange::Different);
            }
            self.reload();
        }
    }

    pub fn set_filter_exts(self: &Rc<Self>, exts: Vec<String>) {
        *self.filter_exts.borrow_mut() = exts;
        self.reload();
    }

    pub fn set_show_preview(&self, enabled: bool) {
        self.show_preview.set(enabled);
        self.update_preview();
    }

    pub fn select_all(&self) {
        self.selection_model.select_all();
    }

    pub fn selected_items(&self) -> Vec<FileItem> {
        let bitset = self.selection_model.selection();
        let mut out = Vec::new();
        let n = bitset.size();
        for i in 0..n {
            let pos = bitset.nth(i as u32);
            if let Some(item) = self.selection_model.item(pos).and_downcast::<FileItem>() {
                out.push(item);
            }
        }
        out
    }

    pub fn load_dir(self: &Rc<Self>, dir: &Path) {
        *self.current_dir.borrow_mut() = dir.to_path_buf();
        self.install_monitor(dir);
        self.reload();
    }

    pub fn reload(self: &Rc<Self>) {
        let dir = self.current_dir.borrow().clone();
        let show_hidden = self.show_hidden.get();
        let exts = self.filter_exts.borrow().clone();

        match scan_directory(&dir, show_hidden, &exts) {
            Ok((items, stats)) => {
                let is_empty = items.is_empty();
                self.store.splice(0, self.store.n_items(), &items);
                *self.stats.borrow_mut() = stats.clone();
                self.selection_model.unselect_all();
                if is_empty {
                    self.empty_label.set_text("This folder is empty");
                    self.stack.set_visible_child_name("empty");
                } else {
                    self.stack.set_visible_child_name("list");
                }
                self.update_preview();
                if let Some(ref cb) = *self.on_loaded_cb.borrow() {
                    cb(&dir, &stats);
                }
            }
            Err(e) => {
                self.store.remove_all();
                *self.stats.borrow_mut() = DirStats::default();
                self.empty_label
                    .set_text(&format!("Unable to open folder: {e}"));
                self.stack.set_visible_child_name("empty");
                self.update_preview();
                if let Some(ref cb) = *self.on_loaded_cb.borrow() {
                    cb(&dir, &DirStats::default());
                }
            }
        }
    }

    fn install_monitor(self: &Rc<Self>, dir: &Path) {
        *self.monitor.borrow_mut() = None;
        let gfile = gio::File::for_path(dir);
        if let Ok(mon) = gfile.monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            let p_weak = Rc::downgrade(self);
            let pending = self.reload_pending.clone();
            mon.connect_changed(move |_, _, _, ev| {
                if matches!(
                    ev,
                    gio::FileMonitorEvent::Created
                        | gio::FileMonitorEvent::Deleted
                        | gio::FileMonitorEvent::Renamed
                        | gio::FileMonitorEvent::MovedIn
                        | gio::FileMonitorEvent::MovedOut
                        | gio::FileMonitorEvent::ChangesDoneHint
                ) && !pending.replace(true)
                {
                    let p_weak2 = p_weak.clone();
                    let pending2 = pending.clone();
                    glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                        pending2.set(false);
                        if let Some(p) = p_weak2.upgrade() {
                            p.reload();
                        }
                    });
                }
            });
            *self.monitor.borrow_mut() = Some(mon);
        }
    }

    fn handle_selection_changed(&self) {
        self.update_preview();
        if let Some(ref cb) = *self.on_selection_cb.borrow() {
            let sel = self.selected_items();
            cb(&sel);
        }
    }

    fn update_preview(&self) {
        if !self.show_preview.get() {
            self.preview_pane.set_visible(false);
            return;
        }
        let sel = self.selected_items();
        if sel.len() != 1 || sel[0].is_dir() {
            self.preview_pane.set_visible(false);
            return;
        }
        let item = &sel[0];
        let path = item.path();
        if !is_image_path(&path) {
            self.preview_pane.set_visible(false);
            return;
        }
        // Query native image dimensions + load scaled thumbnail efficiently (instant even on 7680x2160!)
        let dims = gdk_pixbuf::Pixbuf::file_info(&path).map(|(_, w, h)| (w, h));
        if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(&path, 520, 360, true) {
            let tex = gtk4::gdk::Texture::for_pixbuf(&pb);
            self.preview_picture.set_paintable(Some(&tex));
            self.preview_title.set_text(&item.display_name());
            let sz = format_size(item.size());
            if let Some((w, h)) = dims {
                self.preview_meta.set_text(&format!("{w} × {h}  ·  {sz}"));
            } else {
                self.preview_meta.set_text(&sz);
            }
            self.preview_pane.set_visible(true);
        } else {
            self.preview_pane.set_visible(false);
        }
    }
}

fn cmp_folders_first(a: &FileItem, b: &FileItem, folders_first: bool) -> Ordering {
    if !folders_first {
        return Ordering::Equal;
    }
    match (a.is_dir(), b.is_dir()) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}
