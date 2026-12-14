//! `ferrite-files` — Native Rust GTK4 File Manager, File Picker, and Wallpaper Picker for Ferrite OS.

mod manager;
mod picker;

use ferrite_ui::{init_ferrite_env, init_ferrite_theme};
use gtk4::gio;
use gtk4::prelude::*;
use std::path::PathBuf;

enum LaunchMode {
    FileManager { start_dir: PathBuf, prefs: manager::FilesPrefs },
    Picker(picker::PickerOpts),
    WallpaperPicker,
}

fn parse_args() -> LaunchMode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut is_picker = false;
    let mut is_wallpaper = false;
    let mut mode = picker::PickerMode::OpenFile;
    let mut title = String::new();
    let mut accept = String::new();
    let mut dir: Option<PathBuf> = None;
    let mut default_name = String::new();
    let mut filter_exts: Vec<String> = Vec::new();
    let mut filter_label = String::new();
    let mut show_preview = false;
    let mut positional: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--picker" | "--file-picker" => is_picker = true,
            "--wallpaper-picker" => is_wallpaper = true,
            "--mode" if i + 1 < args.len() => {
                i += 1;
                mode = match args[i].as_str() {
                    "save" => picker::PickerMode::SaveFile,
                    "folder" | "dir" => picker::PickerMode::SelectFolder,
                    _ => picker::PickerMode::OpenFile,
                };
            }
            "--title" if i + 1 < args.len() => {
                i += 1;
                title = args[i].clone();
            }
            "--accept" if i + 1 < args.len() => {
                i += 1;
                accept = args[i].clone();
            }
            "--dir" if i + 1 < args.len() => {
                i += 1;
                let p = PathBuf::from(&args[i]);
                if p.is_dir() {
                    dir = Some(p);
                }
            }
            "--name" if i + 1 < args.len() => {
                i += 1;
                default_name = args[i].clone();
            }
            "--filter-exts" if i + 1 < args.len() => {
                i += 1;
                filter_exts = args[i]
                    .split(',')
                    .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "--filter-label" if i + 1 < args.len() => {
                i += 1;
                filter_label = args[i].clone();
            }
            "--preview" => show_preview = true,
            arg if !arg.starts_with('-') && positional.is_none() => {
                let p = if let Some(rest) = arg.strip_prefix("file://") {
                    PathBuf::from(percent_decode(rest))
                } else {
                    PathBuf::from(arg)
                };
                positional = Some(p);
            }
            _ => {}
        }
        i += 1;
    }

    if is_wallpaper {
        return LaunchMode::WallpaperPicker;
    }
    if is_picker {
        if title.is_empty() {
            title = match mode {
                picker::PickerMode::OpenFile => "Open File".into(),
                picker::PickerMode::SaveFile => "Save File".into(),
                picker::PickerMode::SelectFolder => "Select Folder".into(),
            };
        }
        if accept.is_empty() {
            accept = match mode {
                picker::PickerMode::OpenFile => "Open".into(),
                picker::PickerMode::SaveFile => "Save".into(),
                picker::PickerMode::SelectFolder => "Select".into(),
            };
        }
        // Auto-enable live image preview when image extensions are filtered or OpenFile
        let preview = show_preview
            || mode == picker::PickerMode::OpenFile
            || filter_exts
                .iter()
                .any(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "svg"));
        return LaunchMode::Picker(picker::PickerOpts {
            mode,
            title,
            accept_label: accept,
            start_dir: dir,
            default_name,
            filter_exts,
            filter_label,
            show_preview: preview,
            apply_wallpaper: false,
        });
    }

    let prefs = manager::FilesPrefs::load();
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()));
    let start_dir = match positional {
        Some(p) if p.is_dir() => p,
        Some(p) if p.parent().is_some_and(|par| par.is_dir()) => p.parent().unwrap().to_path_buf(),
        _ => prefs
            .last_dir
            .clone()
            .filter(|d| d.is_dir())
            .unwrap_or(home),
    };
    LaunchMode::FileManager { start_dir, prefs }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn main() {
    init_ferrite_env();
    match parse_args() {
        LaunchMode::FileManager { start_dir, prefs } => {
            let app = gtk4::Application::builder()
                .application_id("org.ferrite.Files")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.connect_startup(|_| init_ferrite_theme());
            let dir = start_dir.clone();
            app.connect_activate(move |app| {
                manager::build_window(app, dir.clone(), prefs.clone());
            });
            app.run_with_args::<&str>(&[]);
        }
        LaunchMode::Picker(opts) => {
            let exit_code = picker::run(opts);
            std::process::exit(exit_code);
        }
        LaunchMode::WallpaperPicker => {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
            let wp_dir = PathBuf::from(format!("{home}/Pictures/Wallpapers"));
            let pics = PathBuf::from(format!("{home}/Pictures"));
            let start_dir = if wp_dir.is_dir() {
                Some(wp_dir)
            } else if pics.is_dir() {
                Some(pics)
            } else {
                Some(PathBuf::from(&home))
            };
            let opts = picker::PickerOpts {
                mode: picker::PickerMode::OpenFile,
                title: "Choose Wallpaper".into(),
                accept_label: "Set Wallpaper".into(),
                start_dir,
                default_name: String::new(),
                filter_exts: vec!["png".into(), "jpg".into(), "jpeg".into(), "webp".into()],
                filter_label: "Images".into(),
                show_preview: true,
                apply_wallpaper: true,
            };
            let exit_code = picker::run(opts);
            std::process::exit(exit_code);
        }
    }
}
