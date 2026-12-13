//! Thunar-identical native Ferrite OS File Picker (`--file-picker` & `--wallpaper-picker`).
//!
//! Used directly for Choose Wallpaper and system-wide via `ferrite-portal`
//! (`org.freedesktop.impl.portal.FileChooser`) so Chrome/Helium, Electron,
//! and all GTK/Wayland apps share the exact same Thunar Places/Devices/Network
//! layout, Finder date groups, semantic/locale dates, and Ferrite-Dark design.

use crate::THEME_CSS;
use crate::gtk::*;
use crate::netfs;
use std::env;
use std::ffi::{c_char, c_int, c_long, c_void};

const GDK_2BUTTON_PRESS: c_int = 5;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PickerMode {
    OpenFile,
    SelectFolder,
    SaveFile,
}

pub struct PickerOptions {
    pub mode: PickerMode,
    pub title: String,
    pub accept_label: String,
    pub start_dir: Option<PathBuf>,
    pub default_name: String,
    /// Optional lowercase file extensions (e.g. `["png","jpg","jpeg","webp"]`). Empty = all files.
    pub filter_exts: Vec<String>,
    pub filter_label: String,
    pub show_image_preview: bool,
}

#[repr(C)]
struct PickerTm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: c_long,
    tm_zone: *const c_char,
}

unsafe extern "C" {
    #[link_name = "localtime_r"]
    fn picker_localtime_r(timep: *const i64, result: *mut PickerTm) -> *mut PickerTm;
    #[link_name = "mktime"]
    fn picker_mktime(tm: *mut PickerTm) -> i64;
}

const PICKER_CSS: &str = r#"
window.ferrite-picker {
  background-color: transparent;
}

.fpk-topbar {
  min-height: 50px;
  padding: 0 14px;
  background-color: transparent;
}

.fpk-nav-btn {
  min-width: 28px;
  min-height: 28px;
  padding: 0;
  border-radius: 8px;
  border: none;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #9ba0ac;
}

.fpk-nav-btn image,
.fpk-close-btn image {
  margin-right: 0;
}

.fpk-nav-btn:hover {
  background-color: rgba(255, 255, 255, 0.08);
  color: #eef0f5;
}

.fpk-nav-btn:focus,
.fpk-close-btn:focus,
button.fpk-col-btn:focus {
  outline: none;
  box-shadow: none;
  border-color: transparent;
}

.fpk-nav-btn:disabled {
  opacity: 0.35;
  background-color: transparent;
  border: none;
}

.fpk-close-btn {
  min-width: 28px;
  min-height: 28px;
  padding: 0;
  border-radius: 8px;
  border: none;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #9ba0ac;
}

.fpk-close-btn:hover {
  background-color: rgba(244, 63, 94, 0.80);
  color: #ffffff;
}

entry.fpk-path-entry {
  min-height: 26px;
  padding: 0 10px;
  border-radius: 8px;
  background-color: #191c25;
  border: 1px solid rgba(255, 255, 255, 0.075);
  color: #eef0f5;
  font-size: 12.5px;
  box-shadow: none;
}

entry.fpk-path-entry image {
  margin-left: 0;
  margin-right: 7px;
}

entry.fpk-path-entry:focus {
  border-color: rgba(255, 255, 255, 0.18);
}

entry.fpk-search-entry {
  min-height: 26px;
  padding: 0 10px;
  border-radius: 8px;
  background-color: #191c25;
  border: 1px solid rgba(255, 255, 255, 0.10);
  color: #eef0f5;
  font-size: 12.5px;
  box-shadow: none;
}

.fpk-rail {
  padding: 6px 8px 10px 8px;
  background-color: transparent;
}

.fpk-rail-list,
.fpk-rail-list row {
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
}

.fpk-sec-row {
  padding: 12px 0 4px 10px;
}

.fpk-sec-row-first {
  padding: 6px 0 4px 10px;
}

.fpk-sec-lbl {
  color: #646770;
  font-size: 11.5px;
  font-weight: 500;
}

.fpk-rail-list row.fpk-place-row {
  border-radius: 10px;
  margin: 1px 0;
  padding: 6px 10px;
  color: #8e929c;
  font-size: 13.5px;
}

.fpk-rail-list row.fpk-place-row:hover {
  background-color: rgba(255, 255, 255, 0.048);
  color: #c6c9d0;
}

.fpk-rail-list row.fpk-place-row:selected,
.fpk-rail-list row.fpk-place-row:selected:hover {
  background-color: rgba(255, 255, 255, 0.088);
  color: #eef0f5;
  font-weight: 500;
}

.fpk-col-hdr {
  min-height: 32px;
  padding: 0 14px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.055);
  background-color: transparent;
}

button.fpk-col-btn {
  min-height: 26px;
  padding: 0 4px;
  border: none;
  border-radius: 0;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #8e929c;
  font-size: 12px;
  font-weight: 500;
}

button.fpk-col-btn:hover {
  color: #eef0f5;
}

.fpk-col-sep {
  min-width: 1px;
  margin: 6px 8px;
  background-color: rgba(255, 255, 255, 0.055);
}

.fpk-file-list,
.fpk-file-list row {
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
}

.fpk-group-row {
  padding: 10px 14px 4px 14px;
}

.fpk-group-row-sep {
  border-top: 1px solid rgba(255, 255, 255, 0.055);
  margin-top: 4px;
  padding-top: 10px;
}

.fpk-group-lbl {
  color: #7c808c;
  font-size: 11.5px;
  font-weight: 500;
}

.fpk-file-list row.fpk-item-row {
  padding: 4px 14px;
  margin: 0;
  border-radius: 0;
  color: #eef0f5;
  font-size: 13.5px;
}

.fpk-file-list row.fpk-item-row:hover {
  background-color: rgba(255, 255, 255, 0.04);
}

.fpk-file-list row.fpk-item-row:selected,
.fpk-file-list row.fpk-item-row:selected:hover {
  background-color: rgba(255, 255, 255, 0.088);
  color: #ffffff;
}

.fpk-cell-name {
  color: #eef0f5;
  font-size: 13.5px;
}

.fpk-cell-dim {
  color: #9ba0ac;
  font-size: 13px;
}

.fpk-link-tag {
  color: #93bfff;
  font-size: 11px;
  font-weight: 600;
}

.fpk-preview-pane {
  padding: 18px 16px;
  border-left: 1px solid rgba(255, 255, 255, 0.06);
  background-color: rgba(16, 18, 24, 0.65);
}

.fpk-preview-name {
  color: #eef0f5;
  font-size: 13px;
  font-weight: 500;
}

.fpk-preview-meta {
  color: #8e929c;
  font-size: 12px;
}

.fpk-footer {
  min-height: 54px;
  padding: 0 16px;
  background-color: transparent;
}

.fpk-status-lbl {
  color: #8e929c;
  font-size: 12px;
}

.fpk-empty-lbl {
  color: #707480;
  font-size: 13.5px;
  padding: 36px 0;
}

.sh-sq,
.sh-sq:hover,
.sh-sq:active,
button.sh-sq,
button.sh-sq:hover,
button.sh-sq:active,
button.sh-sq.suggested-action,
button.sh-sq.suggested-action:hover,
button.sh-sq.suggested-action:active {
  background-color: transparent;
  background-image: none;
  border-color: transparent;
  box-shadow: none;
}

button.sh-sq {
  min-height: 26px;
  padding: 2px 13px;
  border: none;
  color: #eef0f5;
  font-size: 12.5px;
  font-weight: 500;
}

button.sh-sq image {
  margin-right: 0;
}

button.sh-sq:disabled {
  opacity: 0.48;
  color: #9ba0ac;
}
"#;

#[derive(Clone)]
struct DirItem {
    name: String,
    path: PathBuf,
    is_dir: bool,
    is_symlink: bool,
    size: u64,
    mtime: i64,
    icon_name: String,
    type_label: String,
}

#[derive(Clone)]
struct PlaceEntry {
    label: String,
    icon: String,
    path: Option<PathBuf>, // None => Browse Network action
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortCol {
    DateDesc,
    DateAsc,
    NameAsc,
    NameDesc,
    SizeDesc,
    SizeAsc,
}

struct PickerState {
    opts: PickerOptions,
    window: *mut c_void,
    back_btn: *mut c_void,
    fwd_btn: *mut c_void,
    up_btn: *mut c_void,
    path_entry: *mut c_void,
    search_entry: *mut c_void,
    search_visible: bool,
    rail_list: *mut c_void,
    places: Vec<PlaceEntry>,
    place_row_to_idx: Vec<Option<usize>>,
    file_list: *mut c_void,
    row_to_item: Vec<Option<usize>>,
    items: Vec<DirItem>,
    col_date_btn: *mut c_void,
    col_name_btn: *mut c_void,
    preview_box: *mut c_void,
    preview_img: *mut c_void,
    preview_name: *mut c_void,
    preview_meta: *mut c_void,
    status_lbl: *mut c_void,
    save_entry: *mut c_void,
    filter_btn: *mut c_void,
    accept_btn: *mut c_void,
    filter_active: bool,
    sort: SortCol,
    cur_dir: PathBuf,
    history: Vec<PathBuf>,
    hist_pos: usize,
    selected_path: Option<PathBuf>,
    selected_is_dir: bool,
    result: Option<PathBuf>,
    updating_ui: bool,
    last_click_row: i32,
    last_click_time: u32,
}

fn local_tm(ts: i64) -> PickerTm {
    let mut tm = PickerTm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 1,
        tm_mon: 0,
        tm_year: 70,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: -1,
        tm_gmtoff: 0,
        tm_zone: ptr::null(),
    };
    unsafe {
        picker_localtime_r(&ts, &mut tm);
    }
    tm
}

fn midnight_today(now: i64) -> (PickerTm, i64) {
    let now_tm = local_tm(now);
    let mut mid = PickerTm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: now_tm.tm_mday,
        tm_mon: now_tm.tm_mon,
        tm_year: now_tm.tm_year,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: -1,
        tm_gmtoff: 0,
        tm_zone: ptr::null(),
    };
    let start = unsafe { picker_mktime(&mut mid) };
    (now_tm, start)
}

fn month_short(m: c_int) -> &'static str {
    match m {
        0 => "Jan",
        1 => "Feb",
        2 => "Mar",
        3 => "Apr",
        4 => "May",
        5 => "Jun",
        6 => "Jul",
        7 => "Aug",
        8 => "Sep",
        9 => "Oct",
        10 => "Nov",
        _ => "Dec",
    }
}

fn month_full(m: c_int) -> &'static str {
    match m {
        0 => "January",
        1 => "February",
        2 => "March",
        3 => "April",
        4 => "May",
        5 => "June",
        6 => "July",
        7 => "August",
        8 => "September",
        9 => "October",
        10 => "November",
        _ => "December",
    }
}

fn date_group_label(mtime: i64, now_tm: &PickerTm, today_start: i64) -> String {
    if mtime <= 0 {
        return "Unknown Date".into();
    }
    if mtime >= today_start {
        return "Today".into();
    }
    if mtime >= today_start - 86_400 {
        return "Yesterday".into();
    }
    if mtime >= today_start - 7 * 86_400 {
        return "Previous 7 Days".into();
    }
    if mtime >= today_start - 30 * 86_400 {
        return "Previous 30 Days".into();
    }
    let ftm = local_tm(mtime);
    if ftm.tm_year == now_tm.tm_year {
        format!("{} {}", month_full(ftm.tm_mon), 1900 + ftm.tm_year)
    } else {
        format!("{}", 1900 + ftm.tm_year)
    }
}

fn format_semantic_date(mtime: i64, now: i64, now_tm: &PickerTm) -> String {
    if mtime <= 0 {
        return "Unknown".into();
    }
    let age = now - mtime;
    if (0..60).contains(&age) {
        return "Just now".into();
    }
    if (60..3600).contains(&age) {
        return format!("{} min ago", age / 60);
    }
    let ftm = local_tm(mtime);
    let (hr12, ampm) = match ftm.tm_hour {
        0 => (12, "AM"),
        1..=11 => (ftm.tm_hour, "AM"),
        12 => (12, "PM"),
        h => (h - 12, "PM"),
    };
    if ftm.tm_year == now_tm.tm_year {
        format!(
            "{} {}, {}:{:02} {}",
            month_short(ftm.tm_mon),
            ftm.tm_mday,
            hr12,
            ftm.tm_min,
            ampm
        )
    } else {
        format!(
            "{} {}, {}, {}:{:02} {}",
            month_short(ftm.tm_mon),
            ftm.tm_mday,
            1900 + ftm.tm_year,
            hr12,
            ftm.tm_min,
            ampm
        )
    }
}

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GiB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn classify_file(path: &Path, is_dir: bool, is_symlink: bool, target: &str) -> (String, String) {
    if is_dir {
        let ty = if is_symlink && !target.is_empty() {
            format!("Folder (link to {target})")
        } else {
            "Folder".into()
        };
        return ("folder".into(), ty);
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let (icon, ty) = match ext.as_str() {
        "png" => ("image-x-generic", "PNG image"),
        "jpg" | "jpeg" => ("image-x-generic", "JPEG image"),
        "webp" => ("image-x-generic", "WebP image"),
        "gif" => ("image-x-generic", "GIF image"),
        "svg" => ("image-x-generic", "SVG image"),
        "bmp" => ("image-x-generic", "BMP image"),
        "pdf" => ("application-pdf", "PDF document"),
        "md" | "markdown" => ("text-markdown", "Markdown document"),
        "txt" | "log" => ("text-x-generic", "Plain text document"),
        "rs" => ("text-x-script", "Rust source"),
        "c" | "h" | "cpp" => ("text-x-csrc", "C/C++ source"),
        "py" => ("text-x-python", "Python script"),
        "sh" | "zsh" | "bash" => ("application-x-shellscript", "Shell script"),
        "json" => ("application-json", "JSON document"),
        "toml" | "yaml" | "yml" | "ini" => ("application-x-yaml", "Configuration file"),
        "zip" | "tar" | "gz" | "xz" | "zst" | "bz2" => ("application-x-archive", "Archive"),
        "mp4" | "mkv" | "webm" | "mov" => ("video-x-generic", "Video"),
        "mp3" | "flac" | "ogg" | "wav" => ("audio-x-generic", "Audio"),
        "desktop" => ("application-x-executable", "Desktop entry"),
        _ => ("text-x-generic", "File"),
    };
    let label = if is_symlink && !target.is_empty() {
        format!("{ty} (link)")
    } else {
        ty.into()
    };
    (icon.into(), label)
}

fn is_image_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg")
    )
}

fn build_sidebar(st: &mut PickerState) {
    clear_box(st.rail_list);
    st.places.clear();
    st.place_row_to_idx.clear();

    let home = PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/root".into()));
    let dl = home.join("Downloads");
    let pics = home.join("Pictures");
    let _ = fs::create_dir_all(&dl);

    let mut sections: Vec<(&str, Vec<PlaceEntry>)> = Vec::new();

    // Exact same Places section as Thunar (+ Pictures for quick wallpaper access)
    let mut places = vec![
        PlaceEntry {
            label: "Home".into(),
            icon: "user-home".into(),
            path: Some(home.clone()),
        },
        PlaceEntry {
            label: "Downloads".into(),
            icon: "folder-download".into(),
            path: Some(dl),
        },
    ];
    if pics.is_dir() {
        places.push(PlaceEntry {
            label: "Pictures".into(),
            icon: "folder-pictures".into(),
            path: Some(pics),
        });
    }
    places.push(PlaceEntry {
        label: "Applications".into(),
        icon: "folder-applications".into(),
        path: Some(PathBuf::from("/usr/share/applications")),
    });
    sections.push(("Places", places));

    // Exact same Devices section as Thunar
    sections.push((
        "Devices",
        vec![PlaceEntry {
            label: "File System".into(),
            icon: "drive-harddisk".into(),
            path: Some(PathBuf::from("/")),
        }],
    ));

    // Exact same Network section as Thunar (live mounted SMB3 drives + Browse Network)
    let mut net_places = Vec::new();
    if let Ok(mounts) = netfs::list_mounts() {
        for m in mounts.into_iter().filter(|m| m.mounted) {
            net_places.push(PlaceEntry {
                label: m.label,
                icon: "folder-remote".into(),
                path: Some(PathBuf::from(m.mount_point)),
            });
        }
    }
    net_places.push(PlaceEntry {
        label: "Browse Network".into(),
        icon: "network-workgroup".into(),
        path: None,
    });
    sections.push(("Network", net_places));

    unsafe {
        for (s_idx, (sec_name, entries)) in sections.into_iter().enumerate() {
            let hdr_row = gtk_list_box_row_new();
            gtk_list_box_row_set_selectable(hdr_row, 0);
            gtk_list_box_row_set_activatable(hdr_row, 0);
            let hbox = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
            add_class(hbox, if s_idx == 0 { "fpk-sec-row-first" } else { "fpk-sec-row" });
            gtk_box_pack_start(hbox, make_label(sec_name, "fpk-sec-lbl"), 0, 0, 0);
            gtk_container_add(hdr_row, hbox);
            gtk_container_add(st.rail_list, hdr_row);
            st.place_row_to_idx.push(None);

            for e in entries {
                let idx = st.places.len();
                let row = gtk_list_box_row_new();
                add_class(row, "fpk-place-row");
                let rbox = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                let ico = make_icon(&e.icon, 16);
                let lbl = make_label(&e.label, "");
                gtk_label_set_ellipsize(lbl, 3);
                gtk_box_pack_start(rbox, ico, 0, 0, 0);
                gtk_box_pack_start(rbox, lbl, 1, 1, 0);
                gtk_container_add(row, rbox);
                gtk_container_add(st.rail_list, row);
                st.places.push(e);
                st.place_row_to_idx.push(Some(idx));
            }
        }
        gtk_widget_show_all(st.rail_list);
    }
}

fn sync_sidebar_selection(st: &mut PickerState) {
    st.updating_ui = true;
    unsafe {
        for (row_i, slot) in st.place_row_to_idx.iter().enumerate() {
            if let Some(p_idx) = slot {
                if st.places[*p_idx].path.as_deref() == Some(st.cur_dir.as_path()) {
                    // Find matching GtkListBoxRow child
                    let children = gtk_container_get_children(st.rail_list);
                    let mut cur = children;
                    let mut k = 0usize;
                    while !cur.is_null() {
                        if k == row_i {
                            gtk_list_box_select_row(st.rail_list, (*cur).data);
                            break;
                        }
                        cur = (*cur).next;
                        k += 1;
                    }
                    if !children.is_null() {
                        g_list_free(children);
                    }
                    st.updating_ui = false;
                    return;
                }
            }
        }
        gtk_list_box_select_row(st.rail_list, ptr::null_mut());
    }
    st.updating_ui = false;
}

fn update_nav_buttons(st: &PickerState) {
    unsafe {
        gtk_widget_set_sensitive(st.back_btn, if st.hist_pos > 0 { 1 } else { 0 });
        gtk_widget_set_sensitive(
            st.fwd_btn,
            if st.hist_pos + 1 < st.history.len() { 1 } else { 0 },
        );
        gtk_widget_set_sensitive(
            st.up_btn,
            if st.cur_dir.parent().is_some() { 1 } else { 0 },
        );
    }
}

fn update_accept_sensitivity(st: &PickerState) {
    let enabled = match st.opts.mode {
        PickerMode::SelectFolder => true,
        PickerMode::SaveFile => !get_entry_text(st.save_entry).trim().is_empty(),
        PickerMode::OpenFile => st.selected_path.is_some() && !st.selected_is_dir,
    };
    unsafe {
        gtk_widget_set_sensitive(st.accept_btn, if enabled { 1 } else { 0 });
    }
}

fn update_preview(st: &PickerState) {
    if !st.opts.show_image_preview {
        return;
    }
    unsafe {
        let Some(ref p) = st.selected_path else {
            gtk_widget_set_visible(st.preview_box, 0);
            return;
        };
        if st.selected_is_dir || !is_image_path(p) {
            gtk_widget_set_visible(st.preview_box, 0);
            return;
        }
        let pc = cstr(&p.to_string_lossy());
        let mut w: c_int = 0;
        let mut h: c_int = 0;
        let info = gdk_pixbuf_get_file_info(pc.as_ptr(), &mut w, &mut h);
        let pb = if !info.is_null() {
            gdk_pixbuf_new_from_file_at_scale(pc.as_ptr(), 248, 180, 1, ptr::null_mut())
        } else {
            ptr::null_mut()
        };
        if pb.is_null() {
            gtk_widget_set_visible(st.preview_box, 0);
            return;
        }
        gtk_image_set_from_pixbuf(st.preview_img, pb);
        g_object_unref(pb);
        let fname = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let sz = fs::metadata(p).map(|m| format_size(m.len())).unwrap_or_default();
        set_label(st.preview_name, &fname);
        set_label(st.preview_meta, &format!("{w} × {h}  ·  {sz}"));
        gtk_widget_set_visible(st.preview_box, 1);
    }
}

fn load_directory(st: &mut PickerState) {
    st.items.clear();
    st.row_to_item.clear();
    st.selected_path = None;
    st.selected_is_dir = false;
    clear_box(st.file_list);

    let search_q = if st.search_visible {
        get_entry_text(st.search_entry).trim().to_ascii_lowercase()
    } else {
        String::new()
    };

    let mut folder_count = 0usize;
    let mut file_count = 0usize;
    let mut file_bytes = 0u64;

    if let Ok(rd) = fs::read_dir(&st.cur_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if !search_q.is_empty() && !name.to_ascii_lowercase().contains(&search_q) {
                continue;
            }
            let path = entry.path();
            let lmeta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let is_symlink = lmeta.file_type().is_symlink();
            let symlink_target = if is_symlink {
                fs::read_link(&path)
                    .map(|t| t.to_string_lossy().into_owned())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let meta = fs::metadata(&path).unwrap_or(lmeta);
            let is_dir = meta.is_dir();

            if !is_dir && st.opts.mode == PickerMode::SelectFolder {
                continue;
            }
            if !is_dir && st.filter_active && !st.opts.filter_exts.is_empty() {
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if !st.opts.filter_exts.iter().any(|e| e == &ext) {
                    continue;
                }
            }

            let size = if is_dir { 0 } else { meta.len() };
            let mtime = meta.mtime();
            let (icon_name, type_label) = classify_file(&path, is_dir, is_symlink, &symlink_target);
            if is_dir {
                folder_count += 1;
            } else {
                file_count += 1;
                file_bytes += size;
            }
            st.items.push(DirItem {
                name,
                path,
                is_dir,
                is_symlink,
                size,
                mtime,
                icon_name,
                type_label,
            });
        }
    }

    match st.sort {
        SortCol::DateDesc => st.items.sort_by(|a, b| {
            b.mtime
                .cmp(&a.mtime)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        SortCol::DateAsc => st.items.sort_by(|a, b| {
            a.mtime
                .cmp(&b.mtime)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        SortCol::NameAsc => st
            .items
            .sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        SortCol::NameDesc => st
            .items
            .sort_by(|a, b| b.name.to_lowercase().cmp(&a.name.to_lowercase())),
        SortCol::SizeDesc => st.items.sort_by(|a, b| {
            b.size
                .cmp(&a.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
        SortCol::SizeAsc => st.items.sort_by(|a, b| {
            a.size
                .cmp(&b.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        }),
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (now_tm, today_start) = midnight_today(now);
    let use_date_groups = matches!(st.sort, SortCol::DateDesc | SortCol::DateAsc);

    // Update column header arrows
    set_label_on_btn(
        st.col_date_btn,
        match st.sort {
            SortCol::DateDesc => "Date Modified  ⌃",
            SortCol::DateAsc => "Date Modified  ⌄",
            _ => "Date Modified",
        },
    );
    set_label_on_btn(
        st.col_name_btn,
        match st.sort {
            SortCol::NameAsc => "Name  ⌃",
            SortCol::NameDesc => "Name  ⌄",
            _ => "Name",
        },
    );

    unsafe {
        if st.items.is_empty() {
            let empty_row = gtk_list_box_row_new();
            gtk_list_box_row_set_selectable(empty_row, 0);
            gtk_list_box_row_set_activatable(empty_row, 0);
            let lbl = make_label(
                if !search_q.is_empty() {
                    "No matching files"
                } else if st.filter_active && !st.opts.filter_exts.is_empty() {
                    "No matching files in this folder"
                } else {
                    "Folder is empty"
                },
                "fpk-empty-lbl",
            );
            gtk_widget_set_halign(lbl, GTK_ALIGN_CENTER);
            gtk_container_add(empty_row, lbl);
            gtk_container_add(st.file_list, empty_row);
            st.row_to_item.push(None);
        } else {
            let mut last_group = String::new();
            for (idx, it) in st.items.iter().enumerate() {
                if use_date_groups {
                    let grp = date_group_label(it.mtime, &now_tm, today_start);
                    if grp != last_group {
                        let g_row = gtk_list_box_row_new();
                        gtk_list_box_row_set_selectable(g_row, 0);
                        gtk_list_box_row_set_activatable(g_row, 0);
                        let g_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
                        add_class(g_box, "fpk-group-row");
                        if !last_group.is_empty() {
                            add_class(g_box, "fpk-group-row-sep");
                        }
                        gtk_box_pack_start(g_box, make_label(&grp, "fpk-group-lbl"), 0, 0, 0);
                        gtk_container_add(g_row, g_box);
                        gtk_container_add(st.file_list, g_row);
                        st.row_to_item.push(None);
                        last_group = grp;
                    }
                }

                let row = gtk_list_box_row_new();
                add_class(row, "fpk-item-row");
                let h = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);

                // Column 1: Icon + Name (expands)
                let name_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
                let ico = make_icon(&it.icon_name, 16);
                gtk_box_pack_start(name_box, ico, 0, 0, 0);
                let nl = make_label(&it.name, "fpk-cell-name");
                gtk_label_set_ellipsize(nl, 3);
                gtk_box_pack_start(name_box, nl, 1, 1, 0);
                if it.is_symlink {
                    let link_lbl = make_label("↗", "fpk-link-tag");
                    gtk_box_pack_start(name_box, link_lbl, 0, 0, 0);
                }
                gtk_box_pack_start(h, name_box, 1, 1, 0);

                // Column 2: Size (78px right-aligned)
                let sz_txt = if it.is_dir { String::new() } else { format_size(it.size) };
                let sz_lbl = make_label(&sz_txt, "fpk-cell-dim");
                gtk_label_set_xalign(sz_lbl, 1.0);
                gtk_widget_set_size_request(sz_lbl, 76, -1);
                gtk_widget_set_margin_end(sz_lbl, 16);
                gtk_box_pack_start(h, sz_lbl, 0, 0, 0);

                // Column 3: Type (156px)
                let ty_lbl = make_label(&it.type_label, "fpk-cell-dim");
                gtk_label_set_ellipsize(ty_lbl, 3);
                gtk_widget_set_size_request(ty_lbl, 154, -1);
                gtk_widget_set_margin_end(ty_lbl, 12);
                gtk_box_pack_start(h, ty_lbl, 0, 0, 0);

                // Column 4: Semantic / locale Date Modified (128px)
                let dt_txt = format_semantic_date(it.mtime, now, &now_tm);
                let dt_lbl = make_label(&dt_txt, "fpk-cell-dim");
                gtk_widget_set_size_request(dt_lbl, 128, -1);
                gtk_box_pack_start(h, dt_lbl, 0, 0, 0);

                gtk_container_add(row, h);
                gtk_container_add(st.file_list, row);
                st.row_to_item.push(Some(idx));
            }
        }
        gtk_widget_show_all(st.file_list);
    }

    // Status bar text matching Thunar's format
    let status = match (folder_count, file_count) {
        (0, 0) => "Empty folder".to_string(),
        (f, 0) => format!("{f} {}", if f == 1 { "folder" } else { "folders" }),
        (0, n) => format!(
            "{n} {}: {}",
            if n == 1 { "file" } else { "files" },
            format_size(file_bytes)
        ),
        (f, n) => format!(
            "{f} {}  |  {n} {}: {}",
            if f == 1 { "folder" } else { "folders" },
            if n == 1 { "file" } else { "files" },
            format_size(file_bytes)
        ),
    };
    set_label(st.status_lbl, &status);

    // Update path entry
    st.updating_ui = true;
    let mut disp = st.cur_dir.to_string_lossy().into_owned();
    if !disp.ends_with('/') {
        disp.push('/');
    }
    set_entry_text(st.path_entry, &disp);
    st.updating_ui = false;

    update_nav_buttons(st);
    sync_sidebar_selection(st);
    update_preview(st);
    update_accept_sensitivity(st);
}

fn set_label_on_btn(btn: *mut c_void, text: &str) {
    let c = cstr(text);
    unsafe { gtk_button_set_label(btn, c.as_ptr()) };
}

fn navigate_to(st: &mut PickerState, dir: PathBuf, record_history: bool) {
    if !dir.is_dir() {
        return;
    }
    let canon = fs::canonicalize(&dir).unwrap_or(dir);
    if record_history && st.cur_dir != canon {
        st.history.truncate(st.hist_pos + 1);
        st.history.push(canon.clone());
        st.hist_pos = st.history.len() - 1;
    }
    st.cur_dir = canon;
    load_directory(st);
}

fn confirm_selection(st: &mut PickerState) {
    match st.opts.mode {
        PickerMode::SelectFolder => {
            if let Some(ref p) = st.selected_path {
                if st.selected_is_dir {
                    st.result = Some(p.clone());
                    unsafe { gtk_main_quit() };
                    return;
                }
            }
            st.result = Some(st.cur_dir.clone());
            unsafe { gtk_main_quit() };
        }
        PickerMode::SaveFile => {
            let name = get_entry_text(st.save_entry).trim().to_string();
            if name.is_empty() {
                return;
            }
            let target = if Path::new(&name).is_absolute() {
                PathBuf::from(name)
            } else {
                st.cur_dir.join(name)
            };
            st.result = Some(target);
            unsafe { gtk_main_quit() };
        }
        PickerMode::OpenFile => {
            if let Some(ref p) = st.selected_path {
                if st.selected_is_dir {
                    let target = p.clone();
                    navigate_to(st, target, true);
                } else {
                    st.result = Some(p.clone());
                    unsafe { gtk_main_quit() };
                }
            }
        }
    }
}

// ---- GTK Callbacks ----

extern "C" fn on_picker_destroy(_w: *mut c_void, _d: *mut c_void) {
    unsafe { gtk_main_quit() };
}

extern "C" fn on_picker_cancel(_btn: *mut c_void, _d: *mut c_void) {
    unsafe { gtk_main_quit() };
}

extern "C" fn on_picker_accept(_btn: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    confirm_selection(st);
}

extern "C" fn on_picker_drag(_w: *mut c_void, ev: *mut GdkEventButton, data: *mut c_void) -> c_int {
    let st = unsafe { &*(data as *const PickerState) };
    let e = unsafe { &*ev };
    if e.typ == GDK_BUTTON_PRESS && e.button == 1 {
        unsafe {
            gtk_window_begin_move_drag(
                st.window,
                e.button as c_int,
                e.x_root.round() as c_int,
                e.y_root.round() as c_int,
                e.time,
            );
        }
        return 1;
    }
    0
}

extern "C" fn on_picker_key(_w: *mut c_void, ev: *mut GdkEventKey, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PickerState) };
    let e = unsafe { &*ev };
    if e.keyval == GDK_KEY_ESCAPE {
        if st.search_visible {
            st.search_visible = false;
            set_entry_text(st.search_entry, "");
            unsafe { gtk_widget_set_visible(st.search_entry, 0) };
            load_directory(st);
            return 1;
        }
        unsafe { gtk_main_quit() };
        return 1;
    }
    if (e.state & GDK_CONTROL_MASK) != 0 && e.keyval == GDK_KEY_F {
        st.search_visible = !st.search_visible;
        unsafe {
            gtk_widget_set_visible(st.search_entry, if st.search_visible { 1 } else { 0 });
            if st.search_visible {
                gtk_widget_grab_focus(st.search_entry);
            }
        }
        return 1;
    }
    if (e.state & GDK_CONTROL_MASK) != 0 && (e.keyval == GDK_KEY_W || e.keyval == GDK_KEY_Q) {
        unsafe { gtk_main_quit() };
        return 1;
    }
    0
}

extern "C" fn on_back_clicked(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    if st.hist_pos > 0 {
        st.hist_pos -= 1;
        let dir = st.history[st.hist_pos].clone();
        navigate_to(st, dir, false);
    }
}

extern "C" fn on_fwd_clicked(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    if st.hist_pos + 1 < st.history.len() {
        st.hist_pos += 1;
        let dir = st.history[st.hist_pos].clone();
        navigate_to(st, dir, false);
    }
}

extern "C" fn on_up_clicked(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    if let Some(p) = st.cur_dir.parent().map(PathBuf::from) {
        navigate_to(st, p, true);
    }
}

extern "C" fn on_home_clicked(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    let home = PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/root".into()));
    navigate_to(st, home, true);
}

extern "C" fn on_search_btn_clicked(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    st.search_visible = !st.search_visible;
    unsafe {
        gtk_widget_set_visible(st.search_entry, if st.search_visible { 1 } else { 0 });
        if st.search_visible {
            gtk_widget_grab_focus(st.search_entry);
        } else {
            set_entry_text(st.search_entry, "");
            load_directory(st);
        }
    }
}

extern "C" fn on_search_changed(_e: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    if st.search_visible {
        load_directory(st);
    }
}

extern "C" fn on_path_activate(_e: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    let txt = get_entry_text(st.path_entry).trim().to_string();
    let expanded = if let Some(rest) = txt.strip_prefix("~/") {
        PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/root".into())).join(rest)
    } else if txt == "~" {
        PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/root".into()))
    } else {
        PathBuf::from(txt)
    };
    if expanded.is_dir() {
        navigate_to(st, expanded, true);
    } else if expanded.is_file() && st.opts.mode == PickerMode::OpenFile {
        st.result = Some(expanded);
        unsafe { gtk_main_quit() };
    }
}

extern "C" fn on_save_entry_changed(_e: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    update_accept_sensitivity(st);
}

extern "C" fn on_save_entry_activate(_e: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    confirm_selection(st);
}

extern "C" fn on_place_selected(_lb: *mut c_void, row: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    if st.updating_ui || row.is_null() {
        return;
    }
    let idx = unsafe { gtk_list_box_row_get_index(row) } as usize;
    if let Some(Some(p_idx)) = st.place_row_to_idx.get(idx).copied() {
        match st.places[p_idx].path.clone() {
            Some(dir) => navigate_to(st, dir, true),
            None => {
                // Browse Network -> open Ferrite Settings Network pane
                let _ = Command::new("ferrite-settings")
                    .args(["--page", "network"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                sync_sidebar_selection(st);
            }
        }
    }
}

extern "C" fn on_file_selected(_lb: *mut c_void, row: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    if row.is_null() {
        st.selected_path = None;
        st.selected_is_dir = false;
        update_preview(st);
        update_accept_sensitivity(st);
        return;
    }
    let row_i = unsafe { gtk_list_box_row_get_index(row) } as usize;
    if let Some(Some(it_idx)) = st.row_to_item.get(row_i).copied() {
        let it = st.items[it_idx].clone();
        st.selected_path = Some(it.path.clone());
        st.selected_is_dir = it.is_dir;
        if st.opts.mode == PickerMode::SaveFile && !it.is_dir {
            set_entry_text(st.save_entry, &it.name);
        }
        update_preview(st);
        update_accept_sensitivity(st);
    }
}

extern "C" fn on_file_activated(_lb: *mut c_void, row: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    if row.is_null() {
        return;
    }
    let row_i = unsafe { gtk_list_box_row_get_index(row) } as usize;
    if let Some(Some(it_idx)) = st.row_to_item.get(row_i).copied() {
        let it = st.items[it_idx].clone();
        if it.is_dir {
            navigate_to(st, it.path, true);
        } else {
            st.selected_path = Some(it.path);
            st.selected_is_dir = false;
            confirm_selection(st);
        }
    }
}

extern "C" fn on_file_list_button(
    _w: *mut c_void,
    ev: *mut GdkEventButton,
    data: *mut c_void,
) -> c_int {
    let st = unsafe { &mut *(data as *mut PickerState) };
    let e = unsafe { &*ev };
    if e.typ == GDK_2BUTTON_PRESS && e.button == 1 {
        if let Some(ref p) = st.selected_path.clone() {
            if st.selected_is_dir {
                navigate_to(st, p.clone(), true);
            } else {
                confirm_selection(st);
            }
            return 1;
        }
    }
    let _ = (st.last_click_row, st.last_click_time);
    0
}

extern "C" fn on_col_name_clicked(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    st.sort = if st.sort == SortCol::NameAsc {
        SortCol::NameDesc
    } else {
        SortCol::NameAsc
    };
    load_directory(st);
}

extern "C" fn on_col_size_clicked(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    st.sort = if st.sort == SortCol::SizeDesc {
        SortCol::SizeAsc
    } else {
        SortCol::SizeDesc
    };
    load_directory(st);
}

extern "C" fn on_col_date_clicked(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    st.sort = if st.sort == SortCol::DateDesc {
        SortCol::DateAsc
    } else {
        SortCol::DateDesc
    };
    load_directory(st);
}

extern "C" fn on_filter_toggled(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PickerState) };
    st.filter_active = !st.filter_active;
    let lbl = if st.filter_active {
        st.opts.filter_label.clone()
    } else {
        "All Files".to_string()
    };
    set_icon_btn_label(st.filter_btn, &lbl);
    load_directory(st);
}

pub fn run_file_picker(opts: PickerOptions) -> Option<PathBuf> {
    unsafe {
        let prg = cstr("ferrite-picker");
        let app_name = cstr(&opts.title);
        g_set_prgname(prg.as_ptr());
        g_set_application_name(app_name.as_ptr());

        let mut argc: c_int = 0;
        let mut argv: *mut *mut c_char = ptr::null_mut();
        gtk_init(&mut argc, &mut argv);
        init_ferrite_icon_paths();

        let full_css = format!("{THEME_CSS}\n{PICKER_CSS}");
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
        add_class(window, "ferrite-picker");
        let title_c = cstr(&opts.title);
        gtk_window_set_title(window, title_c.as_ptr());
        let icon_c = cstr("ferrite-files");
        gtk_window_set_icon_name(window, icon_c.as_ptr());
        gtk_window_set_default_size(
            window,
            920 + WINDOW_SHADOW_PAD * 2,
            590 + WINDOW_SHADOW_PAD * 2,
        );
        gtk_window_set_resizable(window, 1);

        let root_v = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_container_add(window, root_v);

        // ---- Top Bar (exact Thunar navigation + recessed pathbar + search + close) ----
        let top_ebox = gtk_event_box_new();
        gtk_widget_add_events(top_ebox, GDK_BUTTON_PRESS_MASK);
        let topbar = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 4);
        add_class(topbar, "fpk-topbar");
        gtk_container_add(top_ebox, topbar);

        let back_btn = gtk_button_new();
        add_class(back_btn, "fpk-nav-btn");
        gtk_widget_set_size_request(back_btn, 28, 28);
        gtk_widget_set_valign(back_btn, GTK_ALIGN_CENTER);
        gtk_button_set_image(back_btn, make_icon("go-previous-symbolic", 15));
        let fwd_btn = gtk_button_new();
        add_class(fwd_btn, "fpk-nav-btn");
        gtk_widget_set_size_request(fwd_btn, 28, 28);
        gtk_widget_set_valign(fwd_btn, GTK_ALIGN_CENTER);
        gtk_button_set_image(fwd_btn, make_icon("go-next-symbolic", 15));
        let up_btn = gtk_button_new();
        add_class(up_btn, "fpk-nav-btn");
        gtk_widget_set_size_request(up_btn, 28, 28);
        gtk_widget_set_valign(up_btn, GTK_ALIGN_CENTER);
        gtk_button_set_image(up_btn, make_icon("go-up-symbolic", 15));
        let home_btn = gtk_button_new();
        add_class(home_btn, "fpk-nav-btn");
        gtk_widget_set_size_request(home_btn, 28, 28);
        gtk_widget_set_valign(home_btn, GTK_ALIGN_CENTER);
        gtk_button_set_image(home_btn, make_icon("go-home-symbolic", 15));

        gtk_box_pack_start(topbar, back_btn, 0, 0, 0);
        gtk_box_pack_start(topbar, fwd_btn, 0, 0, 0);
        gtk_box_pack_start(topbar, up_btn, 0, 0, 0);
        gtk_box_pack_start(topbar, home_btn, 0, 0, 0);

        let path_entry = gtk_entry_new();
        add_class(path_entry, "fpk-path-entry");
        let pi = cstr("folder-symbolic");
        gtk_entry_set_icon_from_icon_name(path_entry, 0, pi.as_ptr());
        gtk_widget_set_size_request(path_entry, -1, 28);
        gtk_widget_set_margin_start(path_entry, 14);
        gtk_widget_set_margin_end(path_entry, 12);
        gtk_widget_set_valign(path_entry, GTK_ALIGN_CENTER);
        gtk_box_pack_start(topbar, path_entry, 1, 1, 0);

        let search_entry = gtk_entry_new();
        add_class(search_entry, "fpk-search-entry");
        let sph = cstr("Filter files…");
        gtk_entry_set_placeholder_text(search_entry, sph.as_ptr());
        gtk_widget_set_size_request(search_entry, 170, 28);
        gtk_widget_set_margin_end(search_entry, 8);
        gtk_widget_set_valign(search_entry, GTK_ALIGN_CENTER);
        gtk_widget_set_no_show_all(search_entry, 1);
        gtk_widget_set_visible(search_entry, 0);
        gtk_box_pack_start(topbar, search_entry, 0, 0, 0);

        let search_btn = gtk_button_new();
        add_class(search_btn, "fpk-nav-btn");
        gtk_widget_set_size_request(search_btn, 28, 28);
        gtk_widget_set_valign(search_btn, GTK_ALIGN_CENTER);
        gtk_button_set_image(search_btn, make_icon("edit-find-symbolic", 15));
        let close_btn = gtk_button_new();
        add_class(close_btn, "fpk-close-btn");
        gtk_widget_set_size_request(close_btn, 28, 28);
        gtk_widget_set_valign(close_btn, GTK_ALIGN_CENTER);
        gtk_widget_set_margin_start(close_btn, 4);
        gtk_button_set_image(close_btn, make_icon("window-close-symbolic", 14));
        gtk_box_pack_end(topbar, close_btn, 0, 0, 0);
        gtk_box_pack_end(topbar, search_btn, 0, 0, 0);

        gtk_box_pack_start(root_v, top_ebox, 0, 0, 0);

        // ---- Body Split: Left Places/Devices/Network Rail + Right Details View ----
        let body_h = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        gtk_box_pack_start(root_v, body_h, 1, 1, 0);

        // Left Rail (200px, exact Thunar Places / Devices / Network)
        let rail = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(rail, "fpk-rail");
        gtk_widget_set_size_request(rail, 200, -1);
        let rail_scroll = gtk_scrolled_window_new(ptr::null_mut(), ptr::null_mut());
        gtk_scrolled_window_set_policy(rail_scroll, GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
        let rail_list = gtk_list_box_new();
        add_class(rail_list, "fpk-rail-list");
        gtk_list_box_set_selection_mode(rail_list, GTK_SELECTION_SINGLE);
        gtk_container_add(rail_scroll, rail_list);
        gtk_box_pack_start(rail, rail_scroll, 1, 1, 0);
        gtk_box_pack_start(body_h, rail, 0, 0, 0);

        // Right Pane: Columns + List + Optional Preview + Footer Bar
        let right_v = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(body_h, right_v, 1, 1, 0);

        let main_h = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        gtk_box_pack_start(right_v, main_h, 1, 1, 0);

        let list_v = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(main_h, list_v, 1, 1, 0);

        // Exact Thunar Column Header Row (Name | Size | Type | Date Modified)
        let col_hdr = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        add_class(col_hdr, "fpk-col-hdr");

        let col_name_btn = gtk_button_new_with_label(cstr("Name").as_ptr());
        add_class(col_name_btn, "fpk-col-btn");
        gtk_widget_set_halign(col_name_btn, GTK_ALIGN_START);
        gtk_widget_set_valign(col_name_btn, GTK_ALIGN_CENTER);
        let col_size_btn = gtk_button_new_with_label(cstr("Size").as_ptr());
        add_class(col_size_btn, "fpk-col-btn");
        gtk_widget_set_valign(col_size_btn, GTK_ALIGN_CENTER);
        gtk_widget_set_size_request(col_size_btn, 76, -1);
        gtk_widget_set_margin_end(col_size_btn, 16);
        let col_type_lbl = make_label("Type", "fpk-status-lbl");
        gtk_widget_set_valign(col_type_lbl, GTK_ALIGN_CENTER);
        gtk_widget_set_size_request(col_type_lbl, 154, -1);
        gtk_widget_set_margin_end(col_type_lbl, 12);
        let col_date_btn = gtk_button_new_with_label(cstr("Date Modified  ⌃").as_ptr());
        add_class(col_date_btn, "fpk-col-btn");
        gtk_widget_set_valign(col_date_btn, GTK_ALIGN_CENTER);
        gtk_widget_set_size_request(col_date_btn, 128, -1);

        gtk_box_pack_start(col_hdr, col_name_btn, 1, 1, 0);
        gtk_box_pack_start(col_hdr, col_size_btn, 0, 0, 0);
        gtk_box_pack_start(col_hdr, col_type_lbl, 0, 0, 0);
        gtk_box_pack_start(col_hdr, col_date_btn, 0, 0, 0);
        gtk_box_pack_start(list_v, col_hdr, 0, 0, 0);

        // Scrollable File List (Finder Date Groups + Folders & Files together)
        let list_scroll = gtk_scrolled_window_new(ptr::null_mut(), ptr::null_mut());
        gtk_scrolled_window_set_policy(list_scroll, GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
        let file_list = gtk_list_box_new();
        add_class(file_list, "fpk-file-list");
        gtk_list_box_set_selection_mode(file_list, GTK_SELECTION_SINGLE);
        gtk_list_box_set_activate_on_single_click(file_list, 0);
        gtk_widget_add_events(file_list, GDK_BUTTON_PRESS_MASK);
        gtk_container_add(list_scroll, file_list);
        gtk_box_pack_start(list_v, list_scroll, 1, 1, 0);

        // Live Image Preview Rail (auto-shown when selecting an image)
        let preview_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
        add_class(preview_box, "fpk-preview-pane");
        gtk_widget_set_size_request(preview_box, 280, -1);
        let pv_center = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
        gtk_widget_set_valign(pv_center, GTK_ALIGN_CENTER);
        let preview_img = gtk_image_new();
        gtk_widget_set_halign(preview_img, GTK_ALIGN_CENTER);
        let preview_name = make_label("", "fpk-preview-name");
        gtk_widget_set_halign(preview_name, GTK_ALIGN_CENTER);
        gtk_label_set_ellipsize(preview_name, 3);
        let preview_meta = make_label("", "fpk-preview-meta");
        gtk_widget_set_halign(preview_meta, GTK_ALIGN_CENTER);
        gtk_box_pack_start(pv_center, preview_img, 0, 0, 0);
        gtk_box_pack_start(pv_center, preview_name, 0, 0, 0);
        gtk_box_pack_start(pv_center, preview_meta, 0, 0, 0);
        gtk_box_pack_start(preview_box, pv_center, 1, 1, 0);
        gtk_widget_show_all(preview_box);
        gtk_widget_set_no_show_all(preview_box, 1);
        gtk_widget_set_visible(preview_box, 0);
        gtk_box_pack_end(main_h, preview_box, 0, 0, 0);

        // ---- Bottom Status & Action Bar (exact Thunar hairline + Ferrite squircle CTAs) ----
        let footer = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        add_class(footer, "fpk-footer");
        let status_lbl = make_label("", "fpk-status-lbl");
        gtk_widget_set_valign(status_lbl, GTK_ALIGN_CENTER);
        gtk_box_pack_start(footer, status_lbl, 1, 1, 0);

        let save_entry = gtk_entry_new();
        add_class(save_entry, "fpk-path-entry");
        let sv_ph = cstr("File name…");
        gtk_entry_set_placeholder_text(save_entry, sv_ph.as_ptr());
        gtk_widget_set_size_request(save_entry, 220, 28);
        gtk_widget_set_valign(save_entry, GTK_ALIGN_CENTER);
        if opts.mode == PickerMode::SaveFile {
            set_entry_text(save_entry, &opts.default_name);
            gtk_box_pack_start(footer, save_entry, 0, 0, 0);
        } else {
            gtk_widget_set_no_show_all(save_entry, 1);
            gtk_widget_set_visible(save_entry, 0);
        }

        let has_filter = !opts.filter_exts.is_empty();
        let filter_lbl = if has_filter {
            opts.filter_label.clone()
        } else {
            "All Files".to_string()
        };
        let filter_btn = make_icon_button("", &filter_lbl, None);
        attach_squircle(filter_btn, SquircleKind::Button);
        gtk_widget_set_valign(filter_btn, GTK_ALIGN_CENTER);
        let cancel_btn = make_icon_button("", "Cancel", None);
        attach_squircle(cancel_btn, SquircleKind::Button);
        gtk_widget_set_valign(cancel_btn, GTK_ALIGN_CENTER);

        let accept_btn = make_icon_button("ferrite-check-symbolic", &opts.accept_label, Some("suggested-action"));
        attach_squircle(accept_btn, SquircleKind::Cta);
        gtk_widget_set_valign(accept_btn, GTK_ALIGN_CENTER);

        // Pack right-to-left so visual order is: [Filter]  [Cancel]  [Accept]
        gtk_box_pack_end(footer, accept_btn, 0, 0, 0);
        gtk_box_pack_end(footer, cancel_btn, 0, 0, 0);
        if has_filter {
            gtk_box_pack_end(footer, filter_btn, 0, 0, 0);
        } else {
            gtk_widget_set_no_show_all(filter_btn, 1);
            gtk_widget_set_visible(filter_btn, 0);
        }

        gtk_box_pack_end(right_v, footer, 0, 0, 0);

        attach_thunar_window_squircle(window, root_v, top_ebox, rail, footer);

        let home = PathBuf::from(env::var("HOME").unwrap_or_else(|_| "/root".into()));
        let start_dir = opts
            .start_dir
            .clone()
            .filter(|p| p.is_dir())
            .unwrap_or(home);
        let start_canon = fs::canonicalize(&start_dir).unwrap_or(start_dir);

        let st_ptr = Box::into_raw(Box::new(PickerState {
            opts,
            window,
            back_btn,
            fwd_btn,
            up_btn,
            path_entry,
            search_entry,
            search_visible: false,
            rail_list,
            places: Vec::new(),
            place_row_to_idx: Vec::new(),
            file_list,
            row_to_item: Vec::new(),
            items: Vec::new(),
            col_date_btn,
            col_name_btn,
            preview_box,
            preview_img,
            preview_name,
            preview_meta,
            status_lbl,
            save_entry,
            filter_btn,
            accept_btn,
            filter_active: has_filter,
            sort: SortCol::DateDesc,
            cur_dir: start_canon.clone(),
            history: vec![start_canon],
            hist_pos: 0,
            selected_path: None,
            selected_is_dir: false,
            result: None,
            updating_ui: false,
            last_click_row: -1,
            last_click_time: 0,
        }));
        let sv = st_ptr as *mut c_void;

        connect(window, "destroy", on_picker_destroy as *const c_void, sv);
        connect(window, "key-press-event", on_picker_key as *const c_void, sv);
        connect(top_ebox, "button-press-event", on_picker_drag as *const c_void, sv);
        connect(close_btn, "clicked", on_picker_cancel as *const c_void, sv);
        connect(cancel_btn, "clicked", on_picker_cancel as *const c_void, sv);
        connect(accept_btn, "clicked", on_picker_accept as *const c_void, sv);
        connect(back_btn, "clicked", on_back_clicked as *const c_void, sv);
        connect(fwd_btn, "clicked", on_fwd_clicked as *const c_void, sv);
        connect(up_btn, "clicked", on_up_clicked as *const c_void, sv);
        connect(home_btn, "clicked", on_home_clicked as *const c_void, sv);
        connect(search_btn, "clicked", on_search_btn_clicked as *const c_void, sv);
        connect(search_entry, "changed", on_search_changed as *const c_void, sv);
        connect(path_entry, "activate", on_path_activate as *const c_void, sv);
        connect(save_entry, "changed", on_save_entry_changed as *const c_void, sv);
        connect(save_entry, "activate", on_save_entry_activate as *const c_void, sv);
        connect(rail_list, "row-selected", on_place_selected as *const c_void, sv);
        connect(file_list, "row-selected", on_file_selected as *const c_void, sv);
        connect(file_list, "row-activated", on_file_activated as *const c_void, sv);
        connect(file_list, "button-press-event", on_file_list_button as *const c_void, sv);
        connect(col_name_btn, "clicked", on_col_name_clicked as *const c_void, sv);
        connect(col_size_btn, "clicked", on_col_size_clicked as *const c_void, sv);
        connect(col_date_btn, "clicked", on_col_date_clicked as *const c_void, sv);
        connect(filter_btn, "clicked", on_filter_toggled as *const c_void, sv);

        let st_ref = &mut *st_ptr;
        build_sidebar(st_ref);
        load_directory(st_ref);

        gtk_widget_show_all(window);
        if st_ref.opts.mode == PickerMode::SaveFile {
            gtk_widget_grab_focus(save_entry);
        } else {
            gtk_widget_grab_focus(file_list);
        }
        gtk_main();

        let out = (*st_ptr).result.take();
        gtk_widget_destroy(window);
        drop(Box::from_raw(st_ptr));
        out
    }
}
