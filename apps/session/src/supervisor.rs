use crate::config::{RestartPolicy, ServiceSpec, ServiceType, SessionEnv, load_services};
use crate::sys::{self, SIGKILL, SIGTERM, WaitStatus};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HEALTHY_RESET_SECS: u64 = 15;
const MAX_BACKOFF_MS: u64 = 5_000;
const BASE_BACKOFF_MS: u64 = 250;
const STOP_GRACE_MS: u64 = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    Starting,
    Ready,
    Done,
    External,
    Backoff,
    Stopped,
    Failed,
    Skipped,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Pending => "pending",
            State::Starting => "starting",
            State::Ready => "ready",
            State::Done => "done",
            State::External => "external",
            State::Backoff => "backoff",
            State::Stopped => "stopped",
            State::Failed => "failed",
            State::Skipped => "skipped",
        }
    }

    pub fn satisfies_dep(self) -> bool {
        matches!(self, State::Ready | State::Done | State::External | State::Skipped)
    }
}

struct ServiceRuntime {
    spec: ServiceSpec,
    state: State,
    pid: Option<i32>,
    started_at: Option<Instant>,
    restarts: u32,
    consecutive_failures: u32,
    next_retry_at: Option<Instant>,
    last_exit: Option<String>,
    stopping_since: Option<Instant>,
    restart_after_stop: bool,
    log_path: PathBuf,
}

impl ServiceRuntime {
    fn new(spec: ServiceSpec, logs_dir: &Path) -> Self {
        let log_path = logs_dir.join(format!("{}.log", spec.name));
        let state = if !spec.enabled {
            State::Skipped
        } else {
            State::Pending
        };
        Self {
            spec,
            state,
            pid: None,
            started_at: None,
            restarts: 0,
            consecutive_failures: 0,
            next_retry_at: None,
            last_exit: None,
            stopping_since: None,
            restart_after_stop: false,
            log_path,
        }
    }

    fn uptime_secs(&self) -> Option<u64> {
        self.started_at.map(|t| t.elapsed().as_secs())
    }
}

pub struct Supervisor {
    env: SessionEnv,
    services: BTreeMap<String, ServiceRuntime>,
    order: Vec<String>,
    logs_dir: PathBuf,
    sock_path: PathBuf,
    _lock_file: File,
    listener: UnixListener,
    quitting: bool,
}

pub fn control_socket_path(env: &SessionEnv) -> PathBuf {
    env.runtime_dir.join("ferrite-session.sock")
}

pub fn service_log_path(env: &SessionEnv, name: &str) -> PathBuf {
    env.runtime_dir.join("services").join(format!("{name}.log"))
}

pub fn socket_is_alive(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Supervisor {
    pub fn start(env: SessionEnv) -> Result<Self, String> {
        fs::create_dir_all(&env.runtime_dir)
            .map_err(|e| format!("failed to create runtime dir {}: {e}", env.runtime_dir.display()))?;
        let logs_dir = env.runtime_dir.join("services");
        fs::create_dir_all(&logs_dir)
            .map_err(|e| format!("failed to create logs dir {}: {e}", logs_dir.display()))?;

        let lock_path = env.runtime_dir.join("ferrite-session.lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("failed to open lock {}: {e}", lock_path.display()))?;

        if !sys::try_lock_file(lock_file.as_raw_fd()) {
            return Err("another ferrite-session instance is already running".to_string());
        }

        let sock_path = control_socket_path(&env);
        let _ = fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path)
            .map_err(|e| format!("failed to bind {}: {e}", sock_path.display()))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("failed to set nonblocking socket: {e}"))?;

        sys::install_signal_handlers();
        sys::set_child_subreaper();

        let specs = load_services(&env);
        let mut services = BTreeMap::new();
        let mut order = Vec::new();
        for spec in specs {
            order.push(spec.name.clone());
            services.insert(spec.name.clone(), ServiceRuntime::new(spec, &logs_dir));
        }

        Ok(Self {
            env,
            services,
            order,
            logs_dir,
            sock_path,
            _lock_file: lock_file,
            listener,
            quitting: false,
        })
    }

    pub fn run_forever(&mut self) {
        let mut last_ext_check = Instant::now();
        while !self.quitting && !sys::shutdown_requested() {
            if sys::take_reload_requested() {
                let _ = self.reload_configs();
            }

            self.reap_children();
            self.advance_stopping();
            self.advance_readiness();
            let now = Instant::now();
            let check_external = now.duration_since(last_ext_check) >= Duration::from_secs(5);
            if check_external {
                last_ext_check = now;
            }
            self.advance_starts(check_external);
            self.poll_control_clients();

            let active_transition = self.services.values().any(|s| {
                s.stopping_since.is_some()
                    || matches!(s.state, State::Pending | State::Starting | State::Backoff)
            });
            let wait_ms = if active_transition { 25 } else { 500 };
            self.wait_control_or_timeout(wait_ms);
        }

        self.shutdown_all();
        let _ = fs::remove_file(&self.sock_path);
    }

    fn wait_control_or_timeout(&self, timeout_ms: i32) {
        use std::os::fd::AsRawFd;
        #[repr(C)]
        struct PollFd {
            fd: i32,
            events: i16,
            revents: i16,
        }
        unsafe extern "C" {
            fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
        }
        let mut pfd = PollFd {
            fd: self.listener.as_raw_fd(),
            events: 0x0001, // POLLIN
            revents: 0,
        };
        unsafe {
            poll(&mut pfd, 1, timeout_ms);
        }
    }

    fn deps_satisfied(&self, name: &str) -> bool {
        let Some(svc) = self.services.get(name) else {
            return false;
        };
        for dep in &svc.spec.after {
            if let Some(d) = self.services.get(dep) {
                if !d.state.satisfies_dep() {
                    return false;
                }
            }
        }
        true
    }

    fn advance_starts(&mut self, check_external: bool) {
        let now = Instant::now();
        let names = self.order.clone();
        for name in names {
            let should_start = {
                let Some(svc) = self.services.get(&name) else {
                    continue;
                };
                match svc.state {
                    State::Pending => true,
                    State::Backoff => svc.next_retry_at.map(|t| now >= t).unwrap_or(true),
                    State::External => {
                        // Rate-limited (every 5s) liveness check for adopted sockets so we don't
                        // spam dbus-daemon with 40 connections/sec.
                        if check_external && svc.spec.restart != RestartPolicy::No {
                            svc.spec.ready_socket.as_ref().is_some_and(|sock| !socket_is_alive(sock))
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            };

            if !should_start {
                continue;
            }
            if !self.deps_satisfied(&name) {
                continue;
            }
            self.spawn_service(&name);
        }
    }

    fn spawn_service(&mut self, name: &str) {
        let env_base = self.env.base_env_pairs();
        let path_env = self.env.path.clone();

        let Some(svc) = self.services.get_mut(name) else {
            return;
        };

        if !svc.spec.enabled {
            svc.state = State::Skipped;
            return;
        }

        if svc.spec.adopt_socket {
            if let Some(sock) = &svc.spec.ready_socket {
                if socket_is_alive(sock) {
                    svc.state = State::External;
                    svc.pid = None;
                    svc.started_at = Some(Instant::now());
                    svc.last_exit = Some("adopted existing socket".to_string());
                    return;
                }
            }
        }

        let check_bin = svc.spec.requires_bin.as_deref().unwrap_or(&svc.spec.exec[0]);
        if sys::resolve_in_path(check_bin, &path_env).is_none() {
            svc.state = State::Skipped;
            svc.last_exit = Some(format!("missing binary: {check_bin}"));
            return;
        }

        let program = sys::resolve_in_path(&svc.spec.exec[0], &path_env)
            .unwrap_or_else(|| PathBuf::from(&svc.spec.exec[0]));

        let log_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&svc.log_path);

        let (stdout_cfg, stderr_cfg) = match log_file {
            Ok(mut f) => {
                let _ = writeln!(
                    f,
                    "=== [ferrite-session ts={}] starting {} ({}) ===",
                    unix_timestamp(),
                    svc.spec.name,
                    svc.spec.exec.join(" ")
                );
                match f.try_clone() {
                    Ok(f2) => (Stdio::from(f), Stdio::from(f2)),
                    Err(_) => (Stdio::from(f), Stdio::null()),
                }
            }
            Err(_) => (Stdio::null(), Stdio::null()),
        };

        let mut cmd = Command::new(&program);
        if svc.spec.exec.len() > 1 {
            cmd.args(&svc.spec.exec[1..]);
        }
        cmd.stdin(Stdio::null())
            .stdout(stdout_cfg)
            .stderr(stderr_cfg);

        for (k, v) in &env_base {
            cmd.env(k, v);
        }
        for (k, v) in &svc.spec.env {
            cmd.env(k, v);
        }

        unsafe {
            cmd.pre_exec(|| sys::set_own_pgid());
        }

        match cmd.spawn() {
            Ok(child) => {
                svc.pid = Some(child.id() as i32);
                svc.started_at = Some(Instant::now());
                svc.next_retry_at = None;
                svc.stopping_since = None;
                svc.state = if svc.spec.ready_socket.is_some() || svc.spec.ready_delay_ms > 0 {
                    State::Starting
                } else if svc.spec.service_type == ServiceType::Oneshot {
                    State::Starting
                } else {
                    State::Ready
                };
            }
            Err(err) => {
                svc.pid = None;
                svc.last_exit = Some(format!("spawn error: {err}"));
                self.schedule_failure(name);
            }
        }
    }

    fn advance_readiness(&mut self) {
        let now = Instant::now();
        for svc in self.services.values_mut() {
            if svc.state != State::Starting || svc.spec.service_type == ServiceType::Oneshot {
                continue;
            }
            let elapsed_ms = svc
                .started_at
                .map(|t| now.saturating_duration_since(t).as_millis() as u64)
                .unwrap_or(0);

            let sock_ok = match &svc.spec.ready_socket {
                Some(sock) => socket_is_alive(sock),
                None => true,
            };
            let delay_ok = elapsed_ms >= svc.spec.ready_delay_ms;

            if sock_ok && delay_ok {
                svc.state = State::Ready;
            }
        }
    }

    fn reap_children(&mut self) {
        while let Some((pid, status)) = sys::wait_any_nonblocking() {
            let owner = self
                .services
                .iter()
                .find(|(_, s)| s.pid == Some(pid))
                .map(|(k, _)| k.clone());
            let Some(name) = owner else {
                continue;
            };
            self.handle_child_exit(&name, status);
        }
    }

    fn handle_child_exit(&mut self, name: &str, status: WaitStatus) {
        let exit_desc = match status {
            WaitStatus::Exited(code) => format!("exit({code})"),
            WaitStatus::Signaled(sig) => format!("sig({sig})"),
        };
        let is_clean = matches!(status, WaitStatus::Exited(0));

        let (was_stopping, restart_after, svc_type, policy, ran_healthy) = {
            let Some(svc) = self.services.get_mut(name) else {
                return;
            };
            let ran_healthy = svc
                .started_at
                .map(|t| t.elapsed() >= Duration::from_secs(HEALTHY_RESET_SECS))
                .unwrap_or(false);
            let was_stopping = svc.stopping_since.is_some();
            let restart_after = svc.restart_after_stop;
            svc.pid = None;
            svc.stopping_since = None;
            svc.restart_after_stop = false;
            svc.last_exit = Some(exit_desc.clone());
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&svc.log_path) {
                let _ = writeln!(
                    f,
                    "=== [ferrite-session ts={}] {} exited: {} ===",
                    unix_timestamp(),
                    svc.spec.name,
                    exit_desc
                );
            }
            (
                was_stopping,
                restart_after,
                svc.spec.service_type,
                svc.spec.restart,
                ran_healthy,
            )
        };

        if was_stopping {
            if let Some(svc) = self.services.get_mut(name) {
                svc.started_at = None;
                if restart_after {
                    svc.consecutive_failures = 0;
                    svc.state = State::Pending;
                } else {
                    svc.state = State::Stopped;
                }
            }
            return;
        }

        if svc_type == ServiceType::Oneshot {
            if let Some(svc) = self.services.get_mut(name) {
                svc.started_at = None;
                svc.state = if is_clean { State::Done } else { State::Failed };
            }
            return;
        }

        let should_restart = match policy {
            RestartPolicy::Always => true,
            RestartPolicy::OnFailure => !is_clean,
            RestartPolicy::No => false,
        };

        if should_restart {
            if ran_healthy {
                if let Some(svc) = self.services.get_mut(name) {
                    svc.consecutive_failures = 0;
                }
            }
            self.schedule_failure(name);
        } else if let Some(svc) = self.services.get_mut(name) {
            svc.started_at = None;
            svc.state = if is_clean { State::Stopped } else { State::Failed };
        }
    }

    fn schedule_failure(&mut self, name: &str) {
        let Some(svc) = self.services.get_mut(name) else {
            return;
        };
        svc.restarts = svc.restarts.saturating_add(1);
        svc.consecutive_failures = svc.consecutive_failures.saturating_add(1);
        let shift = svc.consecutive_failures.saturating_sub(1).min(5);
        let delay_ms = (BASE_BACKOFF_MS.saturating_mul(1u64 << shift)).min(MAX_BACKOFF_MS);
        svc.started_at = None;
        svc.next_retry_at = Some(Instant::now() + Duration::from_millis(delay_ms));
        svc.state = State::Backoff;
    }

    fn request_stop(&mut self, name: &str, restart_after: bool) -> Result<String, String> {
        let Some(svc) = self.services.get_mut(name) else {
            return Err(format!("unknown service '{name}'"));
        };
        if let Some(pid) = svc.pid {
            let _ = sys::send_signal_group(pid, SIGTERM);
            let _ = sys::send_signal(pid, SIGTERM);
            svc.stopping_since = Some(Instant::now());
            svc.restart_after_stop = restart_after;
            Ok(if restart_after {
                format!("restarting {name}")
            } else {
                format!("stopping {name}")
            })
        } else {
            svc.next_retry_at = None;
            svc.started_at = None;
            if restart_after {
                svc.consecutive_failures = 0;
                svc.state = State::Pending;
                Ok(format!("restarting {name}"))
            } else {
                svc.state = State::Stopped;
                Ok(format!("stopped {name}"))
            }
        }
    }

    fn request_start(&mut self, name: &str) -> Result<String, String> {
        let Some(svc) = self.services.get_mut(name) else {
            return Err(format!("unknown service '{name}'"));
        };
        if svc.pid.is_some() || svc.state == State::External {
            return Ok(format!("{name} is already running"));
        }
        svc.spec.enabled = true;
        svc.consecutive_failures = 0;
        svc.next_retry_at = None;
        svc.stopping_since = None;
        svc.restart_after_stop = false;
        svc.state = State::Pending;
        Ok(format!("starting {name}"))
    }

    fn advance_stopping(&mut self) {
        let now = Instant::now();
        for svc in self.services.values_mut() {
            let Some(since) = svc.stopping_since else {
                continue;
            };
            if now.saturating_duration_since(since) >= Duration::from_millis(STOP_GRACE_MS) {
                if let Some(pid) = svc.pid {
                    let _ = sys::send_signal_group(pid, SIGKILL);
                    let _ = sys::send_signal(pid, SIGKILL);
                }
            }
        }
    }

    fn reload_configs(&mut self) -> String {
        let specs = load_services(&self.env);
        let mut new_map: BTreeMap<String, ServiceSpec> = BTreeMap::new();
        let mut new_order = Vec::new();
        for s in specs {
            new_order.push(s.name.clone());
            new_map.insert(s.name.clone(), s);
        }

        let mut added = 0u32;
        let mut updated = 0u32;
        let mut removed = 0u32;

        // Stop & remove deleted services
        let existing_names: Vec<String> = self.services.keys().cloned().collect();
        for name in existing_names {
            if !new_map.contains_key(&name) {
                let _ = self.request_stop(&name, false);
                if let Some(s) = self.services.get(&name) {
                    if s.pid.is_none() {
                        self.services.remove(&name);
                    }
                }
                removed += 1;
            }
        }

        // Add or update
        for (name, spec) in new_map {
            if let Some(cur) = self.services.get_mut(&name) {
                if cur.spec != spec {
                    let was_running = cur.pid.is_some();
                    cur.spec = spec;
                    if !cur.spec.enabled {
                        let _ = self.request_stop(&name, false);
                    } else if was_running {
                        let _ = self.request_stop(&name, true);
                    } else {
                        cur.state = State::Pending;
                    }
                    updated += 1;
                }
            } else {
                self.services
                    .insert(name, ServiceRuntime::new(spec, &self.logs_dir));
                added += 1;
            }
        }

        self.order = new_order;
        format!("reloaded (added={added}, updated={updated}, removed={removed})")
    }

    fn format_status(&self) -> String {
        let mut out = String::new();
        for name in &self.order {
            let Some(svc) = self.services.get(name) else {
                continue;
            };
            let pid_str = svc
                .pid
                .map(|p| p.to_string())
                .unwrap_or_else(|| "-".to_string());
            let up_str = svc
                .uptime_secs()
                .map(format_duration)
                .unwrap_or_else(|| "-".to_string());
            let note = if svc.state == State::Backoff {
                svc.last_exit.as_deref().unwrap_or("retrying")
            } else if svc.state == State::Skipped || svc.state == State::Failed {
                svc.last_exit.as_deref().unwrap_or("")
            } else if !svc.spec.description.is_empty() {
                svc.spec.description.as_str()
            } else {
                svc.last_exit.as_deref().unwrap_or("")
            };
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                svc.spec.name,
                svc.state.as_str(),
                pid_str,
                up_str,
                svc.restarts,
                note
            ));
        }
        out
    }

    fn poll_control_clients(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                    let mut line = String::new();
                    let read_ok = BufReader::new(&stream).read_line(&mut line).is_ok();
                    if !read_ok {
                        continue;
                    }
                    let resp = self.handle_command(line.trim());
                    let _ = stream.write_all(resp.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
    }

    fn handle_command(&mut self, cmd: &str) -> String {
        let mut parts = cmd.split_whitespace();
        match parts.next() {
            Some("status") => format!("OK\n{}", self.format_status()),
            Some("start") => match parts.next() {
                Some(name) => match self.request_start(name) {
                    Ok(msg) => format!("OK {msg}\n"),
                    Err(e) => format!("ERR {e}\n"),
                },
                None => "ERR usage: start <service>\n".into(),
            },
            Some("stop") => match parts.next() {
                Some(name) => match self.request_stop(name, false) {
                    Ok(msg) => format!("OK {msg}\n"),
                    Err(e) => format!("ERR {e}\n"),
                },
                None => "ERR usage: stop <service>\n".into(),
            },
            Some("restart") => match parts.next() {
                Some(name) => match self.request_stop(name, true) {
                    Ok(msg) => format!("OK {msg}\n"),
                    Err(e) => format!("ERR {e}\n"),
                },
                None => "ERR usage: restart <service>\n".into(),
            },
            Some("reload") => format!("OK {}\n", self.reload_configs()),
            Some("shutdown") => {
                self.quitting = true;
                "OK shutting down\n".into()
            }
            Some("ping") => "OK pong\n".into(),
            _ => "ERR unknown command\n".into(),
        }
    }

    fn shutdown_all(&mut self) {
        let rev: Vec<String> = self.order.iter().rev().cloned().collect();
        for name in &rev {
            if let Some(svc) = self.services.get_mut(name) {
                if let Some(pid) = svc.pid {
                    let _ = sys::send_signal_group(pid, SIGTERM);
                    let _ = sys::send_signal(pid, SIGTERM);
                    svc.stopping_since = Some(Instant::now());
                    svc.restart_after_stop = false;
                }
            }
        }

        let deadline = Instant::now() + Duration::from_millis(STOP_GRACE_MS);
        while Instant::now() < deadline {
            self.reap_children();
            if self.services.values().all(|s| s.pid.is_none()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        for svc in self.services.values() {
            if let Some(pid) = svc.pid {
                let _ = sys::send_signal_group(pid, SIGKILL);
                let _ = sys::send_signal(pid, SIGKILL);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
        self.reap_children();
    }
}

fn format_duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}
