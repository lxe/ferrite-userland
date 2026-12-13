//! Standard desktop file operations: open/launch, terminal, copy/cut/paste,
//! rename, new folder, XDG Trash, permanent delete, and clipboard URIs.

use crate::file_item::FileItem;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipAction {
    Copy,
    Cut,
}

#[derive(Debug, Clone)]
pub struct FileClipboard {
    pub action: ClipAction,
    pub paths: Vec<PathBuf>,
}

fn clipboard_state_path() -> PathBuf {
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(rt).join("ferrite-files-clipboard")
}

pub fn save_file_clipboard(action: ClipAction, paths: &[PathBuf]) {
    let mut text = String::new();
    text.push_str(match action {
        ClipAction::Copy => "copy\n",
        ClipAction::Cut => "cut\n",
    });
    for p in paths {
        text.push_str(&p.to_string_lossy());
        text.push('\n');
    }
    let _ = fs::write(clipboard_state_path(), text);
}

pub fn load_file_clipboard() -> Option<FileClipboard> {
    let txt = fs::read_to_string(clipboard_state_path()).ok()?;
    let mut lines = txt.lines();
    let mode = lines.next()?;
    let action = match mode {
        "cut" => ClipAction::Cut,
        "copy" => ClipAction::Copy,
        _ => return None,
    };
    let paths: Vec<PathBuf> = lines
        .filter(|l| !l.trim().is_empty())
        .map(PathBuf::from)
        .filter(|p| p.exists() || p.symlink_metadata().is_ok())
        .collect();
    if paths.is_empty() {
        return None;
    }
    Some(FileClipboard { action, paths })
}

pub fn clear_file_clipboard() {
    let _ = fs::remove_file(clipboard_state_path());
}

/// Launch a `.desktop` file's Exec command or open a regular file via `xdg-open`.
pub fn open_file_item(item: &FileItem) {
    if item.is_desktop() {
        let exec = item.desktop_exec();
        if !exec.is_empty() {
            launch_desktop_exec(&exec, item.desktop_terminal());
            return;
        }
    }
    let path = item.path();
    let _ = Command::new("xdg-open")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn launch_desktop_exec(exec: &str, terminal: bool) {
    // Strip freedesktop field codes (%u, %U, %f, %F, %i, %c, %k, etc.)
    let mut cleaned = String::with_capacity(exec.len());
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            if let Some(&next) = chars.peek() {
                if next == '%' {
                    cleaned.push('%');
                }
                chars.next();
                continue;
            }
        }
        cleaned.push(c);
    }
    let cmd_str = cleaned.trim();
    if cmd_str.is_empty() {
        return;
    }
    if terminal {
        let _ = Command::new("foot")
            .args(["sh", "-lc", cmd_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    } else {
        let _ = Command::new("sh")
            .args(["-lc", &format!("exec {cmd_str}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

pub fn open_terminal_in(dir: &Path) {
    let _ = Command::new("foot")
        .arg("-D")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn unique_dest_path(dest_dir: &Path, orig_name: &str) -> PathBuf {
    let base = dest_dir.join(orig_name);
    if !base.exists() && base.symlink_metadata().is_err() {
        return base;
    }
    let path = Path::new(orig_name);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| orig_name.to_string());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    for n in 1..=999 {
        let cand_name = if n == 1 {
            format!("{stem} (copy){ext}")
        } else {
            format!("{stem} (copy {n}){ext}")
        };
        let cand = dest_dir.join(&cand_name);
        if !cand.exists() && cand.symlink_metadata().is_err() {
            return cand;
        }
    }
    dest_dir.join(format!("{stem}-copy{ext}"))
}

fn copy_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    let lmeta = fs::symlink_metadata(src)?;
    if lmeta.file_type().is_symlink() {
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(target, dst)?;
        return Ok(());
    }
    if lmeta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            copy_recursive(&child_src, &child_dst)?;
        }
        Ok(())
    } else {
        fs::copy(src, dst)?;
        Ok(())
    }
}

fn remove_recursive(path: &Path) -> std::io::Result<()> {
    let lmeta = fs::symlink_metadata(path)?;
    if lmeta.is_dir() && !lmeta.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Paste files (copy or move) into `dest_dir`. Returns the first error if any fails.
pub fn paste_into(clip: &FileClipboard, dest_dir: &Path) -> Result<usize, String> {
    let mut done = 0usize;
    for src in &clip.paths {
        let Some(fname) = src.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        // Guard against pasting a directory into itself
        if dest_dir.starts_with(src) {
            return Err(format!("Cannot paste '{}' into itself.", fname));
        }
        let dst = if clip.action == ClipAction::Cut && src.parent() == Some(dest_dir) {
            continue;
        } else {
            unique_dest_path(dest_dir, &fname)
        };
        match clip.action {
            ClipAction::Copy => {
                copy_recursive(src, &dst)
                    .map_err(|e| format!("Failed to copy '{}': {e}", fname))?;
            }
            ClipAction::Cut => {
                if fs::rename(src, &dst).is_err() {
                    copy_recursive(src, &dst)
                        .map_err(|e| format!("Failed to move '{}': {e}", fname))?;
                    remove_recursive(src)
                        .map_err(|e| format!("Failed to remove source '{}': {e}", fname))?;
                }
            }
        }
        done += 1;
    }
    if clip.action == ClipAction::Cut {
        clear_file_clipboard();
    }
    Ok(done)
}

/// Move files to the XDG Trash (`~/.local/share/Trash/{files,info}`).
pub fn trash_paths(paths: &[PathBuf]) -> Result<usize, String> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let trash_root = PathBuf::from(&home).join(".local/share/Trash");
    let files_dir = trash_root.join("files");
    let info_dir = trash_root.join("info");
    fs::create_dir_all(&files_dir).map_err(|e| format!("Trash init failed: {e}"))?;
    fs::create_dir_all(&info_dir).map_err(|e| format!("Trash init failed: {e}"))?;

    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = now_ts as libc::time_t;
    unsafe { libc::localtime_r(&t, &mut tm) };
    let del_date = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    );

    let mut count = 0usize;
    for src in paths {
        let Some(orig_name) = src.file_name().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let dst = unique_dest_path(&files_dir, &orig_name);
        let trash_name = dst
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or(orig_name.clone());
        let info_path = info_dir.join(format!("{trash_name}.trashinfo"));

        let info_content = format!(
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            percent_encode_path(&src.to_string_lossy()),
            del_date
        );
        let _ = fs::write(&info_path, info_content);

        if fs::rename(src, &dst).is_err() {
            copy_recursive(src, &dst)
                .map_err(|e| format!("Failed to trash '{}': {e}", orig_name))?;
            remove_recursive(src)
                .map_err(|e| format!("Failed to remove '{}': {e}", orig_name))?;
        }
        count += 1;
    }
    Ok(count)
}

pub fn delete_paths_permanently(paths: &[PathBuf]) -> Result<usize, String> {
    let mut count = 0usize;
    for p in paths {
        remove_recursive(p).map_err(|e| format!("Failed to delete '{}': {e}", p.display()))?;
        count += 1;
    }
    Ok(count)
}

pub fn create_folder(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains('/') {
        return Err("Invalid folder name.".into());
    }
    let target = parent.join(trimmed);
    fs::create_dir(&target).map_err(|e| format!("Could not create folder: {e}"))?;
    Ok(target)
}

pub fn rename_path(src: &Path, new_name: &str) -> Result<PathBuf, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() || trimmed.contains('/') {
        return Err("Invalid name.".into());
    }
    let Some(parent) = src.parent() else {
        return Err("Cannot rename root.".into());
    };
    let dst = parent.join(trimmed);
    if dst == src {
        return Ok(dst);
    }
    if dst.exists() || dst.symlink_metadata().is_ok() {
        return Err(format!("'{}' already exists.", trimmed));
    }
    fs::rename(src, &dst).map_err(|e| format!("Rename failed: {e}"))?;
    Ok(dst)
}

fn percent_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}
