//! `FileItem` GObject model, directory scanner, semantic dates, Finder date groups,
//! and `.desktop` / MIME / icon metadata for Ferrite GTK4 file views.

use crate::format_size;
use glib::subclass::prelude::*;
use gtk4::glib;
use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Lightweight summary of a scanned directory for the statusbar.
#[derive(Debug, Default, Clone)]
pub struct DirStats {
    pub folder_count: usize,
    pub file_count: usize,
    pub total_file_bytes: u64,
}

/// Date group bucket used by `GtkSortListModel`'s `section_sorter`.
/// Lower `rank` appears first when sorted by Date Modified descending.
#[derive(Debug, Clone)]
pub struct DateGroup {
    pub rank: i64,
    pub label: String,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct FileItem {
        pub name: RefCell<String>,
        pub display_name: RefCell<String>,
        pub name_lower: RefCell<String>,
        pub path: RefCell<PathBuf>,
        pub size: Cell<u64>,
        pub size_display: RefCell<String>,
        pub mime_desc: RefCell<String>,
        pub icon_name: RefCell<String>,
        pub is_dir: Cell<bool>,
        pub is_symlink: Cell<bool>,
        pub is_hidden: Cell<bool>,
        pub is_desktop: Cell<bool>,
        pub desktop_exec: RefCell<String>,
        pub desktop_terminal: Cell<bool>,
        pub mtime: Cell<i64>,
        pub date_display: RefCell<String>,
        pub date_group_rank: Cell<i64>,
        pub date_group_label: RefCell<String>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FileItem {
        const NAME: &'static str = "FerriteFileItem";
        type Type = super::FileItem;
    }

    impl ObjectImpl for FileItem {}
}

glib::wrapper! {
    pub struct FileItem(ObjectSubclass<imp::FileItem>);
}

impl FileItem {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: String,
        display_name: String,
        path: PathBuf,
        size: u64,
        mime_desc: String,
        icon_name: String,
        is_dir: bool,
        is_symlink: bool,
        is_hidden: bool,
        is_desktop: bool,
        desktop_exec: String,
        desktop_terminal: bool,
        mtime: i64,
        date_display: String,
        date_group: DateGroup,
    ) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        let lower = display_name.to_ascii_lowercase();
        let size_disp = if is_dir {
            String::new()
        } else {
            format_size(size)
        };
        *imp.name.borrow_mut() = name;
        *imp.display_name.borrow_mut() = display_name;
        *imp.name_lower.borrow_mut() = lower;
        *imp.path.borrow_mut() = path;
        imp.size.set(size);
        *imp.size_display.borrow_mut() = size_disp;
        *imp.mime_desc.borrow_mut() = mime_desc;
        *imp.icon_name.borrow_mut() = icon_name;
        imp.is_dir.set(is_dir);
        imp.is_symlink.set(is_symlink);
        imp.is_hidden.set(is_hidden);
        imp.is_desktop.set(is_desktop);
        *imp.desktop_exec.borrow_mut() = desktop_exec;
        imp.desktop_terminal.set(desktop_terminal);
        imp.mtime.set(mtime);
        *imp.date_display.borrow_mut() = date_display;
        imp.date_group_rank.set(date_group.rank);
        *imp.date_group_label.borrow_mut() = date_group.label;
        obj
    }

    pub fn name(&self) -> String {
        self.imp().name.borrow().clone()
    }
    pub fn display_name(&self) -> String {
        self.imp().display_name.borrow().clone()
    }
    pub fn name_lower(&self) -> String {
        self.imp().name_lower.borrow().clone()
    }
    pub fn path(&self) -> PathBuf {
        self.imp().path.borrow().clone()
    }
    pub fn size(&self) -> u64 {
        self.imp().size.get()
    }
    pub fn size_display(&self) -> String {
        self.imp().size_display.borrow().clone()
    }
    pub fn mime_desc(&self) -> String {
        self.imp().mime_desc.borrow().clone()
    }
    pub fn icon_name(&self) -> String {
        self.imp().icon_name.borrow().clone()
    }
    pub fn is_dir(&self) -> bool {
        self.imp().is_dir.get()
    }
    pub fn is_symlink(&self) -> bool {
        self.imp().is_symlink.get()
    }
    pub fn is_hidden(&self) -> bool {
        self.imp().is_hidden.get()
    }
    pub fn is_desktop(&self) -> bool {
        self.imp().is_desktop.get()
    }
    pub fn desktop_exec(&self) -> String {
        self.imp().desktop_exec.borrow().clone()
    }
    pub fn desktop_terminal(&self) -> bool {
        self.imp().desktop_terminal.get()
    }
    pub fn mtime(&self) -> i64 {
        self.imp().mtime.get()
    }
    pub fn date_display(&self) -> String {
        self.imp().date_display.borrow().clone()
    }
    pub fn date_group_rank(&self) -> i64 {
        self.imp().date_group_rank.get()
    }
    pub fn date_group_label(&self) -> String {
        self.imp().date_group_label.borrow().clone()
    }
}

/// Local time snapshot used to classify all rows in a directory consistently.
pub struct LocalNow {
    pub now_sec: i64,
    pub today_start: i64,
    pub now_year: i32,
}

impl LocalNow {
    pub fn capture() -> Self {
        let now_sec = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut tm = local_tm(now_sec);
        let now_year = tm.tm_year;
        tm.tm_hour = 0;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        let today_start = unsafe { libc::mktime(&mut tm) as i64 };
        Self {
            now_sec,
            today_start,
            now_year,
        }
    }
}

fn local_tm(ts: i64) -> libc::tm {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = ts as libc::time_t;
    unsafe {
        libc::localtime_r(&t, &mut tm);
    }
    tm
}

fn month_name(mon: i32) -> &'static str {
    match mon {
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
        11 => "December",
        _ => "Earlier",
    }
}

fn month_short(mon: i32) -> &'static str {
    match mon {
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
        11 => "Dec",
        _ => "",
    }
}

fn weekday_name(wday: i32) -> &'static str {
    match wday {
        0 => "Sunday",
        1 => "Monday",
        2 => "Tuesday",
        3 => "Wednesday",
        4 => "Thursday",
        5 => "Friday",
        6 => "Saturday",
        _ => "",
    }
}

/// Compute Finder-style Date Group bucket (rank ascending = newest group first).
pub fn classify_date_group(mtime: i64, now: &LocalNow) -> DateGroup {
    if mtime <= 0 {
        return DateGroup {
            rank: 100_000,
            label: "Unknown Date".into(),
        };
    }
    if mtime >= now.today_start {
        DateGroup {
            rank: 0,
            label: "Today".into(),
        }
    } else if mtime >= now.today_start - 86_400 {
        DateGroup {
            rank: 1,
            label: "Yesterday".into(),
        }
    } else if mtime >= now.today_start - 7 * 86_400 {
        DateGroup {
            rank: 2,
            label: "Previous 7 Days".into(),
        }
    } else if mtime >= now.today_start - 30 * 86_400 {
        DateGroup {
            rank: 3,
            label: "Previous 30 Days".into(),
        }
    } else {
        let tm = local_tm(mtime);
        if tm.tm_year == now.now_year {
            DateGroup {
                rank: 10 + (12 - tm.tm_mon as i64),
                label: month_name(tm.tm_mon).into(),
            }
        } else {
            let year = tm.tm_year + 1900;
            DateGroup {
                rank: 100 + (3000 - year as i64),
                label: year.to_string(),
            }
        }
    }
}

/// Semantic relative (<1h) + crisp date/time formatting matching patched Thunar.
pub fn format_semantic_date(mtime: i64, now: &LocalNow) -> String {
    if mtime <= 0 {
        return "—".into();
    }
    let diff = now.now_sec - mtime;
    if (0..60).contains(&diff) {
        return "Just now".into();
    }
    if (60..3600).contains(&diff) {
        return format!("{}m ago", diff / 60);
    }
    let tm = local_tm(mtime);
    if mtime >= now.today_start {
        return format!("Today {:02}:{:02}", tm.tm_hour, tm.tm_min);
    }
    if mtime >= now.today_start - 86_400 {
        return format!("Yesterday {:02}:{:02}", tm.tm_hour, tm.tm_min);
    }
    if mtime >= now.today_start - 6 * 86_400 {
        return format!("{} {:02}:{:02}", weekday_name(tm.tm_wday), tm.tm_hour, tm.tm_min);
    }
    if tm.tm_year == now.now_year {
        format!("{} {}", month_short(tm.tm_mon), tm.tm_mday)
    } else {
        format!("{} {}, {}", month_short(tm.tm_mon), tm.tm_mday, tm.tm_year + 1900)
    }
}

pub fn is_image_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg")
    )
}

/// Parse a `.desktop` file's Name, Icon, Exec, and Terminal fields.
struct DesktopMeta {
    name: String,
    icon: String,
    exec: String,
    terminal: bool,
}

fn parse_desktop_file(path: &Path) -> Option<DesktopMeta> {
    let txt = fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut name = String::new();
    let mut icon = String::new();
    let mut exec = String::new();
    let mut terminal = false;
    for raw in txt.lines() {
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
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "Name" if name.is_empty() => name = v.trim().to_string(),
                "Icon" if icon.is_empty() => icon = v.trim().to_string(),
                "Exec" if exec.is_empty() => exec = v.trim().to_string(),
                "Terminal" => terminal = v.trim().eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    if name.is_empty() {
        return None;
    }
    Some(DesktopMeta {
        name,
        icon,
        exec,
        terminal,
    })
}

/// Fast extension-based icon + human MIME description (zero disk I/O per file).
fn classify_file_type(path: &Path, is_dir: bool, is_exec: bool) -> (&'static str, &'static str) {
    if is_dir {
        return ("folder", "Folder");
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());

    match ext.as_deref() {
        Some("png") => ("image-x-generic", "PNG image"),
        Some("jpg" | "jpeg") => ("image-x-generic", "JPEG image"),
        Some("webp") => ("image-x-generic", "WebP image"),
        Some("svg") => ("image-x-generic", "SVG image"),
        Some("gif") => ("image-x-generic", "GIF image"),
        Some("bmp" | "ico" | "tiff" | "avif") => ("image-x-generic", "Image"),
        Some("mp4" | "mkv" | "webm" | "mov" | "avi") => ("video-x-generic", "Video"),
        Some("mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a") => ("audio-x-generic", "Audio"),
        Some("pdf") => ("application-pdf", "PDF document"),
        Some("md" | "markdown") => ("text-markdown", "Markdown document"),
        Some("txt" | "log" | "nfo") => ("text-plain", "Plain text"),
        Some("rs") => ("text-x-csrc", "Rust source"),
        Some("c" | "h") => ("text-x-csrc", "C source"),
        Some("cc" | "cpp" | "hpp" | "cxx") => ("text-x-c++src", "C++ source"),
        Some("py") => ("application-x-shellscript", "Python script"),
        Some("js" | "mjs" | "cjs") => ("text-javascript", "JavaScript"),
        Some("ts" | "tsx") => ("text-javascript", "TypeScript"),
        Some("sh" | "bash" | "zsh") => ("application-x-shellscript", "Shell script"),
        Some("json" | "jsonl") => ("application-json", "JSON data"),
        Some("toml" | "yaml" | "yml" | "ini" | "conf" | "cfg") => ("application-x-yaml", "Configuration"),
        Some("html" | "htm") => ("text-html", "Web document"),
        Some("css") => ("text-css", "Stylesheet"),
        Some("xml") => ("text-plain", "XML document"),
        Some("patch" | "diff") => ("text-plain", "Patch file"),
        Some("zip" | "tar" | "gz" | "xz" | "bz2" | "zst" | "7z" | "rar") => {
            ("application-x-archive", "Archive")
        }
        Some("deb" | "rpm" | "pkg" | "appimage") => ("application-x-archive", "Package"),
        Some("iso" | "img") => ("drive-optical", "Disk image"),
        Some("ttf" | "otf" | "woff" | "woff2") => ("font-x-generic", "Font"),
        Some("desktop") => ("application-x-executable", "Application"),
        _ if is_exec => ("application-x-executable", "Executable"),
        _ => ("text-plain", "File"),
    }
}

/// Scan `dir` and build `FileItem` objects plus directory stats.
/// `filter_exts` (if non-empty) hides non-directory files whose lowercase extension isn't in the list.
pub fn scan_directory(
    dir: &Path,
    show_hidden: bool,
    filter_exts: &[String],
) -> Result<(Vec<FileItem>, DirStats), std::io::Error> {
    let now = LocalNow::capture();
    let rd = fs::read_dir(dir)?;
    let mut items = Vec::with_capacity(64);
    let mut stats = DirStats::default();

    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_hidden = name.starts_with('.');
        if is_hidden && !show_hidden {
            continue;
        }
        let path = entry.path();
        let Ok(lmeta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let is_symlink = lmeta.file_type().is_symlink();
        let meta = if is_symlink {
            fs::metadata(&path).unwrap_or(lmeta)
        } else {
            lmeta
        };
        let is_dir = meta.is_dir();

        if !is_dir && !filter_exts.is_empty() {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if !filter_exts.iter().any(|f| f == &ext) {
                continue;
            }
        }

        let size = if is_dir { 0 } else { meta.len() };
        let mtime = meta.mtime();
        let is_exec = !is_dir && (meta.mode() & 0o111) != 0;

        let mut display_name = name.clone();
        let (default_icon, default_mime) = classify_file_type(&path, is_dir, is_exec);
        let mut icon_name = default_icon.to_string();
        let mut mime_desc = default_mime.to_string();
        let mut is_desktop = false;
        let mut desktop_exec = String::new();
        let mut desktop_terminal = false;

        if !is_dir && name.ends_with(".desktop") {
            if let Some(dm) = parse_desktop_file(&path) {
                is_desktop = true;
                display_name = dm.name;
                if !dm.icon.is_empty() {
                    icon_name = dm.icon;
                }
                desktop_exec = dm.exec;
                desktop_terminal = dm.terminal;
                mime_desc = "Application".into();
            }
        }

        if is_dir {
            stats.folder_count += 1;
        } else {
            stats.file_count += 1;
            stats.total_file_bytes = stats.total_file_bytes.saturating_add(size);
        }

        let date_display = format_semantic_date(mtime, &now);
        let date_group = classify_date_group(mtime, &now);

        items.push(FileItem::new(
            name,
            display_name,
            path,
            size,
            mime_desc,
            icon_name,
            is_dir,
            is_symlink,
            is_hidden,
            is_desktop,
            desktop_exec,
            desktop_terminal,
            mtime,
            date_display,
            date_group,
        ));
    }

    Ok((items, stats))
}
