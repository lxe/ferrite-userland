//! Shared Places / Devices / Network sidebar matching Ferrite Settings & Thunar layout.

use gtk4::prelude::*;
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct PlaceEntry {
    pub label: String,
    pub sub_label: Option<String>,
    pub icon: String,
    pub path: Option<PathBuf>, // None => "Browse Network" action
}

pub struct PlacesSidebar {
    pub root: gtk4::ScrolledWindow,
    list: gtk4::ListBox,
    entries: Rc<RefCell<Vec<Option<PlaceEntry>>>>,
    updating: Rc<RefCell<bool>>,
    last_dir: Rc<RefCell<Option<PathBuf>>>,
}

impl PlacesSidebar {
    pub fn new(on_navigate: impl Fn(PathBuf) + 'static) -> Self {
        let list = gtk4::ListBox::new();
        list.add_css_class("ferrite-rail-list");
        list.set_selection_mode(gtk4::SelectionMode::Single);
        list.set_activate_on_single_click(true);

        let root = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .child(&list)
            .build();
        root.add_css_class("ferrite-rail");
        root.set_size_request(156, -1);

        let entries: Rc<RefCell<Vec<Option<PlaceEntry>>>> = Rc::new(RefCell::new(Vec::new()));
        let updating = Rc::new(RefCell::new(false));
        let last_dir: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));

        let entries_cb = entries.clone();
        let updating_cb = updating.clone();
        let last_dir_cb = last_dir.clone();
        let list_cb = list.clone();
        list.connect_row_selected(move |_, row| {
            if *updating_cb.borrow() {
                return;
            }
            let Some(row) = row else { return };
            let idx = row.index();
            if idx < 0 {
                return;
            }
            let entry = entries_cb.borrow().get(idx as usize).cloned().flatten();
            if let Some(pe) = entry {
                match pe.path {
                    Some(dir) => on_navigate(dir),
                    None => {
                        let _ = Command::new("ferrite-settings")
                            .args(["--page", "network"])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn();
                        // Never keep action row ("Browse Network") highlighted: restore previous selection!
                        let lb = list_cb.clone();
                        let ent = entries_cb.clone();
                        let upd = updating_cb.clone();
                        let ld = last_dir_cb.clone();
                        gtk4::glib::idle_add_local_once(move || {
                            *upd.borrow_mut() = true;
                            let mut restored = false;
                            if let Some(ref cur) = *ld.borrow() {
                                let canon = fs::canonicalize(cur).unwrap_or_else(|_| cur.clone());
                                for (i, item) in ent.borrow().iter().enumerate() {
                                    if let Some(pe) = item {
                                        if let Some(ref p) = pe.path {
                                            let pc = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
                                            if pc == canon {
                                                if let Some(r) = lb.row_at_index(i as i32) {
                                                    lb.select_row(Some(&r));
                                                    restored = true;
                                                }
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            if !restored {
                                lb.unselect_all();
                            }
                            *upd.borrow_mut() = false;
                        });
                    }
                }
            }
        });

        let sb = Self {
            root,
            list,
            entries,
            updating,
            last_dir,
        };
        sb.rebuild();
        sb
    }

    pub fn rebuild(&self) {
        *self.updating.borrow_mut() = true;
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let mut map = self.entries.borrow_mut();
        map.clear();

        let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/root".into()));
        let dl = home.join("Downloads");
        let pics = home.join("Pictures");
        let _ = fs::create_dir_all(&dl);

        // 1. Places
        let mut places = vec![
            PlaceEntry {
                label: "Home".into(),
                sub_label: None,
                icon: "user-home".into(),
                path: Some(home.clone()),
            },
            PlaceEntry {
                label: "Downloads".into(),
                sub_label: None,
                icon: "folder-download".into(),
                path: Some(dl),
            },
        ];
        if pics.is_dir() {
            places.push(PlaceEntry {
                label: "Pictures".into(),
                sub_label: None,
                icon: "folder-pictures".into(),
                path: Some(pics),
            });
        }
        places.push(PlaceEntry {
            label: "Applications".into(),
            sub_label: None,
            icon: "folder-applications".into(),
            path: Some(PathBuf::from("/usr/share/applications")),
        });

        // 2. Devices
        let mut devices = vec![PlaceEntry {
            label: "File System".into(),
            sub_label: None,
            icon: "drive-harddisk".into(),
            path: Some(PathBuf::from("/")),
        }];
        for (lbl, mp) in discover_extra_mounts() {
            devices.push(PlaceEntry {
                label: lbl,
                sub_label: None,
                icon: "drive-harddisk".into(),
                path: Some(mp),
            });
        }

        // 3. Network (ferrite-netfs mounted shares with right-aligned muted host + Browse Network)
        let mut network = Vec::new();
        for (share, host, mp) in discover_netfs_mounts() {
            network.push(PlaceEntry {
                label: share,
                sub_label: host,
                icon: "folder-remote".into(),
                path: Some(mp),
            });
        }
        network.push(PlaceEntry {
            label: "Browse Network".into(),
            sub_label: None,
            icon: "network-workgroup".into(),
            path: None,
        });

        let sections = [("Places", places), ("Devices", devices), ("Network", network)];
        for (si, (title, items)) in sections.into_iter().enumerate() {
            let hdr_row = gtk4::ListBoxRow::new();
            hdr_row.set_selectable(false);
            hdr_row.set_activatable(false);
            hdr_row.set_focusable(false);
            hdr_row.add_css_class("ferrite-rail-section");
            if si == 0 {
                hdr_row.add_css_class("ferrite-rail-section-first");
            }
            let lbl = gtk4::Label::new(Some(title));
            lbl.set_halign(gtk4::Align::Start);
            lbl.add_css_class("ferrite-rail-section-label");
            hdr_row.set_child(Some(&lbl));
            self.list.append(&hdr_row);
            map.push(None);

            for pe in items {
                let row = gtk4::ListBoxRow::new();
                let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                h.add_css_class("ferrite-rail-row-box");

                let img = gtk4::Image::from_icon_name(&pe.icon);
                img.set_pixel_size(15);
                let l = gtk4::Label::new(Some(&pe.label));
                l.set_halign(gtk4::Align::Start);
                l.set_hexpand(true);
                l.set_ellipsize(pango::EllipsizeMode::End);
                l.add_css_class("ferrite-rail-label");

                h.append(&img);
                h.append(&l);
                if let Some(ref host) = pe.sub_label {
                    let sub = gtk4::Label::new(Some(host));
                    sub.add_css_class("ferrite-rail-sub-right");
                    sub.set_halign(gtk4::Align::End);
                    sub.set_ellipsize(pango::EllipsizeMode::End);
                    h.append(&sub);
                }
                row.set_child(Some(&h));
                self.list.append(&row);
                map.push(Some(pe));
            }
        }
        *self.updating.borrow_mut() = false;
    }

    pub fn sync_selection(&self, current_dir: &Path) {
        *self.last_dir.borrow_mut() = Some(current_dir.to_path_buf());
        *self.updating.borrow_mut() = true;
        let canon = fs::canonicalize(current_dir).unwrap_or_else(|_| current_dir.to_path_buf());
        let mut best: Option<i32> = None;
        for (idx, item) in self.entries.borrow().iter().enumerate() {
            if let Some(pe) = item {
                if let Some(ref p) = pe.path {
                    let pc = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
                    if pc == canon {
                        best = Some(idx as i32);
                        break;
                    }
                }
            }
        }
        if let Some(i) = best {
            if let Some(row) = self.list.row_at_index(i) {
                self.list.select_row(Some(&row));
            }
        } else {
            self.list.unselect_all();
        }
        *self.updating.borrow_mut() = false;
    }
}

fn discover_extra_mounts() -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(txt) = fs::read_to_string("/proc/mounts") else {
        return out;
    };
    for line in txt.lines() {
        let mut parts = line.split_whitespace();
        let Some(_dev) = parts.next() else { continue };
        let Some(mp) = parts.next() else { continue };
        let Some(fstype) = parts.next() else { continue };
        if !matches!(
            fstype,
            "ext4" | "ext3" | "ext2" | "btrfs" | "xfs" | "vfat" | "exfat" | "ntfs" | "ntfs3"
        ) {
            continue;
        }
        if mp == "/" || mp == "/boot" || mp.starts_with("/proc") || mp.starts_with("/sys") {
            continue;
        }
        let path = PathBuf::from(mp);
        let label = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| mp.to_string());
        out.push((label, path));
    }
    out
}

fn discover_netfs_mounts() -> Vec<(String, Option<String>, PathBuf)> {
    let mut out = Vec::new();
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    let base_prefix = format!("{}/ferrite-netfs/", runtime.trim_end_matches('/'));
    let Ok(txt) = fs::read_to_string("/proc/mounts") else {
        return out;
    };
    for line in txt.lines() {
        let mut parts = line.split_whitespace();
        let Some(dev) = parts.next() else { continue };
        let Some(mp) = parts.next() else { continue };
        if !mp.starts_with(&base_prefix) {
            continue;
        }
        let mp_clean = mp.replace("\\040", " ");
        let path = PathBuf::from(&mp_clean);
        // Split SMB device spec (`//192.168.0.167/y` -> share="y", host=Some("192.168.0.167"))
        let (share, host) = if let Some(rest) = dev.strip_prefix("//") {
            let clean_rest = rest.replace("\\040", " ");
            if let Some((h, s)) = clean_rest.split_once('/') {
                (s.to_string(), Some(h.to_string()))
            } else {
                (clean_rest, None)
            }
        } else {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or(mp_clean);
            (name, None)
        };
        out.push((share, host, path));
    }
    out
}
