//! Time, Date, Timezone, GeoIP Location, and native SNTP (RFC 4330 UDP/123) sync.

use crate::audio::write_system_file;
use std::ffi::{c_char, c_int};
use std::fs;
use std::net::{ToSocketAddrs, UdpSocket};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const NTP_UNIX_OFFSET: u64 = 2_208_988_800;
const CLOCK_REALTIME: c_int = 0;

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

#[repr(C)]
#[derive(Default)]
struct Tm {
    tm_sec: c_int,
    tm_min: c_int,
    tm_hour: c_int,
    tm_mday: c_int,
    tm_mon: c_int,
    tm_year: c_int,
    tm_wday: c_int,
    tm_yday: c_int,
    tm_isdst: c_int,
    tm_gmtoff: isize,
    tm_zone: *const c_char,
}

unsafe extern "C" {
    fn clock_settime(clk_id: c_int, tp: *const Timespec) -> c_int;
    fn tzset();
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
    fn mktime(tm: *mut Tm) -> i64;
}

#[derive(Clone, Debug)]
pub struct TimeConfig {
    pub ntp_enabled: bool,
    pub ntp_server: String,
    pub auto_tz: bool,
    pub use_24h: bool,
    pub location_label: String,
}

impl Default for TimeConfig {
    fn default() -> Self {
        Self {
            ntp_enabled: true,
            ntp_server: "pool.ntp.org".into(),
            auto_tz: true,
            use_24h: true,
            location_label: String::new(),
        }
    }
}

pub fn config_path() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
    format!("{home}/.config/ferrite/time.conf")
}

pub fn load_config() -> TimeConfig {
    let mut c = TimeConfig::default();
    let Ok(text) = fs::read_to_string(config_path()) else {
        return c;
    };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "ntp_enabled" => c.ntp_enabled = v != "0" && !v.eq_ignore_ascii_case("false"),
            "ntp_server" if !v.is_empty() => c.ntp_server = v.to_string(),
            "auto_tz" => c.auto_tz = v != "0" && !v.eq_ignore_ascii_case("false"),
            "use_24h" => c.use_24h = v != "0" && !v.eq_ignore_ascii_case("false"),
            "location" => c.location_label = v.to_string(),
            _ => {}
        }
    }
    c
}

pub fn save_config(c: &TimeConfig) -> Result<(), String> {
    let p = config_path();
    if let Some(parent) = Path::new(&p).parent() {
        let _ = fs::create_dir_all(parent);
    }
    let body = format!(
        "ntp_enabled={}\nntp_server={}\nauto_tz={}\nuse_24h={}\nlocation={}\n",
        if c.ntp_enabled { 1 } else { 0 },
        c.ntp_server.trim(),
        if c.auto_tz { 1 } else { 0 },
        if c.use_24h { 1 } else { 0 },
        c.location_label.trim(),
    );
    fs::write(&p, body).map_err(|e| format!("write {p}: {e}"))
}

pub fn current_timezone() -> String {
    if let Ok(target) = fs::read_link("/etc/localtime") {
        let s = target.to_string_lossy();
        if let Some(tz) = s.strip_prefix("/usr/share/zoneinfo/") {
            if !tz.is_empty() {
                return tz.to_string();
            }
        }
    }
    if let Ok(tz) = fs::read_to_string("/etc/timezone") {
        let t = tz.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    "UTC".into()
}

pub fn list_timezones() -> Vec<String> {
    let mut out = vec!["UTC".to_string()];
    let roots = [
        "America", "Europe", "Asia", "Pacific", "Australia",
        "Africa", "Atlantic", "Indian", "Antarctica",
    ];
    let base = Path::new("/usr/share/zoneinfo");
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            let path = ent.path();
            let full = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            if path.is_dir() {
                walk(&path, &full, out);
            } else if path.is_file() {
                out.push(full);
            }
        }
    }
    for r in roots {
        let p = base.join(r);
        if p.is_dir() {
            walk(&p, r, &mut out);
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn set_timezone(tz: &str) -> Result<String, String> {
    let tz = tz.trim();
    if tz.is_empty() || tz.contains("..") || tz.starts_with('/') {
        return Err("Invalid timezone".into());
    }
    let zone_file = format!("/usr/share/zoneinfo/{tz}");
    if !Path::new(&zone_file).exists() {
        return Err(format!("Timezone not found: {tz}"));
    }
    let ok = Command::new("ln")
        .args(["-sfn", &zone_file, "/etc/localtime"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
        || Command::new("sudo")
            .args(["-n", "ln", "-sfn", &zone_file, "/etc/localtime"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    if !ok {
        return Err("Failed to update /etc/localtime (need sudo)".into());
    }
    let _ = write_system_file("/etc/timezone", &format!("{tz}\n"));
    unsafe { tzset() };
    Ok(format!("Timezone set to {tz}"))
}

#[derive(Clone, Debug)]
pub struct GeoLocation {
    pub timezone: String,
    pub label: String,
}

fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = json.find(&needle)?;
    let rest = &json[pos + needle.len()..];
    let colon = rest.find(':')?;
    let after = rest[colon + 1..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut esc = false;
    for ch in after[1..].chars() {
        if esc {
            out.push(ch);
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == '"' {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

/// Detect location & IANA timezone via HTTPS GeoIP (no hardcoded user info).
pub fn detect_location() -> Result<GeoLocation, String> {
    let endpoints = [
        ("https://ipwho.is/", "id"),
        ("https://ipapi.co/json/", "timezone"),
    ];
    for (url, tz_key) in endpoints {
        let Ok(out) = Command::new("curl")
            .args(["-fsSL", "--max-time", "5", url])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let body = String::from_utf8_lossy(&out.stdout);
        // For ipwho.is, timezone is nested: "timezone":{"id":"America/...",...}
        let tz = if tz_key == "id" {
            body.find("\"timezone\"")
                .and_then(|i| extract_json_str(&body[i..], "id"))
        } else {
            extract_json_str(&body, "timezone")
        };
        if let Some(tz) = tz {
            if Path::new(&format!("/usr/share/zoneinfo/{tz}")).exists() {
                let city = extract_json_str(&body, "city").unwrap_or_default();
                let region = extract_json_str(&body, "region").unwrap_or_default();
                let country = extract_json_str(&body, "country")
                    .or_else(|| extract_json_str(&body, "country_name"))
                    .unwrap_or_default();
                let mut parts = Vec::new();
                if !city.is_empty() { parts.push(city); }
                if !region.is_empty() && Some(&region) != parts.last() { parts.push(region); }
                if !country.is_empty() { parts.push(country); }
                let label = if parts.is_empty() { tz.clone() } else { parts.join(", ") };
                return Ok(GeoLocation { timezone: tz, label });
            }
        }
    }
    Err("Could not detect timezone from network".into())
}

#[derive(Clone, Debug)]
pub struct NtpResult {
    pub server: String,
    pub unix_sec: u64,
    pub unix_nsec: u32,
    pub offset_ms: f64,
}

pub fn query_sntp(server: &str) -> Result<NtpResult, String> {
    let mut servers = Vec::new();
    let trimmed = server.trim();
    if !trimmed.is_empty() {
        servers.push(trimmed);
    }
    for fb in ["pool.ntp.org", "time.cloudflare.com", "time.google.com"] {
        if !servers.contains(&fb) {
            servers.push(fb);
        }
    }
    let mut last_err = String::from("no NTP servers reachable");
    for host in servers {
        let addr_str = if host.contains(':') { host.to_string() } else { format!("{host}:123") };
        let Ok(mut addrs) = addr_str.to_socket_addrs() else {
            last_err = format!("DNS lookup failed for {host}");
            continue;
        };
        let Some(addr) = addrs.find(|a| a.is_ipv4()).or_else(|| addr_str.to_socket_addrs().ok()?.next()) else {
            last_err = format!("no address for {host}");
            continue;
        };
        let bind_addr = if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let Ok(sock) = UdpSocket::bind(bind_addr) else {
            last_err = "UDP socket bind failed".into();
            continue;
        };
        let _ = sock.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = sock.set_write_timeout(Some(Duration::from_secs(3)));
        let mut req = [0u8; 48];
        req[0] = 0x23; // LI=0, VN=4, Mode=3 (Client)
        let t1 = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        if let Err(e) = sock.send_to(&req, addr) {
            last_err = format!("send {host}: {e}");
            continue;
        }
        let mut resp = [0u8; 48];
        match sock.recv_from(&mut resp) {
            Ok((n, _)) if n >= 48 => {
                let t4 = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                let tx_sec = u32::from_be_bytes([resp[40], resp[41], resp[42], resp[43]]) as u64;
                let tx_frac = u32::from_be_bytes([resp[44], resp[45], resp[46], resp[47]]) as u64;
                if tx_sec <= NTP_UNIX_OFFSET {
                    last_err = format!("invalid NTP timestamp from {host}");
                    continue;
                }
                let rtt_ns = t4.as_nanos().saturating_sub(t1.as_nanos()) as u64;
                let tx_unix_sec = tx_sec - NTP_UNIX_OFFSET;
                let tx_unix_nsec = ((tx_frac * 1_000_000_000) >> 32) as u64;
                // Add half RTT to estimate true server time at arrival t4
                let total_ns = tx_unix_sec
                    .saturating_mul(1_000_000_000)
                    .saturating_add(tx_unix_nsec)
                    .saturating_add(rtt_ns / 2);
                let local_ns = t4.as_nanos() as u64;
                let offset_ms = (total_ns as i128 - local_ns as i128) as f64 / 1_000_000.0;
                return Ok(NtpResult {
                    server: host.to_string(),
                    unix_sec: total_ns / 1_000_000_000,
                    unix_nsec: (total_ns % 1_000_000_000) as u32,
                    offset_ms,
                });
            }
            Ok((n, _)) => last_err = format!("short NTP packet ({n}B) from {host}"),
            Err(e) => last_err = format!("timeout/recv {host}: {e}"),
        }
    }
    Err(last_err)
}

pub fn apply_system_time(unix_sec: u64, unix_nsec: u32) -> Result<(), String> {
    let ts = Timespec {
        tv_sec: unix_sec as i64,
        tv_nsec: (unix_nsec as i64).clamp(0, 999_999_999),
    };
    let rc = unsafe { clock_settime(CLOCK_REALTIME, &ts) };
    if rc == 0 {
        return Ok(());
    }
    // Elevate via sudo invoking ourselves with --set-time-ns
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "/usr/local/bin/ferrite-settings".into());
    let arg = format!("{unix_sec}:{unix_nsec}");
    let st = Command::new("sudo")
        .args(["-n", &exe, "--set-time", &arg])
        .status()
        .map_err(|e| format!("sudo clock set failed: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err("Failed to set system clock (need root/sudo)".into())
    }
}

pub fn sync_ntp(server: &str) -> Result<NtpResult, String> {
    let res = query_sntp(server)?;
    apply_system_time(res.unix_sec, res.unix_nsec)?;
    Ok(res)
}

pub fn format_local_now(use_24h: bool) -> (String, String, String) {
    unsafe { tzset() };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let mut tm = Tm::default();
    unsafe { localtime_r(&now, &mut tm) };
    let yr = tm.tm_year + 1900;
    let mo = tm.tm_mon + 1;
    let day = tm.tm_mday;
    let date_s = format!("{yr:04}-{mo:02}-{day:02}");
    let time_s = if use_24h {
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    } else {
        let pm = tm.tm_hour >= 12;
        let h12 = match tm.tm_hour % 12 {
            0 => 12,
            h => h,
        };
        format!("{h12}:{:02}:{:02} {}", tm.tm_min, tm.tm_sec, if pm { "PM" } else { "AM" })
    };
    let off_min = tm.tm_gmtoff / 60;
    let sign = if off_min >= 0 { '+' } else { '-' };
    let abs_m = off_min.abs();
    let off_s = format!("UTC{sign}{:02}:{:02}", abs_m / 60, abs_m % 60);
    (date_s, time_s, off_s)
}

/// Parse local `YYYY-MM-DD` and `HH:MM` (or `HH:MM:SS`) and apply via `clock_settime`.
pub fn set_manual_local_datetime(date_str: &str, time_str: &str) -> Result<(), String> {
    let dparts: Vec<i32> = date_str
        .trim()
        .split('-')
        .filter_map(|s| s.parse().ok())
        .collect();
    let tparts: Vec<i32> = time_str
        .trim()
        .split(':')
        .filter_map(|s| s.parse().ok())
        .collect();
    if dparts.len() != 3 || tparts.len() < 2 {
        return Err("Use YYYY-MM-DD and HH:MM (or HH:MM:SS)".into());
    }
    let (yr, mo, day) = (dparts[0], dparts[1], dparts[2]);
    let (hr, min, sec) = (tparts[0], tparts[1], tparts.get(2).copied().unwrap_or(0));
    if !(2000..=2099).contains(&yr)
        || !(1..=12).contains(&mo)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hr)
        || !(0..=59).contains(&min)
        || !(0..=59).contains(&sec)
    {
        return Err("Date/time out of range".into());
    }
    unsafe { tzset() };
    let mut tm = Tm {
        tm_year: yr - 1900,
        tm_mon: mo - 1,
        tm_mday: day,
        tm_hour: hr,
        tm_min: min,
        tm_sec: sec,
        tm_isdst: -1,
        ..Default::default()
    };
    let epoch = unsafe { mktime(&mut tm) };
    if epoch < 0 {
        return Err("Invalid date/time".into());
    }
    apply_system_time(epoch as u64, 0)
}
