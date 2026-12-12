use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceType {
    Service,
    Oneshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    No,
    OnFailure,
    Always,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSpec {
    pub name: String,
    pub description: String,
    pub exec: Vec<String>,
    pub service_type: ServiceType,
    pub after: Vec<String>,
    pub restart: RestartPolicy,
    pub ready_socket: Option<PathBuf>,
    pub adopt_socket: bool,
    pub ready_delay_ms: u64,
    pub requires_bin: Option<String>,
    pub env: Vec<(String, String)>,
    pub enabled: bool,
    pub order: u32,
}

#[derive(Debug, Clone)]
pub struct SessionEnv {
    pub uid: u32,
    pub home: String,
    pub runtime_dir: PathBuf,
    pub wayland_display: String,
    pub desktop: String,
    pub path: String,
    pub dbus_addr: String,
}

impl SessionEnv {
    pub fn detect() -> Self {
        let uid = crate::sys::uid();
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
        let runtime_dir = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
        let wayland_display = std::env::var("WAYLAND_DISPLAY")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "wayland-0".to_string());
        let desktop = std::env::var("XDG_CURRENT_DESKTOP")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "labwc".to_string());
        let default_path = format!(
            "{home}/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        );
        let path = std::env::var("PATH").unwrap_or(default_path);
        let dbus_sock = runtime_dir.join("bus");
        let dbus_addr = format!("unix:path={}", dbus_sock.display());

        Self {
            uid,
            home,
            runtime_dir,
            wayland_display,
            desktop,
            path,
            dbus_addr,
        }
    }

    pub fn expand(&self, input: &str) -> String {
        let rt = self.runtime_dir.to_string_lossy();
        input
            .replace("${XDG_RUNTIME_DIR}", &rt)
            .replace("$XDG_RUNTIME_DIR", &rt)
            .replace("${HOME}", &self.home)
            .replace("$HOME", &self.home)
            .replace("${UID}", &self.uid.to_string())
            .replace("$UID", &self.uid.to_string())
            .replace("${WAYLAND_DISPLAY}", &self.wayland_display)
            .replace("$WAYLAND_DISPLAY", &self.wayland_display)
            .replace("${XDG_CURRENT_DESKTOP}", &self.desktop)
            .replace("$XDG_CURRENT_DESKTOP", &self.desktop)
            .replace("${DBUS_SESSION_BUS_ADDRESS}", &self.dbus_addr)
            .replace("$DBUS_SESSION_BUS_ADDRESS", &self.dbus_addr)
    }

    pub fn base_env_pairs(&self) -> Vec<(String, String)> {
        vec![
            (
                "XDG_RUNTIME_DIR".into(),
                self.runtime_dir.to_string_lossy().into_owned(),
            ),
            ("WAYLAND_DISPLAY".into(), self.wayland_display.clone()),
            ("XDG_CURRENT_DESKTOP".into(), self.desktop.clone()),
            ("XDG_SESSION_TYPE".into(), "wayland".into()),
            ("DBUS_SESSION_BUS_ADDRESS".into(), self.dbus_addr.clone()),
            ("HOME".into(), self.home.clone()),
            ("PATH".into(), self.path.clone()),
        ]
    }
}

pub fn load_services(env: &SessionEnv) -> Vec<ServiceSpec> {
    let mut dirs = vec![PathBuf::from("/etc/ferrite/services.d")];
    let user_dir = PathBuf::from(&env.home).join(".config/ferrite/services.d");
    dirs.push(user_dir);

    // Map by canonical service name so user configs cleanly override system configs
    let mut by_name: BTreeMap<String, ServiceSpec> = BTreeMap::new();

    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("conf"))
            .collect();
        paths.sort();

        for path in paths {
            match parse_service_file(&path, env) {
                Ok(spec) => {
                    by_name.insert(spec.name.clone(), spec);
                }
                Err(err) => {
                    eprintln!("ferrite-session: ignoring {}: {err}", path.display());
                }
            }
        }
    }

    let mut list: Vec<ServiceSpec> = by_name.into_values().collect();
    list.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.name.cmp(&b.name)));
    list
}

fn derive_name_and_order(path: &Path) -> (String, u32) {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("service");
    if let Some((prefix, rest)) = stem.split_once('-') {
        if !prefix.is_empty() && prefix.chars().all(|c| c.is_ascii_digit()) {
            let order = prefix.parse::<u32>().unwrap_or(50);
            if !rest.is_empty() {
                return (rest.to_string(), order);
            }
        }
    }
    (stem.to_string(), 50)
}

fn parse_service_file(path: &Path, env: &SessionEnv) -> Result<ServiceSpec, String> {
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let (default_name, default_order) = derive_name_and_order(path);

    let mut name = default_name;
    let mut description = String::new();
    let mut exec_raw: Option<String> = None;
    let mut service_type = ServiceType::Service;
    let mut after: Vec<String> = Vec::new();
    let mut restart = RestartPolicy::OnFailure;
    let mut ready_socket: Option<PathBuf> = None;
    let mut adopt_socket = false;
    let mut ready_delay_ms: u64 = 0;
    let mut requires_bin: Option<String> = None;
    let mut extra_env: Vec<(String, String)> = Vec::new();
    let mut enabled = true;
    let mut order = default_order;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[')
        {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = env.expand(v.trim());
        match key {
            "name" => {
                if !val.is_empty() {
                    name = val;
                }
            }
            "description" => description = val,
            "exec" => exec_raw = Some(val),
            "type" => {
                service_type = match val.as_str() {
                    "oneshot" => ServiceType::Oneshot,
                    _ => ServiceType::Service,
                };
            }
            "after" => {
                after = val
                    .split(|c: char| c == ',' || c.is_ascii_whitespace())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
            }
            "restart" => {
                restart = match val.as_str() {
                    "always" => RestartPolicy::Always,
                    "no" | "never" | "false" => RestartPolicy::No,
                    _ => RestartPolicy::OnFailure,
                };
            }
            "ready_socket" => {
                if !val.is_empty() {
                    ready_socket = Some(PathBuf::from(val));
                }
            }
            "adopt_socket" => {
                adopt_socket = matches!(val.as_str(), "true" | "1" | "yes");
            }
            "ready_delay_ms" => {
                if let Ok(ms) = val.parse::<u64>() {
                    ready_delay_ms = ms;
                }
            }
            "requires_bin" => {
                if !val.is_empty() {
                    requires_bin = Some(val);
                }
            }
            "env" => {
                if let Some((ek, ev)) = val.split_once('=') {
                    extra_env.push((ek.trim().to_string(), ev.trim().to_string()));
                }
            }
            "enabled" => {
                enabled = !matches!(val.as_str(), "false" | "0" | "no");
            }
            "order" => {
                if let Ok(o) = val.parse::<u32>() {
                    order = o;
                }
            }
            _ => {}
        }
    }

    let exec_str = exec_raw.ok_or_else(|| "missing required 'exec' key".to_string())?;
    let exec = split_argv(&exec_str);
    if exec.is_empty() {
        return Err("empty 'exec' command".to_string());
    }
    if service_type == ServiceType::Oneshot && restart == RestartPolicy::OnFailure {
        restart = RestartPolicy::No;
    }

    Ok(ServiceSpec {
        name,
        description,
        exec,
        service_type,
        after,
        restart,
        ready_socket,
        adopt_socket,
        ready_delay_ms,
        requires_bin,
        env: extra_env,
        enabled,
        order,
    })
}

fn split_argv(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in s.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_ascii_whitespace() && !in_single && !in_double {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}
