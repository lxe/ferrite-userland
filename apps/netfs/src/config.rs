use crate::protocol::{MountConfig, MountStatus};
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MountsFile {
    #[serde(default)]
    pub mount: Vec<MountConfig>,
}

pub fn runtime_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/run/user/{uid}"))
}

pub fn socket_path() -> PathBuf {
    runtime_dir().join("ferrite-netfs.sock")
}

pub fn mounts_state_json_path() -> PathBuf {
    runtime_dir().join("ferrite-netfs-mounts.json")
}

pub fn mount_base_dir() -> PathBuf {
    runtime_dir().join("ferrite-netfs")
}

pub fn config_file_path() -> PathBuf {
    if let Ok(cfg) = std::env::var("XDG_CONFIG_HOME") {
        if !cfg.is_empty() {
            return PathBuf::from(cfg).join("ferrite").join("mounts.toml");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home)
        .join(".config")
        .join("ferrite")
        .join("mounts.toml")
}

pub fn default_mount_point(host: &str, share: &str) -> PathBuf {
    let sanitize = |s: &str| -> String {
        let out: String = s
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if out.is_empty() {
            "share".into()
        } else {
            out
        }
    };
    mount_base_dir().join(format!("{}-{}", sanitize(host), sanitize(share)))
}

pub fn load_mounts_config() -> Vec<MountConfig> {
    let path = config_file_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    match toml::from_str::<MountsFile>(&raw) {
        Ok(parsed) => parsed.mount,
        Err(e) => {
            eprintln!("ferrite-netfs: failed to parse {}: {e}", path.display());
            Vec::new()
        }
    }
}

pub fn save_mounts_config(mounts: &[MountConfig]) -> Result<(), String> {
    let path = config_file_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let doc = MountsFile {
        mount: mounts.to_vec(),
    };
    let text = toml::to_string_pretty(&doc).map_err(|e| format!("serialize mounts.toml: {e}"))?;
    let tmp = path.with_extension("toml.tmp");
    fs::write(&tmp, &text).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    fs::rename(&tmp, &path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Write a tiny atomic JSON snapshot of mounted/saved shares into `$XDG_RUNTIME_DIR`
/// so Thunar's Network sidebar can display live mounts with zero blocking IPC.
pub fn write_runtime_mounts_snapshot(mounts: &[MountStatus]) {
    let path = mounts_state_json_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(mounts) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

pub fn ensure_dir_exists(p: &Path) -> Result<(), String> {
    fs::create_dir_all(p).map_err(|e| format!("create dir {}: {e}", p.display()))
}
