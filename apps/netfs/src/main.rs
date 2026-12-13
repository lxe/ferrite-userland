mod config;
mod discovery;
mod fuse_smb;
mod protocol;

use config::{
    default_mount_point, ensure_dir_exists, load_mounts_config, mount_base_dir,
    save_mounts_config, socket_path, write_runtime_mounts_snapshot,
};
use discovery::DiscoveryEngine;
use fuse_smb::{connect_smb_client, mount_smb_share, ActiveMountHandle};
use protocol::{make_mount_id, MountConfig, MountStatus, RpcRequest, RpcResponse, ShareEntry};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Mutex;

struct ActiveEntry {
    cfg: MountConfig,
    saved: bool,
    handle: ActiveMountHandle,
}

struct DaemonState {
    discovery: Arc<DiscoveryEngine>,
    saved: Vec<MountConfig>,
    active: HashMap<String, ActiveEntry>,
    errors: HashMap<String, String>,
    rt: tokio::runtime::Handle,
}

impl DaemonState {
    fn mount_statuses(&self) -> Vec<MountStatus> {
        let mut out = Vec::new();
        let mut seen = HashMap::<String, ()>::new();

        for (id, act) in &self.active {
            seen.insert(id.clone(), ());
            out.push(MountStatus {
                id: id.clone(),
                label: act.cfg.label.clone(),
                host: act.cfg.host.clone(),
                port: act.cfg.port,
                share: act.cfg.share.clone(),
                mount_point: act.handle.mount_point.to_string_lossy().into_owned(),
                mounted: true,
                auto_mount: act.cfg.auto_mount,
                saved: act.saved,
                dialect: act.handle.info.dialect.clone(),
                encrypted: act.handle.info.encrypted,
                compression: act.handle.info.compression,
                guest: act.cfg.guest,
                username: act.cfg.username.clone(),
                error: None,
            });
        }

        for cfg in &self.saved {
            if seen.contains_key(&cfg.id) {
                continue;
            }
            let mp = if cfg.mount_point.is_empty() {
                default_mount_point(&cfg.host, &cfg.share)
                    .to_string_lossy()
                    .into_owned()
            } else {
                cfg.mount_point.clone()
            };
            out.push(MountStatus {
                id: cfg.id.clone(),
                label: cfg.label.clone(),
                host: cfg.host.clone(),
                port: cfg.port,
                share: cfg.share.clone(),
                mount_point: mp,
                mounted: false,
                auto_mount: cfg.auto_mount,
                saved: true,
                dialect: String::new(),
                encrypted: false,
                compression: false,
                guest: cfg.guest,
                username: cfg.username.clone(),
                error: self.errors.get(&cfg.id).cloned(),
            });
        }

        out.sort_by(|a, b| {
            b.mounted
                .cmp(&a.mounted)
                .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
        });
        out
    }

    fn sync_runtime_snapshot(&self) {
        write_runtime_mounts_snapshot(&self.mount_statuses());
    }
}

async fn handle_rpc(state: Arc<Mutex<DaemonState>>, req: RpcRequest) -> RpcResponse {
    match req {
        RpcRequest::Ping => RpcResponse::Pong {
            version: env!("CARGO_PKG_VERSION").into(),
        },
        RpcRequest::Discover { refresh } => {
            let discovery = {
                let st = state.lock().await;
                Arc::clone(&st.discovery)
            };
            if refresh {
                discovery.trigger_refresh();
                tokio::time::sleep(std::time::Duration::from_millis(750)).await;
            }
            RpcResponse::Hosts {
                hosts: discovery.snapshot(),
            }
        }
        RpcRequest::ListShares {
            host,
            port,
            username,
            password,
            domain,
            guest,
        } => {
            let port = if port == 0 { 445 } else { port };
            match connect_smb_client(&host, port, &username, &password, &domain, guest).await {
                Ok((mut client, info)) => match client.list_shares().await {
                    Ok(shares) => RpcResponse::Shares {
                        host,
                        dialect: info.dialect,
                        encrypted: info.encrypted,
                        shares: shares
                            .into_iter()
                            .map(|s| ShareEntry {
                                name: s.name,
                                comment: s.comment,
                                share_type: s.share_type,
                            })
                            .collect(),
                    },
                    Err(e) => RpcResponse::Error {
                        message: format!("failed to list shares on {host}: {e}"),
                    },
                },
                Err(e) => RpcResponse::Error { message: e },
            }
        }
        RpcRequest::ListMounts => {
            let st = state.lock().await;
            RpcResponse::Mounts {
                mounts: st.mount_statuses(),
            }
        }
        RpcRequest::Mount {
            host,
            port,
            share,
            label,
            username,
            password,
            domain,
            guest,
            save,
            auto_mount,
        } => {
            let host = host.trim().to_string();
            let share = share.trim().trim_matches('/').to_string();
            if host.is_empty() || share.is_empty() {
                return RpcResponse::Error {
                    message: "host and share are required".into(),
                };
            }
            let port = if port == 0 { 445 } else { port };
            let id = make_mount_id(&host, &share);
            let label = if label.trim().is_empty() {
                format!("{share} on {host}")
            } else {
                label.trim().to_string()
            };

            // If already mounted, return its current status
            let (existing_cfg, rt) = {
                let st = state.lock().await;
                if st.active.contains_key(&id) {
                    let status = st
                        .mount_statuses()
                        .into_iter()
                        .find(|m| m.id == id)
                        .unwrap();
                    return RpcResponse::Mounted { mount: status };
                }
                let prev = st.saved.iter().find(|c| c.id == id).cloned();
                (prev, st.rt.clone())
            };

            // Reuse saved credentials if caller passed empty creds for a saved drive
            let (eff_user, eff_pass, eff_dom, eff_guest) =
                if let Some(ref prev) = existing_cfg {
                    if !prev.guest && guest && username.is_empty() && password.is_empty() {
                        (
                            prev.username.clone(),
                            prev.password.clone(),
                            prev.domain.clone(),
                            false,
                        )
                    } else {
                        (username, password, domain, guest)
                    }
                } else {
                    (username, password, domain, guest)
                };

            let mount_point = existing_cfg
                .as_ref()
                .filter(|c| !c.mount_point.is_empty())
                .map(|c| PathBuf::from(&c.mount_point))
                .unwrap_or_else(|| default_mount_point(&host, &share));

            match mount_smb_share(
                &host,
                port,
                &share,
                &eff_user,
                &eff_pass,
                &eff_dom,
                eff_guest,
                mount_point.clone(),
                rt,
            )
            .await
            {
                Ok(handle) => {
                    let cfg = MountConfig {
                        id: id.clone(),
                        label: label.clone(),
                        host: host.clone(),
                        port,
                        share: share.clone(),
                        username: eff_user,
                        password: eff_pass,
                        domain: eff_dom,
                        guest: eff_guest,
                        auto_mount,
                        mount_point: mount_point.to_string_lossy().into_owned(),
                    };
                    let mut st = state.lock().await;
                    st.errors.remove(&id);
                    let is_saved = save || existing_cfg.is_some();
                    if save {
                        if let Some(pos) = st.saved.iter().position(|c| c.id == id) {
                            st.saved[pos] = cfg.clone();
                        } else {
                            st.saved.push(cfg.clone());
                        }
                        if let Err(e) = save_mounts_config(&st.saved) {
                            eprintln!("ferrite-netfs: save_mounts_config failed: {e}");
                        }
                    }
                    st.active.insert(
                        id.clone(),
                        ActiveEntry {
                            cfg,
                            saved: is_saved,
                            handle,
                        },
                    );
                    st.sync_runtime_snapshot();
                    let status = st
                        .mount_statuses()
                        .into_iter()
                        .find(|m| m.id == id)
                        .unwrap();
                    RpcResponse::Mounted { mount: status }
                }
                Err(e) => {
                    let mut st = state.lock().await;
                    st.errors.insert(id, e.clone());
                    st.sync_runtime_snapshot();
                    RpcResponse::Error { message: e }
                }
            }
        }
        RpcRequest::Unmount { target } => {
            let removed = {
                let mut st = state.lock().await;
                let key = if st.active.contains_key(&target) {
                    Some(target.clone())
                } else {
                    st.active
                        .iter()
                        .find(|(_, a)| {
                            a.handle.mount_point.to_string_lossy() == target
                                || format!("//{}/{}", a.cfg.host, a.cfg.share) == target
                        })
                        .map(|(k, _)| k.clone())
                };
                let entry = key.and_then(|k| st.active.remove(&k));
                st.sync_runtime_snapshot();
                entry
            };
            if let Some(act) = removed {
                let label = act.cfg.label.clone();
                tokio::task::spawn_blocking(move || act.handle.unmount()).await.ok();
                RpcResponse::Ok {
                    message: format!("unmounted {label}"),
                }
            } else {
                RpcResponse::Error {
                    message: format!("mount '{target}' is not active"),
                }
            }
        }
        RpcRequest::Forget { id } => {
            let removed = {
                let mut st = state.lock().await;
                let entry = st.active.remove(&id);
                st.saved.retain(|c| c.id != id);
                st.errors.remove(&id);
                let _ = save_mounts_config(&st.saved);
                st.sync_runtime_snapshot();
                entry
            };
            if let Some(act) = removed {
                tokio::task::spawn_blocking(move || act.handle.unmount()).await.ok();
            }
            RpcResponse::Ok {
                message: format!("removed saved drive {id}"),
            }
        }
        RpcRequest::SetAutoMount { id, auto_mount } => {
            let mut st = state.lock().await;
            let mut found = false;
            let mut in_saved = false;
            for c in &mut st.saved {
                if c.id == id {
                    c.auto_mount = auto_mount;
                    found = true;
                    in_saved = true;
                }
            }
            if let Some(act) = st.active.get_mut(&id) {
                act.cfg.auto_mount = auto_mount;
                act.saved = in_saved || auto_mount;
                if auto_mount && !in_saved {
                    let cfg = act.cfg.clone();
                    st.saved.push(cfg);
                }
                found = true;
            }
            if !found {
                return RpcResponse::Error {
                    message: format!("unknown drive '{id}'"),
                };
            }
            let _ = save_mounts_config(&st.saved);
            st.sync_runtime_snapshot();
            RpcResponse::Ok {
                message: format!("auto_mount set to {auto_mount}"),
            }
        }
    }
}

async fn run_daemon() -> Result<(), String> {
    let sock_path = socket_path();
    if let Some(parent) = sock_path.parent() {
        ensure_dir_exists(parent)?;
    }
    ensure_dir_exists(&mount_base_dir())?;

    // If another daemon is already listening, exit cleanly
    if UnixStream::connect(&sock_path).await.is_ok() {
        eprintln!("ferrite-netfs: daemon already running at {}", sock_path.display());
        return Ok(());
    }
    let _ = std::fs::remove_file(&sock_path);

    let listener = UnixListener::bind(&sock_path)
        .map_err(|e| format!("bind {}: {e}", sock_path.display()))?;

    let discovery = DiscoveryEngine::start();
    let saved = load_mounts_config();
    let state = Arc::new(Mutex::new(DaemonState {
        discovery,
        saved: saved.clone(),
        active: HashMap::new(),
        errors: HashMap::new(),
        rt: tokio::runtime::Handle::current(),
    }));

    {
        let st = state.lock().await;
        st.sync_runtime_snapshot();
    }

    // Auto-mount saved drives asynchronously after startup
    let auto_state = Arc::clone(&state);
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        for cfg in saved.into_iter().filter(|c| c.auto_mount) {
            let req = RpcRequest::Mount {
                host: cfg.host,
                port: cfg.port,
                share: cfg.share,
                label: cfg.label,
                username: cfg.username,
                password: cfg.password,
                domain: cfg.domain,
                guest: cfg.guest,
                save: false,
                auto_mount: true,
            };
            let _ = handle_rpc(Arc::clone(&auto_state), req).await;
        }
    });

    eprintln!(
        "ferrite-netfs: daemon listening on {} (Bonjour/mDNS + WS-Discovery + SMB2/3 FUSE)",
        sock_path.display()
    );

    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    let mut sigint =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok();

    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _)) => {
                        let st = Arc::clone(&state);
                        tokio::spawn(async move {
                            handle_client_stream(st, stream).await;
                        });
                    }
                    Err(e) => {
                        eprintln!("ferrite-netfs: accept error: {e}");
                    }
                }
            }
            _ = async {
                if let Some(ref mut s) = sigterm { s.recv().await; } else { std::future::pending::<()>().await; }
            } => break,
            _ = async {
                if let Some(ref mut s) = sigint { s.recv().await; } else { std::future::pending::<()>().await; }
            } => break,
        }
    }

    // Graceful shutdown: unmount all active FUSE shares
    let handles: Vec<ActiveMountHandle> = {
        let mut st = state.lock().await;
        let drained = st.active.drain().map(|(_, e)| e.handle).collect();
        st.sync_runtime_snapshot();
        drained
    };
    for h in handles {
        h.unmount();
    }
    let _ = std::fs::remove_file(&sock_path);
    Ok(())
}

async fn handle_client_stream(state: Arc<Mutex<DaemonState>>, stream: UnixStream) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    while let Ok(n) = reader.read_line(&mut line).await {
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            line.clear();
            continue;
        }
        let resp = match serde_json::from_str::<RpcRequest>(trimmed) {
            Ok(req) => handle_rpc(Arc::clone(&state), req).await,
            Err(e) => RpcResponse::Error {
                message: format!("invalid JSON request: {e}"),
            },
        };
        if let Ok(mut out) = serde_json::to_string(&resp) {
            out.push('\n');
            if write_half.write_all(out.as_bytes()).await.is_err() {
                break;
            }
        }
        line.clear();
    }
}

async fn send_rpc(req: &RpcRequest) -> Result<RpcResponse, String> {
    let sock = socket_path();
    let mut stream = UnixStream::connect(&sock)
        .await
        .map_err(|e| format!("ferrite-netfs daemon not running ({}): {e}", sock.display()))?;
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .await
        .map_err(|e| format!("write rpc: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut resp_line = String::new();
    reader
        .read_line(&mut resp_line)
        .await
        .map_err(|e| format!("read rpc: {e}"))?;
    serde_json::from_str::<RpcResponse>(resp_line.trim())
        .map_err(|e| format!("decode rpc response: {e}"))
}

fn parse_smb_url(input: &str) -> (String, u16, Option<String>) {
    let s = input
        .trim()
        .strip_prefix("smb://")
        .or_else(|| input.trim().strip_prefix("//"))
        .unwrap_or(input.trim());
    let mut parts = s.splitn(2, '/');
    let host_port = parts.next().unwrap_or("");
    let share = parts
        .next()
        .map(|p| p.trim_matches('/').to_string())
        .filter(|p| !p.is_empty());
    let (host, port) = if let Some((h, p)) = host_port.rsplit_once(':') {
        if let Ok(pn) = p.parse::<u16>() {
            (h.to_string(), pn)
        } else {
            (host_port.to_string(), 445)
        }
    } else {
        (host_port.to_string(), 445)
    };
    (host, port, share)
}

fn print_usage() {
    eprintln!(
        "ferrite-netfs — Ferrite OS Network Discovery (Bonjour/mDNS + WS-Discovery) & SMB2/3 Mounter

USAGE:
  ferrite-netfs daemon
  ferrite-netfs discover [--refresh] [--json]
  ferrite-netfs shares <host[:port]> [--user U --pass P --domain D] [--json]
  ferrite-netfs mount <smb://host[:port]/share | host share> [options] [--json]
      --user <U> --pass <P> --domain <D> --label <name> --no-save --no-auto
  ferrite-netfs unmount <id|mountpoint> [--json]
  ferrite-netfs list [--json]
  ferrite-netfs forget <id> [--json]
  ferrite-netfs auto-mount <id> <on|off> [--json]"
    );
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print_usage();
        return;
    }

    let json_out = args.iter().any(|a| a == "--json");
    let cmd = args[0].as_str();

    if cmd == "daemon" {
        if let Err(e) = run_daemon().await {
            eprintln!("ferrite-netfs: {e}");
            std::process::exit(1);
        }
        return;
    }

    let req = match cmd {
        "ping" => RpcRequest::Ping,
        "discover" => RpcRequest::Discover {
            refresh: args.iter().any(|a| a == "--refresh" || a == "-r"),
        },
        "list" | "mounts" => RpcRequest::ListMounts,
        "shares" => {
            let Some(raw_host) = args.get(1) else {
                eprintln!("missing host");
                std::process::exit(2);
            };
            let (host, port, _) = parse_smb_url(raw_host);
            let mut username = String::new();
            let mut password = String::new();
            let mut domain = String::new();
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--user" | "-u" if i + 1 < args.len() => {
                        username = args[i + 1].clone();
                        i += 2;
                    }
                    "--pass" | "-p" if i + 1 < args.len() => {
                        password = args[i + 1].clone();
                        i += 2;
                    }
                    "--domain" | "-d" if i + 1 < args.len() => {
                        domain = args[i + 1].clone();
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            let guest = username.is_empty() && password.is_empty();
            RpcRequest::ListShares {
                host,
                port,
                username,
                password,
                domain,
                guest,
            }
        }
        "mount" => {
            let Some(first) = args.get(1) else {
                eprintln!("missing server/share");
                std::process::exit(2);
            };
            let (host, port, url_share) = parse_smb_url(first);
            let mut i = 2;
            let share = if let Some(s) = url_share {
                s
            } else if let Some(s) = args.get(2).filter(|s| !s.starts_with('-')) {
                i = 3;
                s.clone()
            } else {
                eprintln!("missing share name");
                std::process::exit(2);
            };
            let mut label = String::new();
            let mut username = String::new();
            let mut password = String::new();
            let mut domain = String::new();
            let mut save = true;
            let mut auto_mount = true;
            while i < args.len() {
                match args[i].as_str() {
                    "--user" | "-u" if i + 1 < args.len() => {
                        username = args[i + 1].clone();
                        i += 2;
                    }
                    "--pass" | "-p" if i + 1 < args.len() => {
                        password = args[i + 1].clone();
                        i += 2;
                    }
                    "--domain" | "-d" if i + 1 < args.len() => {
                        domain = args[i + 1].clone();
                        i += 2;
                    }
                    "--label" if i + 1 < args.len() => {
                        label = args[i + 1].clone();
                        i += 2;
                    }
                    "--no-save" => {
                        save = false;
                        i += 1;
                    }
                    "--no-auto" => {
                        auto_mount = false;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            let guest = username.is_empty() && password.is_empty();
            RpcRequest::Mount {
                host,
                port,
                share,
                label,
                username,
                password,
                domain,
                guest,
                save,
                auto_mount,
            }
        }
        "unmount" | "umount" => {
            let Some(target) = args.get(1) else {
                eprintln!("missing target");
                std::process::exit(2);
            };
            RpcRequest::Unmount {
                target: target.clone(),
            }
        }
        "forget" => {
            let Some(id) = args.get(1) else {
                eprintln!("missing id");
                std::process::exit(2);
            };
            RpcRequest::Forget { id: id.clone() }
        }
        "auto-mount" => {
            let (Some(id), Some(val)) = (args.get(1), args.get(2)) else {
                eprintln!("usage: ferrite-netfs auto-mount <id> <on|off>");
                std::process::exit(2);
            };
            let on = matches!(val.as_str(), "on" | "true" | "1" | "yes");
            RpcRequest::SetAutoMount {
                id: id.clone(),
                auto_mount: on,
            }
        }
        other => {
            eprintln!("unknown subcommand: {other}");
            print_usage();
            std::process::exit(2);
        }
    };

    match send_rpc(&req).await {
        Ok(resp) => {
            if json_out {
                println!("{}", serde_json::to_string(&resp).unwrap());
                if matches!(resp, RpcResponse::Error { .. }) {
                    std::process::exit(1);
                }
                return;
            }
            match resp {
                RpcResponse::Pong { version } => println!("ferrite-netfs v{version} (running)"),
                RpcResponse::Hosts { hosts } => {
                    if hosts.is_empty() {
                        println!("No local network hosts discovered yet.");
                    } else {
                        for h in hosts {
                            let ip = h.addresses.first().cloned().unwrap_or_default();
                            println!(
                                "{:<24} {:<18} [{}] ({})",
                                h.name,
                                ip,
                                h.protocols.join(","),
                                h.source
                            );
                        }
                    }
                }
                RpcResponse::Shares {
                    host,
                    dialect,
                    encrypted,
                    shares,
                } => {
                    println!(
                        "{host} · {dialect}{}",
                        if encrypted { " · Encrypted" } else { "" }
                    );
                    for s in shares {
                        if s.comment.is_empty() {
                            println!("  /{}", s.name);
                        } else {
                            println!("  /{:<20} {}", s.name, s.comment);
                        }
                    }
                }
                RpcResponse::Mounts { mounts } => {
                    if mounts.is_empty() {
                        println!("No network drives mounted or saved.");
                    } else {
                        for m in mounts {
                            let state = if m.mounted { "mounted" } else { "saved" };
                            let proto = if m.dialect.is_empty() {
                                "SMB".into()
                            } else if m.encrypted {
                                format!("{} · Encrypted", m.dialect)
                            } else {
                                m.dialect
                            };
                            println!(
                                "[{state:<7}] {:<24} //{}/{} -> {} ({proto})",
                                m.label, m.host, m.share, m.mount_point
                            );
                        }
                    }
                }
                RpcResponse::Mounted { mount } => {
                    println!(
                        "Mounted //{}/{} at {} ({})",
                        mount.host, mount.share, mount.mount_point, mount.dialect
                    );
                }
                RpcResponse::Ok { message } => println!("{message}"),
                RpcResponse::Error { message } => {
                    eprintln!("error: {message}");
                    std::process::exit(1);
                }
            }
        }
        Err(e) => {
            if json_out {
                println!(
                    "{}",
                    serde_json::to_string(&RpcResponse::Error { message: e }).unwrap()
                );
            } else {
                eprintln!("error: {e}");
            }
            std::process::exit(1);
        }
    }
}
