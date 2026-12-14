//! High-performance virtualized GTK4 `FilePane` built on `GtkColumnView` + `GioListStore`
//! + `GtkSortListModel` (native `GtkSectionModel` Finder Date Groups!) + resizable
//! multithreaded Inspector & Preview rail.

use crate::file_item::{is_image_path, scan_directory, DirStats, FileItem};
use crate::format_size;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;

const PREVIEW_CACHE_CAP: usize = 48;
const PREVIEW_MIN_WIDTH: i32 = 210;
const PREVIEW_MAX_WIDTH: i32 = 760;
const PREVIEW_DEFAULT_WIDTH: i32 = 284;

fn schedule_apply_preview_width(
    paned: &gtk4::Paned,
    pw: &Rc<Cell<i32>>,
    applied: &Rc<Cell<bool>>,
    suppress: &Rc<Cell<bool>>,
) {
    applied.set(false);
    let total = paned.width();
    if total > 360 {
        suppress.set(true);
        paned.set_position((total - pw.get()).max(160));
        suppress.set(false);
        applied.set(true);
        return;
    }
    let pw_c = pw.clone();
    let app_c = applied.clone();
    let sup_c = suppress.clone();
    paned.add_tick_callback(move |p, _| {
        if p.end_child().is_none() {
            return glib::ControlFlow::Break;
        }
        let t = p.width();
        if t > 360 {
            sup_c.set(true);
            p.set_position((t - pw_c.get()).max(160));
            sup_c.set(false);
            app_c.set(true);
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
}

struct PreviewJob {
    generation: u64,
    path: PathBuf,
    mtime: i64,
    size: u64,
    latest_gen: Arc<AtomicU64>,
    result_slot: Arc<Mutex<Option<Option<DecodedPreview>>>>,
}

struct DecodedPreview {
    path: PathBuf,
    mtime: i64,
    size: u64,
    orig_w: i32,
    orig_h: i32,
    width: i32,
    height: i32,
    rowstride: usize,
    has_alpha: bool,
    pixels: Vec<u8>,
}

struct CachedPreview {
    texture: gdk::MemoryTexture,
    orig_w: i32,
    orig_h: i32,
}

struct PreviewWorkerPool {
    queue: Mutex<VecDeque<PreviewJob>>,
    cv: Condvar,
}

fn preview_worker_pool() -> &'static Arc<PreviewWorkerPool> {
    static POOL: OnceLock<Arc<PreviewWorkerPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let pool = Arc::new(PreviewWorkerPool {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
        });
        for idx in 0..2 {
            let p = pool.clone();
            let _ = thread::Builder::new()
                .name(format!("ferrite-preview-{idx}"))
                .spawn(move || loop {
                    let job = {
                        let mut q = match p.queue.lock() {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                        while q.is_empty() {
                            q = match p.cv.wait(q) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        // LIFO: always decode the most recently selected item first
                        q.pop_back()
                    };
                    let Some(job) = job else { continue };
                    // Skip stale work immediately before touching disk/decoder
                    if job.latest_gen.load(AtomicOrdering::Acquire) != job.generation {
                        continue;
                    }
                    let orig_dims = gdk_pixbuf::Pixbuf::file_info(&job.path)
                        .map(|(_, w, h)| (w, h))
                        .unwrap_or((0, 0));
                    if job.latest_gen.load(AtomicOrdering::Acquire) != job.generation {
                        continue;
                    }
                    let decoded_opt = if let Ok(pb) =
                        gdk_pixbuf::Pixbuf::from_file_at_scale(&job.path, 760, 480, true)
                    {
                        if job.latest_gen.load(AtomicOrdering::Acquire) != job.generation {
                            continue;
                        }
                        let w = pb.width();
                        let h = pb.height();
                        let rs = pb.rowstride() as usize;
                        let has_alpha = pb.has_alpha();
                        let pixels = pb.read_pixel_bytes().to_vec();
                        Some(DecodedPreview {
                            path: job.path,
                            mtime: job.mtime,
                            size: job.size,
                            orig_w: if orig_dims.0 > 0 { orig_dims.0 } else { w },
                            orig_h: if orig_dims.1 > 0 { orig_dims.1 } else { h },
                            width: w,
                            height: h,
                            rowstride: rs,
                            has_alpha,
                            pixels,
                        })
                    } else {
                        None
                    };
                    if let Ok(mut slot) = job.result_slot.lock() {
                        *slot = Some(decoded_opt);
                    }
                });
        }
        pool
    })
}

fn submit_preview_job(job: PreviewJob) {
    let pool = preview_worker_pool();
    if let Ok(mut q) = pool.queue.lock() {
        // Drop any stale queued jobs for the same pane so holding Down-arrow stays instant
        q.retain(|j| !Arc::ptr_eq(&j.latest_gen, &job.latest_gen));
        q.push_back(job);
        pool.cv.notify_one();
    }
}

enum ImgDimsState {
    None,
    Loading,
    Ready(i32, i32),
}

fn apply_hidden_class(widget: &impl IsA<gtk4::Widget>, is_hidden: bool) {
    if is_hidden {
        widget.add_css_class("ferrite-hidden-item");
    } else {
        widget.remove_css_class("ferrite-hidden-item");
    }
}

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
            folders_first: false,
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
    type_col: gtk4::ColumnViewColumn,
    date_col: gtk4::ColumnViewColumn,
    header_factory: gtk4::SignalListItemFactory,
    preview_paned: gtk4::Paned,
    preview_pane: gtk4::Box,
    preview_visual_stack: gtk4::Stack,
    preview_picture: gtk4::Picture,
    preview_icon: gtk4::Image,
    preview_title: gtk4::Label,
    preview_stats_well: gtk4::Box,
    preview_width: Rc<Cell<i32>>,
    preview_pos_applied: Rc<Cell<bool>>,
    suppress_pos_notify: Rc<Cell<bool>>,
    preview_gen: Arc<AtomicU64>,
    preview_cache: Rc<RefCell<HashMap<(PathBuf, i64, u64), CachedPreview>>>,
    preview_cache_order: Rc<RefCell<VecDeque<(PathBuf, i64, u64)>>>,
    on_preview_width_cb: Rc<RefCell<Option<Box<dyn Fn(i32)>>>>,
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
            apply_hidden_class(&h, item.is_hidden());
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
                apply_hidden_class(&lbl, item.is_hidden());
            }
        });
        let size_col = gtk4::ColumnViewColumn::new(Some("Size"), Some(size_factory));
        size_col.set_fixed_width(84);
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
                apply_hidden_class(&lbl, item.is_hidden());
            }
        });
        let type_col = gtk4::ColumnViewColumn::new(Some("Type"), Some(type_factory));
        type_col.set_fixed_width(146);
        type_col.set_resizable(true);
        type_col.set_visible(!cfg.show_image_preview);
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

        // ---- Column 4: Date Modified (Default sort: Descending + Native Date Groups) ----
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
                apply_hidden_class(&lbl, item.is_hidden());
            }
        });
        let date_col = gtk4::ColumnViewColumn::new(Some("Date Modified"), Some(date_factory));
        date_col.set_fixed_width(136);
        date_col.set_resizable(true);
        date_col.set_sorter(Some(&gtk4::CustomSorter::new(move |a, b| {
            let a = a.downcast_ref::<FileItem>().unwrap();
            let b = b.downcast_ref::<FileItem>().unwrap();
            // GTK's ColumnViewSorter automatically inverts this when order == Descending.
            // Files and folders are strictly intermingled by Date Modified.
            a.mtime()
                .cmp(&b.mtime())
                .then_with(|| b.name_lower().cmp(&a.name_lower()))
                .into()
        })));
        col_view.append_column(&date_col);

        // ---- Native GTK4 Section Header Factory (Finder Date Groups, files & folders intermingled) ----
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
        header_factory.connect_bind(move |_, obj| {
            let Some(hdr) = obj.downcast_ref::<gtk4::ListHeader>() else {
                return;
            };
            let Some(item) = hdr.item().and_downcast::<FileItem>() else {
                return;
            };
            if let Some(lbl) = hdr.child().and_downcast::<gtk4::Label>() {
                lbl.set_text(&item.date_group_label());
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

        // ---- Persistent Resizable Inspector & Preview Rail ----
        // Resizable via GtkPaned divider; images scale smoothly inside the bounded preview frame
        // and full file statistics appear below for all items.
        let preview_width = Rc::new(Cell::new(PREVIEW_DEFAULT_WIDTH));
        let preview_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        preview_pane.add_css_class("ferrite-preview-pane");
        preview_pane.set_size_request(PREVIEW_MIN_WIDTH, -1);
        preview_pane.set_hexpand(false);
        preview_pane.set_valign(gtk4::Align::Fill);

        let pv_inner = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        pv_inner.set_hexpand(true);
        pv_inner.set_valign(gtk4::Align::Start);

        // Bounded-height preview frame that adapts cleanly horizontally as the user resizes the pane
        let preview_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        preview_frame.add_css_class("ferrite-preview-frame");
        preview_frame.set_size_request(180, 184);
        preview_frame.set_halign(gtk4::Align::Fill);
        preview_frame.set_valign(gtk4::Align::Start);
        preview_frame.set_hexpand(true);
        preview_frame.set_vexpand(false);

        let preview_visual_stack = gtk4::Stack::new();
        preview_visual_stack.set_hexpand(true);
        preview_visual_stack.set_vexpand(true);

        // Visual 1: Empty placeholder ("Select a file to preview")
        let empty_pv = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        empty_pv.set_halign(gtk4::Align::Center);
        empty_pv.set_valign(gtk4::Align::Center);
        let empty_ico = gtk4::Image::from_icon_name("document-open-symbolic");
        empty_ico.set_pixel_size(34);
        empty_ico.add_css_class("ferrite-preview-empty-icon");
        let empty_ttl = gtk4::Label::new(Some("Select a file to preview"));
        empty_ttl.add_css_class("ferrite-preview-title");
        empty_ttl.set_halign(gtk4::Align::Center);
        let empty_sub = gtk4::Label::new(Some("Images & file details appear here"));
        empty_sub.add_css_class("ferrite-preview-meta");
        empty_sub.set_halign(gtk4::Align::Center);
        empty_pv.append(&empty_ico);
        empty_pv.append(&empty_ttl);
        empty_pv.append(&empty_sub);

        // Visual 2: Scaled image inside bounded container (scales cleanly with pane width)
        let preview_picture = gtk4::Picture::new();
        preview_picture.set_can_shrink(true);
        preview_picture.set_content_fit(gtk4::ContentFit::Contain);
        preview_picture.set_halign(gtk4::Align::Fill);
        preview_picture.set_valign(gtk4::Align::Fill);
        preview_picture.set_size_request(160, 166);
        preview_picture.set_hexpand(true);
        preview_picture.set_vexpand(true);

        // Visual 3: Non-previewable file / folder / multi-select icon
        let icon_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        icon_wrap.set_halign(gtk4::Align::Center);
        icon_wrap.set_valign(gtk4::Align::Center);
        let preview_icon = gtk4::Image::from_icon_name("text-plain");
        preview_icon.set_pixel_size(48);
        icon_wrap.append(&preview_icon);

        // Visual 4: Non-blocking async decode indicator for large images
        let loading_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        loading_wrap.set_halign(gtk4::Align::Center);
        loading_wrap.set_valign(gtk4::Align::Center);
        let loading_spin = gtk4::Spinner::new();
        loading_spin.set_size_request(22, 22);
        loading_spin.start();
        let loading_lbl = gtk4::Label::new(Some("Loading preview…"));
        loading_lbl.add_css_class("ferrite-preview-meta");
        loading_wrap.append(&loading_spin);
        loading_wrap.append(&loading_lbl);

        preview_visual_stack.add_named(&empty_pv, Some("empty"));
        preview_visual_stack.add_named(&preview_picture, Some("image"));
        preview_visual_stack.add_named(&icon_wrap, Some("icon"));
        preview_visual_stack.add_named(&loading_wrap, Some("loading"));
        preview_visual_stack.set_visible_child_name("empty");
        preview_frame.append(&preview_visual_stack);

        let preview_title = gtk4::Label::new(None);
        preview_title.add_css_class("ferrite-preview-title");
        preview_title.set_halign(gtk4::Align::Start);
        preview_title.set_ellipsize(pango::EllipsizeMode::Middle);
        preview_title.set_visible(false);

        let preview_stats_well = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        preview_stats_well.add_css_class("ferrite-preview-stats");
        preview_stats_well.set_hexpand(true);
        preview_stats_well.set_visible(false);

        pv_inner.append(&preview_frame);
        pv_inner.append(&preview_title);
        pv_inner.append(&preview_stats_well);

        let pv_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .vexpand(true)
            .hexpand(true)
            .child(&pv_inner)
            .build();
        preview_pane.append(&pv_scroll);
        preview_pane.set_visible(cfg.show_image_preview);

        let preview_paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        preview_paned.add_css_class("ferrite-shell-paned");
        preview_paned.set_hexpand(true);
        preview_paned.set_vexpand(true);
        preview_paned.set_start_child(Some(&stack));
        preview_paned.set_resize_start_child(true);
        preview_paned.set_shrink_start_child(true);
        preview_paned.set_resize_end_child(false);
        preview_paned.set_shrink_end_child(false);
        if cfg.show_image_preview {
            preview_paned.set_end_child(Some(&preview_pane));
        }

        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        root.set_hexpand(true);
        root.set_vexpand(true);
        root.append(&preview_paned);

        let preview_pos_applied = Rc::new(Cell::new(!cfg.show_image_preview));
        let suppress_pos_notify = Rc::new(Cell::new(false));
        let on_preview_width_cb: Rc<RefCell<Option<Box<dyn Fn(i32)>>>> = Rc::new(RefCell::new(None));
        {
            let pw_c = preview_width.clone();
            let cb_c = on_preview_width_cb.clone();
            let sp_c = show_preview.clone();
            let app_c = preview_pos_applied.clone();
            let sup_c = suppress_pos_notify.clone();
            preview_paned.connect_position_notify(move |p| {
                if !app_c.get() || sup_c.get() || !sp_c.get() || p.end_child().is_none() {
                    return;
                }
                let total = p.width();
                let pos = p.position();
                if total > 360 && pos > 120 {
                    let w = (total - pos).clamp(PREVIEW_MIN_WIDTH, PREVIEW_MAX_WIDTH);
                    if (w - pw_c.get()).abs() >= 2 {
                        pw_c.set(w);
                        if let Some(ref cb) = *cb_c.borrow() {
                            cb(w);
                        }
                    }
                }
            });
        }
        if cfg.show_image_preview {
            schedule_apply_preview_width(
                &preview_paned,
                &preview_width,
                &preview_pos_applied,
                &suppress_pos_notify,
            );
        }

        let pane = Rc::new(Self {
            root,
            column_view: col_view,
            store,
            sort_model,
            selection_model,
            type_col,
            date_col,
            header_factory,
            preview_paned,
            preview_pane,
            preview_visual_stack,
            preview_picture,
            preview_icon,
            preview_title,
            preview_stats_well,
            preview_width,
            preview_pos_applied,
            suppress_pos_notify,
            preview_gen: Arc::new(AtomicU64::new(0)),
            preview_cache: Rc::new(RefCell::new(HashMap::new())),
            preview_cache_order: Rc::new(RefCell::new(VecDeque::new())),
            on_preview_width_cb,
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

        // Default sort: Date Modified descending (with Finder Date Groups, files & folders intermingled)
        pane.column_view
            .sort_by_column(Some(&pane.date_col), gtk4::SortType::Descending);
        if let Some(s) = pane
            .column_view
            .sorter()
            .and_downcast::<gtk4::ColumnViewSorter>()
        {
            pane.sync_date_grouping(&s);
        }

        // Selection changed -> update inspector/preview & notify caller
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
            let sec_sorter = gtk4::CustomSorter::new(move |a, b| {
                let a = a.downcast_ref::<FileItem>().unwrap();
                let b = b.downcast_ref::<FileItem>().unwrap();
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

    pub fn is_preview_visible(&self) -> bool {
        self.show_preview.get()
    }

    pub fn preview_width(&self) -> i32 {
        self.preview_width.get()
    }

    pub fn set_preview_width(&self, width: i32) {
        let clamped = width.clamp(PREVIEW_MIN_WIDTH, PREVIEW_MAX_WIDTH);
        self.preview_width.set(clamped);
        if self.show_preview.get() && self.preview_paned.end_child().is_some() {
            schedule_apply_preview_width(
                &self.preview_paned,
                &self.preview_width,
                &self.preview_pos_applied,
                &self.suppress_pos_notify,
            );
        }
    }

    pub fn set_on_preview_width_changed(&self, cb: impl Fn(i32) + 'static) {
        *self.on_preview_width_cb.borrow_mut() = Some(Box::new(cb));
    }

    pub fn set_show_preview(&self, enabled: bool) {
        self.show_preview.set(enabled);
        self.preview_pane.set_visible(enabled);
        self.type_col.set_visible(!enabled);
        if enabled {
            if self.preview_paned.end_child().is_none() {
                self.preview_paned.set_end_child(Some(&self.preview_pane));
            }
            schedule_apply_preview_width(
                &self.preview_paned,
                &self.preview_width,
                &self.preview_pos_applied,
                &self.suppress_pos_notify,
            );
            self.update_preview();
        } else {
            self.preview_gen.fetch_add(1, AtomicOrdering::AcqRel);
            self.preview_pos_applied.set(false);
            if self.preview_paned.end_child().is_some() {
                self.preview_paned.set_end_child(None::<&gtk4::Widget>);
            }
        }
    }

    pub fn select_all(&self) {
        self.selection_model.select_all();
    }

    pub fn unselect_all(&self) {
        self.selection_model.unselect_all();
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

    fn clear_preview_stats(&self) {
        while let Some(ch) = self.preview_stats_well.first_child() {
            self.preview_stats_well.remove(&ch);
        }
    }

    fn push_stat_row(&self, key: &str, value: &str, sep: bool) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("ferrite-preview-stat-row");
        if sep {
            row.add_css_class("sh-well-row-sep");
        }
        let k = gtk4::Label::new(Some(key));
        k.add_css_class("ferrite-preview-stat-key");
        k.set_halign(gtk4::Align::Start);

        let v = gtk4::Label::new(Some(value));
        v.add_css_class("ferrite-preview-stat-val");
        v.set_halign(gtk4::Align::End);
        v.set_hexpand(true);
        v.set_ellipsize(pango::EllipsizeMode::Middle);
        v.set_max_width_chars(24);

        row.append(&k);
        row.append(&v);
        self.preview_stats_well.append(&row);
    }

    fn populate_item_stats(
        &self,
        item: &FileItem,
        img_dims: ImgDimsState,
    ) -> Option<(gtk4::Stack, gtk4::Label)> {
        self.clear_preview_stats();
        let path = item.path();
        self.push_stat_row("Kind", &item.mime_desc(), false);

        let dim_slot = match img_dims {
            ImgDimsState::None => None,
            ImgDimsState::Ready(w, h) => {
                self.push_stat_row("Dimensions", &format!("{w} × {h}"), true);
                None
            }
            ImgDimsState::Loading => {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("ferrite-preview-stat-row");
                row.add_css_class("sh-well-row-sep");
                let k = gtk4::Label::new(Some("Dimensions"));
                k.add_css_class("ferrite-preview-stat-key");
                k.set_halign(gtk4::Align::Start);

                let vstack = gtk4::Stack::new();
                vstack.set_halign(gtk4::Align::End);
                vstack.set_valign(gtk4::Align::Center);
                vstack.set_hexpand(true);

                let skel = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                skel.add_css_class("ferrite-skeleton");
                skel.set_size_request(76, 13);
                skel.set_halign(gtk4::Align::End);
                skel.set_valign(gtk4::Align::Center);

                let val_lbl = gtk4::Label::new(Some("—"));
                val_lbl.add_css_class("ferrite-preview-stat-val");
                val_lbl.set_halign(gtk4::Align::End);
                val_lbl.set_valign(gtk4::Align::Center);

                vstack.add_named(&skel, Some("skel"));
                vstack.add_named(&val_lbl, Some("val"));
                vstack.set_visible_child_name("skel");

                row.append(&k);
                row.append(&vstack);
                self.preview_stats_well.append(&row);
                Some((vstack, val_lbl))
            }
        };

        if item.is_dir() {
            let count = fs::read_dir(&path)
                .map(|rd| rd.count())
                .unwrap_or(0);
            let txt = if count == 1 {
                "1 item".to_string()
            } else {
                format!("{count} items")
            };
            self.push_stat_row("Contents", &txt, true);
        } else {
            self.push_stat_row("Size", &format_size(item.size()), true);
        }
        self.push_stat_row("Modified", &item.date_display(), true);
        if let Ok(meta) = fs::metadata(&path) {
            let mode = meta.permissions().mode() & 0o7777;
            self.push_stat_row("Permissions", &format!("{mode:04o}"), true);
        }
        if item.is_symlink() {
            if let Ok(target) = fs::read_link(&path) {
                self.push_stat_row("Target", &target.to_string_lossy(), true);
            }
        }
        self.preview_stats_well.set_visible(true);
        dim_slot
    }

    fn update_preview(&self) {
        let generation = self.preview_gen.fetch_add(1, AtomicOrdering::AcqRel) + 1;
        if !self.show_preview.get() {
            self.preview_pane.set_visible(false);
            return;
        }
        self.preview_pane.set_visible(true);
        self.clear_preview_stats();

        let sel = self.selected_items();
        if sel.is_empty() {
            self.preview_picture.set_paintable(None::<&gtk4::gdk::Paintable>);
            self.preview_visual_stack.set_visible_child_name("empty");
            self.preview_title.set_visible(false);
            self.preview_stats_well.set_visible(false);
            return;
        }

        if sel.len() > 1 {
            let folders = sel.iter().filter(|i| i.is_dir()).count();
            let files = sel.len() - folders;
            let total_bytes: u64 = sel.iter().filter(|i| !i.is_dir()).map(|i| i.size()).sum();

            self.preview_picture.set_paintable(None::<&gtk4::gdk::Paintable>);
            self.preview_icon.set_icon_name(Some("edit-copy-symbolic"));
            self.preview_visual_stack.set_visible_child_name("icon");

            self.preview_title
                .set_text(&format!("{} items selected", sel.len()));
            self.preview_title.set_visible(true);

            self.push_stat_row("Selected", &format!("{} items", sel.len()), false);
            if folders > 0 {
                self.push_stat_row("Folders", &folders.to_string(), true);
            }
            if files > 0 {
                self.push_stat_row("Files", &files.to_string(), true);
                self.push_stat_row("Total Size", &format_size(total_bytes), true);
            }
            self.preview_stats_well.set_visible(true);
            return;
        }

        let item = &sel[0];
        let path = item.path();
        self.preview_title.set_text(&item.display_name());
        self.preview_title.set_visible(true);

        if !item.is_dir() && is_image_path(&path) {
            let key = (path.clone(), item.mtime(), item.size());
            if let Some(cached) = self.preview_cache.borrow().get(&key) {
                self.preview_picture.set_paintable(Some(&cached.texture));
                self.preview_visual_stack.set_visible_child_name("image");
                self.populate_item_stats(item, ImgDimsState::Ready(cached.orig_w, cached.orig_h));
                return;
            }

            // Show immediate non-blocking stats with an in-place Dimensions skeleton (zero layout shift)
            self.preview_picture.set_paintable(None::<&gtk4::gdk::Paintable>);
            self.preview_visual_stack.set_visible_child_name("loading");
            let dim_slot = self.populate_item_stats(item, ImgDimsState::Loading);

            let result_slot: Arc<Mutex<Option<Option<DecodedPreview>>>> =
                Arc::new(Mutex::new(None));
            submit_preview_job(PreviewJob {
                generation,
                path: path.clone(),
                mtime: item.mtime(),
                size: item.size(),
                latest_gen: self.preview_gen.clone(),
                result_slot: result_slot.clone(),
            });

            let gen_arc = self.preview_gen.clone();
            let pic = self.preview_picture.clone();
            let picon = self.preview_icon.clone();
            let vstack = self.preview_visual_stack.clone();
            let cache_rc = self.preview_cache.clone();
            let order_rc = self.preview_cache_order.clone();
            let item_clone = item.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
                if gen_arc.load(AtomicOrdering::Acquire) != generation {
                    return glib::ControlFlow::Break;
                }
                let maybe = result_slot.lock().ok().and_then(|mut g| g.take());
                let Some(dec_opt) = maybe else {
                    return glib::ControlFlow::Continue;
                };
                if gen_arc.load(AtomicOrdering::Acquire) != generation {
                    return glib::ControlFlow::Break;
                }
                let Some(dec) = dec_opt else {
                    let iname = item_clone.icon_name();
                    if iname.starts_with('/') {
                        picon.set_from_file(Some(&iname));
                    } else {
                        picon.set_icon_name(Some(&iname));
                    }
                    vstack.set_visible_child_name("icon");
                    if let Some((ref ds, ref dl)) = dim_slot {
                        dl.set_text("—");
                        ds.set_visible_child_name("val");
                    }
                    return glib::ControlFlow::Break;
                };
                let fmt = if dec.has_alpha {
                    gdk::MemoryFormat::R8g8b8a8
                } else {
                    gdk::MemoryFormat::R8g8b8
                };
                let bytes = glib::Bytes::from_owned(dec.pixels);
                let tex = gdk::MemoryTexture::new(dec.width, dec.height, fmt, &bytes, dec.rowstride);
                pic.set_paintable(Some(&tex));
                vstack.set_visible_child_name("image");

                // Swap skeleton in-place to actual dimensions without shifting rows
                if let Some((ref ds, ref dl)) = dim_slot {
                    dl.set_text(&format!("{} × {}", dec.orig_w, dec.orig_h));
                    ds.set_visible_child_name("val");
                }

                // Store in bounded LRU cache
                let ckey = (dec.path, dec.mtime, dec.size);
                let mut cache = cache_rc.borrow_mut();
                let mut order = order_rc.borrow_mut();
                if !cache.contains_key(&ckey) {
                    while cache.len() >= PREVIEW_CACHE_CAP {
                        if let Some(old_k) = order.pop_front() {
                            cache.remove(&old_k);
                        } else {
                            break;
                        }
                    }
                    order.push_back(ckey.clone());
                }
                cache.insert(
                    ckey,
                    CachedPreview {
                        texture: tex,
                        orig_w: dec.orig_w,
                        orig_h: dec.orig_h,
                    },
                );
                glib::ControlFlow::Break
            });
            return;
        }

        // Non-image file or folder: immediate icon + stats
        self.preview_picture.set_paintable(None::<&gtk4::gdk::Paintable>);
        let iname = item.icon_name();
        if iname.starts_with('/') {
            self.preview_icon.set_from_file(Some(&iname));
        } else {
            self.preview_icon.set_icon_name(Some(&iname));
        }
        self.preview_visual_stack.set_visible_child_name("icon");
        self.populate_item_stats(item, ImgDimsState::None);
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
