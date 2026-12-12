//! Native Linux network interface telemetry for Ferrite OS tray popover.
//!
//! Reads `/sys/class/net/*`, `/proc/net/route`, `/proc/net/dev`, `/etc/resolv.conf`,
//! and `getifaddrs(3)` directly — zero NetworkManager or external CLI dependencies.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::fs;
use std::net::Ipv4Addr;
use std::ptr;

const AF_INET: u16 = 2;

#[repr(C)]
struct SockAddr {
    sa_family: u16,
    sa_data: [u8; 14],
}

#[repr(C)]
struct SockAddrIn {
    sin_family: u16,
    sin_port: u16,
    sin_addr: u32,
    sin_zero: [u8; 8],
}

#[repr(C)]
struct IfAddrs {
    ifa_next: *mut IfAddrs,
    ifa_name: *const c_char,
    ifa_flags: c_uint,
    ifa_addr: *mut SockAddr,
    ifa_netmask: *mut SockAddr,
    ifa_ifu: *mut c_void,
    ifa_data: *mut c_void,
}

unsafe extern "C" {
    fn getifaddrs(ifap: *mut *mut IfAddrs) -> c_int;
    fn freeifaddrs(ifa: *mut IfAddrs);
}

#[derive(Clone, Debug, Default)]
pub struct NetworkInfo {
    pub iface: String,
    pub connected: bool,
    pub operstate: String,
    pub speed_mbps: Option<i32>,
    pub ipv4: String,
    #[allow(dead_code)]
    pub gateway: String,
    pub dns: Vec<String>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

fn ipv4_for_iface(target: &str) -> Option<String> {
    let mut head: *mut IfAddrs = ptr::null_mut();
    if unsafe { getifaddrs(&mut head) } != 0 || head.is_null() {
        return None;
    }
    let mut found = None;
    let mut cur = head;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
                if let Ok(name) = CStr::from_ptr(ifa.ifa_name).to_str() {
                    if name == target && (*ifa.ifa_addr).sa_family == AF_INET {
                        let sin = &*(ifa.ifa_addr as *const SockAddrIn);
                        let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr));
                        found = Some(ip.to_string());
                        break;
                    }
                }
            }
            cur = ifa.ifa_next;
        }
    }
    unsafe { freeifaddrs(head) };
    found
}

fn default_gateway_for_iface(target: &str) -> Option<String> {
    let text = fs::read_to_string("/proc/net/route").ok()?;
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 3 && cols[0] == target && cols[1] == "00000000" {
            if let Ok(gw) = u32::from_str_radix(cols[2], 16) {
                let b = gw.to_ne_bytes();
                return Some(Ipv4Addr::new(b[0], b[1], b[2], b[3]).to_string());
            }
        }
    }
    None
}

fn read_dns_servers() -> Vec<String> {
    let mut out = Vec::new();
    for path in ["/etc/resolv.conf", "/proc/net/pnp"] {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        for line in text.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("nameserver") {
                let ip = rest.trim();
                if !ip.is_empty() && !out.iter().any(|x| x == ip) {
                    out.push(ip.to_string());
                }
            }
        }
    }
    out
}

fn list_ipv4_ifaces() -> Vec<String> {
    let mut out = Vec::new();
    let mut head: *mut IfAddrs = ptr::null_mut();
    if unsafe { getifaddrs(&mut head) } != 0 || head.is_null() {
        return out;
    }
    let mut cur = head;
    while !cur.is_null() {
        unsafe {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() {
                if let Ok(name) = CStr::from_ptr(ifa.ifa_name).to_str() {
                    if name != "lo" && !out.iter().any(|x| x == name) {
                        out.push(name.to_string());
                    }
                }
            }
            cur = ifa.ifa_next;
        }
    }
    unsafe { freeifaddrs(head) };
    out
}

fn read_dev_counters(target: &str) -> (u64, u64) {
    let Ok(text) = fs::read_to_string("/proc/net/dev") else {
        return (0, 0);
    };
    for line in text.lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else { continue };
        if name.trim() == target {
            let cols: Vec<&str> = rest.split_whitespace().collect();
            if cols.len() >= 9 {
                let rx = cols[0].parse::<u64>().unwrap_or(0);
                let tx = cols[8].parse::<u64>().unwrap_or(0);
                return (rx, tx);
            }
        }
    }
    (0, 0)
}

pub fn read_primary_network() -> NetworkInfo {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(rd) = fs::read_dir("/sys/class/net") {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name == "lo" || name.starts_with("docker") || name.starts_with("veth")
                || name.starts_with("br-") || name.starts_with("virbr")
            {
                continue;
            }
            candidates.push(name);
        }
    }
    for name in list_ipv4_ifaces() {
        if !candidates.iter().any(|c| c == &name)
            && !name.starts_with("docker")
            && !name.starts_with("veth")
            && !name.starts_with("br-")
            && !name.starts_with("virbr")
        {
            candidates.push(name);
        }
    }
    if let Ok(text) = fs::read_to_string("/proc/net/dev") {
        for line in text.lines().skip(2) {
            if let Some((raw, _)) = line.split_once(':') {
                let name = raw.trim().to_string();
                if !name.is_empty() && name != "lo" && !candidates.iter().any(|c| c == &name) {
                    candidates.push(name);
                }
            }
        }
    }
    candidates.sort();

    // Prefer an interface that has carrier/UP + an IPv4 address
    let mut best: Option<(i32, NetworkInfo)> = None;
    let dns = read_dns_servers();

    for iface in candidates {
        let base = format!("/sys/class/net/{iface}");
        let operstate = fs::read_to_string(format!("{base}/operstate"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let carrier = fs::read_to_string(format!("{base}/carrier"))
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .unwrap_or(0);
        let speed_mbps = fs::read_to_string(format!("{base}/speed"))
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
            .filter(|&v| v > 0);
        let ipv4 = ipv4_for_iface(&iface).unwrap_or_default();
        let gateway = default_gateway_for_iface(&iface).unwrap_or_default();
        let (rx_bytes, tx_bytes) = read_dev_counters(&iface);

        let connected = operstate == "up" || carrier == 1 || (!ipv4.is_empty() && operstate != "down");
        let display_state = if !operstate.is_empty() {
            operstate
        } else if connected {
            "up".into()
        } else {
            "down".into()
        };
        let mut score = 0;
        if connected { score += 10; }
        if !ipv4.is_empty() { score += 20; }
        if !gateway.is_empty() { score += 10; }
        if speed_mbps.is_some() { score += 2; }

        let info = NetworkInfo {
            iface,
            connected,
            operstate: display_state,
            speed_mbps,
            ipv4,
            gateway,
            dns: dns.clone(),
            rx_bytes,
            tx_bytes,
        };
        if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
            best = Some((score, info));
        }
    }

    best.map(|(_, i)| i).unwrap_or_else(|| NetworkInfo {
        iface: "No interface".into(),
        connected: false,
        operstate: "down".into(),
        dns,
        ..Default::default()
    })
}

pub fn format_rate(bytes_per_sec: f64) -> String {
    if bytes_per_sec < 1024.0 {
        format!("{:.0} B/s", bytes_per_sec.max(0.0))
    } else if bytes_per_sec < 1024.0 * 1024.0 {
        format!("{:.1} KB/s", bytes_per_sec / 1024.0)
    } else if bytes_per_sec < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} MB/s", bytes_per_sec / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB/s", bytes_per_sec / (1024.0 * 1024.0 * 1024.0))
    }
}
