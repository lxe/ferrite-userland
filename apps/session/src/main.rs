mod config;
mod supervisor;
mod sys;

use config::SessionEnv;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};
use supervisor::{Supervisor, control_socket_path, service_log_path, socket_is_alive};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env = SessionEnv::detect();

    match args.first().map(String::as_str) {
        Some("run") => cmd_run(env),
        Some("status") | None => cmd_status(&env),
        Some("start") => cmd_simple(&env, "start", args.get(1).map(String::as_str)),
        Some("stop") => cmd_simple(&env, "stop", args.get(1).map(String::as_str)),
        Some("restart") => cmd_simple(&env, "restart", args.get(1).map(String::as_str)),
        Some("reload") => cmd_noarg(&env, "reload"),
        Some("shutdown") => cmd_noarg(&env, "shutdown"),
        Some("logs") => cmd_logs(&env, &args[1..]),
        Some("ensure-dbus") => cmd_ensure_dbus(&env),
        Some("-h" | "--help" | "help") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("ferrite-session: unknown command '{other}' (try --help)");
            ExitCode::from(2)
        }
    }
}

fn print_help() {
    println!(
        "ferrite-session — lightweight systemd-free user session supervisor for Ferrite OS

USAGE:
  ferrite-session [COMMAND]

COMMANDS:
  run                   Run the session supervisor daemon
  status                Show managed service states (default)
  start <service>       Start a service
  stop <service>        Stop a service
  restart <service>     Restart a service
  logs <service> [-n N] Print recent log lines for a service (default 40)
  reload                Reload /etc/ferrite/services.d and ~/.config/ferrite/services.d
  shutdown              Stop all supervised services and exit the supervisor
  ensure-dbus           Start session dbus-daemon if needed and print bus address"
    );
}

fn cmd_run(env: SessionEnv) -> ExitCode {
    match Supervisor::start(env) {
        Ok(mut sup) => {
            sup.run_forever();
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ferrite-session: {e}");
            ExitCode::FAILURE
        }
    }
}

fn send_ipc(env: &SessionEnv, req: &str) -> Result<String, String> {
    let sock = control_socket_path(env);
    let mut stream = UnixStream::connect(&sock).map_err(|e| {
        format!(
            "cannot connect to supervisor at {} ({e}) — is 'ferrite-session run' active?",
            sock.display()
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    stream
        .write_all(format!("{req}\n").as_bytes())
        .map_err(|e| format!("write error: {e}"))?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut resp = String::new();
    stream
        .read_to_string(&mut resp)
        .map_err(|e| format!("read error: {e}"))?;
    Ok(resp)
}

fn cmd_status(env: &SessionEnv) -> ExitCode {
    let resp = match send_ipc(env, "status") {
        Ok(r) => r,
        Err(e) => {
            eprintln!("ferrite-session: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut lines = resp.lines();
    let Some(first) = lines.next() else {
        eprintln!("ferrite-session: empty response");
        return ExitCode::FAILURE;
    };
    if !first.starts_with("OK") {
        eprintln!("ferrite-session: {first}");
        return ExitCode::FAILURE;
    }

    println!(
        "{:<16} {:<10} {:<8} {:<9} {:<9} {}",
        "SERVICE", "STATE", "PID", "UPTIME", "RESTARTS", "DETAIL"
    );
    for line in lines {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 6 {
            continue;
        }
        println!(
            "{:<16} {:<10} {:<8} {:<9} {:<9} {}",
            cols[0], cols[1], cols[2], cols[3], cols[4], cols[5]
        );
    }
    ExitCode::SUCCESS
}

fn cmd_simple(env: &SessionEnv, verb: &str, target: Option<&str>) -> ExitCode {
    let Some(name) = target else {
        eprintln!("ferrite-session: usage: ferrite-session {verb} <service>");
        return ExitCode::from(2);
    };
    match send_ipc(env, &format!("{verb} {name}")) {
        Ok(resp) => {
            let trimmed = resp.trim();
            if let Some(msg) = trimmed.strip_prefix("OK ") {
                println!("{msg}");
                ExitCode::SUCCESS
            } else if trimmed == "OK" {
                ExitCode::SUCCESS
            } else {
                eprintln!("ferrite-session: {}", trimmed.strip_prefix("ERR ").unwrap_or(trimmed));
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("ferrite-session: {e}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_noarg(env: &SessionEnv, verb: &str) -> ExitCode {
    match send_ipc(env, verb) {
        Ok(resp) => {
            let trimmed = resp.trim();
            if let Some(msg) = trimmed.strip_prefix("OK ") {
                println!("{msg}");
                ExitCode::SUCCESS
            } else if trimmed == "OK" {
                ExitCode::SUCCESS
            } else {
                eprintln!("ferrite-session: {}", trimmed.strip_prefix("ERR ").unwrap_or(trimmed));
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("ferrite-session: {e}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_logs(env: &SessionEnv, args: &[String]) -> ExitCode {
    let Some(name) = args.first() else {
        eprintln!("ferrite-session: usage: ferrite-session logs <service> [-n N]");
        return ExitCode::from(2);
    };
    let mut max_lines: usize = 40;
    if args.get(1).map(String::as_str) == Some("-n") {
        if let Some(n) = args.get(2).and_then(|s| s.parse::<usize>().ok()) {
            max_lines = n;
        }
    }
    let path = service_log_path(env, name);
    match fs::read_to_string(&path) {
        Ok(content) => {
            let all: Vec<&str> = content.lines().collect();
            let start = all.len().saturating_sub(max_lines);
            for line in &all[start..] {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ferrite-session: cannot read {}: {e}", path.display());
            ExitCode::FAILURE
        }
    }
}

fn cmd_ensure_dbus(env: &SessionEnv) -> ExitCode {
    let _ = fs::create_dir_all(&env.runtime_dir);
    let bus_sock = env.runtime_dir.join("bus");
    if socket_is_alive(&bus_sock) {
        println!("{}", env.dbus_addr);
        return ExitCode::SUCCESS;
    }
    let _ = fs::remove_file(&bus_sock);
    let Some(dbus_bin) = sys::resolve_in_path("dbus-daemon", &env.path) else {
        eprintln!("ferrite-session: dbus-daemon not found");
        return ExitCode::FAILURE;
    };
    let status = Command::new(dbus_bin)
        .args([
            "--session",
            &format!("--address={}", env.dbus_addr),
            "--fork",
            "--nopidfile",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    if !matches!(status, Ok(s) if s.success()) {
        eprintln!("ferrite-session: failed to start dbus-daemon");
        return ExitCode::FAILURE;
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if socket_is_alive(&bus_sock) {
            println!("{}", env.dbus_addr);
            return ExitCode::SUCCESS;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("ferrite-session: timed out waiting for {}", bus_sock.display());
    ExitCode::FAILURE
}
