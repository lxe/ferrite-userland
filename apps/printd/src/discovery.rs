//! Zero-dependency LAN printer discovery (mDNS `_ipp._tcp` / `_pdl-datastream._tcp`
//! + local ARP neighbor port 631/9100 probe) and IPP 2.0 / 1.1 capability probing.

use crate::ipp::{
    http_ipp_post, IppWriter, OP_GET_PRINTER_ATTRIBUTES, STATUS_OK, TAG_CHARSET, TAG_LANGUAGE,
    TAG_OPERATION, TAG_URI,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct DiscoveredPrinter {
    pub host: String,
    pub hostname: String,
    pub make_model: String,
    pub ipp_path: String,
    pub ipp_port: u16,
    pub jetdirect_port: u16,
    pub supports_pdf: bool,
    pub supports_pcl: bool,
    pub supports_duplex: bool,
    pub supports_color: bool,
    pub online: bool,
    pub state_message: String,
}

fn tcp_open(host: &str, port: u16, timeout: Duration) -> bool {
    let Ok(addr) = format!("{host}:{port}").parse::<SocketAddr>() else {
        use std::net::ToSocketAddrs;
        let Ok(mut it) = (host, port).to_socket_addrs() else {
            return false;
        };
        let Some(a) = it.next() else { return false };
        return TcpStream::connect_timeout(&a, timeout).is_ok();
    };
    TcpStream::connect_timeout(&addr, timeout).is_ok()
}

fn build_ipp_probe(major: u8, minor: u8, host: &str, port: u16, path: &str) -> Vec<u8> {
    let mut w = IppWriter::new(major, minor, OP_GET_PRINTER_ATTRIBUTES, 1);
    w.group(TAG_OPERATION);
    w.str_attr(TAG_CHARSET, "attributes-charset", "utf-8");
    w.str_attr(TAG_LANGUAGE, "attributes-natural-language", "en");
    w.str_attr(TAG_URI, "printer-uri", &format!("ipp://{host}:{port}{path}"));
    w.finish()
}

/// Probe a specific IP/hostname on IPP (port 631) and JetDirect (port 9100).
pub fn probe_host(host: &str) -> Option<DiscoveredPrinter> {
    let timeout = Duration::from_millis(900);
    let ipp_open = tcp_open(host, 631, timeout);
    let jd_open = tcp_open(host, 9100, timeout);
    if !ipp_open && !jd_open {
        return None;
    }

    let mut dp = DiscoveredPrinter {
        host: host.to_string(),
        hostname: host.to_string(),
        make_model: String::new(),
        ipp_path: "/ipp/print".to_string(),
        ipp_port: if ipp_open { 631 } else { 0 },
        jetdirect_port: if jd_open { 9100 } else { 0 },
        supports_pdf: false,
        supports_pcl: jd_open,
        supports_duplex: false,
        supports_color: false,
        online: true,
        state_message: "Online".to_string(),
    };

    if ipp_open {
        let paths = ["/ipp/print", "/ipp/port1", "/ipp"];
        let versions = [(2u8, 0u8), (1u8, 1u8)];
        'outer: for &path in &paths {
            for &(maj, min) in &versions {
                let req = build_ipp_probe(maj, min, host, 631, path);
                if let Ok(resp) = http_ipp_post(host, 631, path, &req, Duration::from_millis(1600)) {
                    if resp.code == STATUS_OK || resp.code <= 0x00ff {
                        dp.ipp_path = path.to_string();
                        if let Some(mm) = resp.get_str("printer-make-and-model") {
                            let t = mm.trim();
                            if !t.is_empty() {
                                dp.make_model = t.to_string();
                            }
                        }
                        if let Some(pn) = resp.get_str("printer-name") {
                            let clean = pn
                                .trim()
                                .split('.')
                                .next()
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if !clean.is_empty() {
                                dp.hostname = clean;
                            }
                        }
                        if let Some(st) = resp.get_i32("printer-state") {
                            dp.online = st != 5; // 3=idle, 4=processing, 5=stopped
                            dp.state_message = match st {
                                3 => "Online".into(),
                                4 => "Printing".into(),
                                5 => "Stopped".into(),
                                _ => "Online".into(),
                            };
                        }
                        if let Some(msg) = resp.get_str("printer-state-message") {
                            let t = msg.trim();
                            if !t.is_empty() && t.len() < 48 {
                                dp.state_message = t.to_string();
                            }
                        }

                        let fmts = resp.get_all_str("document-format-supported");
                        for f in &fmts {
                            let fl = f.to_ascii_lowercase();
                            if fl.contains("application/pdf") {
                                dp.supports_pdf = true;
                            }
                            if fl.contains("pcl") {
                                dp.supports_pcl = true;
                            }
                        }

                        if let Some(c) = resp.get_bool("color-supported") {
                            dp.supports_color = c;
                        }

                        let sides = resp.get_all_str("sides-supported");
                        if sides.iter().any(|s| s.contains("two-sided")) {
                            dp.supports_duplex = true;
                        }

                        // Detect duplex from model name for IPP 1.1 printers (e.g. Brother HL-2270DW, *D/*DN/*DW)
                        let info = resp.get_str("printer-info").unwrap_or_default();
                        if dp.make_model.is_empty() {
                            for part in info.split(';') {
                                if let Some(mdl) = part.strip_prefix("MDL:") {
                                    dp.make_model = mdl.trim().to_string();
                                }
                            }
                        }
                        if !dp.supports_duplex && infer_duplex_from_model(&dp.make_model) {
                            dp.supports_duplex = true;
                        }
                        if !dp.supports_pcl && info.to_ascii_uppercase().contains("PCL") {
                            dp.supports_pcl = true;
                        }
                        break 'outer;
                    }
                }
            }
        }
    }

    if dp.make_model.is_empty() {
        dp.make_model = if dp.hostname != dp.host {
            format!("Network Printer ({})", dp.hostname)
        } else {
            format!("Network Printer ({})", dp.host)
        };
    }

    Some(dp)
}

fn infer_duplex_from_model(model: &str) -> bool {
    for tok in model.split(|c: char| !c.is_ascii_alphanumeric()) {
        let u = tok.to_ascii_uppercase();
        if u.len() >= 4
            && u.chars().any(|c| c.is_ascii_digit())
            && (u.ends_with("DW") || u.ends_with("DN") || u.ends_with("DNW") || u.ends_with("CDW") || u.ends_with("CDN"))
        {
            return true;
        }
    }
    false
}

/// Quick online/offline check for an already configured printer.
pub fn probe_online_status(host: &str, ipp_port: u16, ipp_path: &str, jd_port: u16) -> (bool, String) {
    let timeout = Duration::from_millis(650);
    if ipp_port > 0 {
        for &(maj, min) in &[(2u8, 0u8), (1u8, 1u8)] {
            let req = build_ipp_probe(maj, min, host, ipp_port, ipp_path);
            if let Ok(resp) = http_ipp_post(host, ipp_port, ipp_path, &req, timeout) {
                if resp.code == STATUS_OK || resp.code <= 0x00ff {
                    let st = resp.get_i32("printer-state").unwrap_or(3);
                    let online = st != 5;
                    let msg = resp
                        .get_str("printer-state-message")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty() && s.len() < 48)
                        .unwrap_or_else(|| match st {
                            3 => "Online".into(),
                            4 => "Printing".into(),
                            5 => "Stopped".into(),
                            _ => "Online".into(),
                        });
                    return (online, msg);
                }
            }
        }
    }
    let port = if jd_port > 0 { jd_port } else if ipp_port > 0 { ipp_port } else { 9100 };
    if tcp_open(host, port, timeout) {
        (true, "Online".into())
    } else {
        (false, "Offline".into())
    }
}

fn encode_dns_name(name: &str, out: &mut Vec<u8>) {
    for lbl in name.split('.') {
        if lbl.is_empty() {
            continue;
        }
        let b = lbl.as_bytes();
        out.push(b.len().min(63) as u8);
        out.extend_from_slice(&b[..b.len().min(63)]);
    }
    out.push(0);
}

fn build_mdns_ptr_query(service: &str) -> Vec<u8> {
    let mut pkt = vec![
        0x00, 0x00, // ID
        0x00, 0x00, // Flags (standard query)
        0x00, 0x01, // QDCOUNT = 1
        0x00, 0x00, // ANCOUNT
        0x00, 0x00, // NSCOUNT
        0x00, 0x00, // ARCOUNT
    ];
    encode_dns_name(service, &mut pkt);
    pkt.extend_from_slice(&12u16.to_be_bytes()); // TYPE PTR
    pkt.extend_from_slice(&0x8001u16.to_be_bytes()); // CLASS IN + unicast-response bit
    pkt
}

fn skip_dns_name(pkt: &[u8], mut i: usize) -> Option<usize> {
    let mut hops = 0;
    while i < pkt.len() && hops < 64 {
        let len = pkt[i];
        if len == 0 {
            return Some(i + 1);
        }
        if (len & 0xc0) == 0xc0 {
            return Some(i + 2);
        }
        i += 1 + (len as usize);
        hops += 1;
    }
    None
}

fn extract_ipv4s_from_mdns(pkt: &[u8], out: &mut BTreeSet<String>) {
    if pkt.len() < 12 {
        return;
    }
    let qd = u16::from_be_bytes([pkt[4], pkt[5]]) as usize;
    let an = u16::from_be_bytes([pkt[6], pkt[7]]) as usize;
    let ns = u16::from_be_bytes([pkt[8], pkt[9]]) as usize;
    let ar = u16::from_be_bytes([pkt[10], pkt[11]]) as usize;
    let mut i = 12usize;
    for _ in 0..qd {
        let Some(next) = skip_dns_name(pkt, i) else { return };
        i = next + 4;
        if i > pkt.len() {
            return;
        }
    }
    for _ in 0..(an + ns + ar) {
        let Some(next) = skip_dns_name(pkt, i) else { return };
        i = next;
        if i + 10 > pkt.len() {
            return;
        }
        let rtype = u16::from_be_bytes([pkt[i], pkt[i + 1]]);
        let rdlen = u16::from_be_bytes([pkt[i + 8], pkt[i + 9]]) as usize;
        i += 10;
        if i + rdlen > pkt.len() {
            return;
        }
        if rtype == 1 && rdlen == 4 {
            let ip = Ipv4Addr::new(pkt[i], pkt[i + 1], pkt[i + 2], pkt[i + 3]);
            if !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() {
                out.insert(ip.to_string());
            }
        }
        i += rdlen;
    }
}

fn collect_mdns_candidates(timeout: Duration) -> BTreeSet<String> {
    let mut ips = BTreeSet::new();
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return ips;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(120)));
    let target = SocketAddr::from((Ipv4Addr::new(224, 0, 0, 251), 5353));
    for svc in ["_ipp._tcp.local", "_ipps._tcp.local", "_pdl-datastream._tcp.local", "_printer._tcp.local"] {
        let q = build_mdns_ptr_query(svc);
        let _ = sock.send_to(&q, target);
    }
    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((n, src)) => {
                if let SocketAddr::V4(v4) = src {
                    let ip = *v4.ip();
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        ips.insert(ip.to_string());
                    }
                }
                extract_ipv4s_from_mdns(&buf[..n], &mut ips);
            }
            Err(_) => {}
        }
    }
    ips
}

fn collect_arp_candidates() -> BTreeSet<String> {
    let mut ips = BTreeSet::new();
    let Ok(txt) = fs::read_to_string("/proc/net/arp") else {
        return ips;
    };
    for line in txt.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let Some(ip) = cols.next() else { continue };
        let _hw = cols.next();
        let flags = cols.next().unwrap_or("");
        if flags == "0x0" {
            continue;
        }
        if let Ok(v4) = ip.parse::<Ipv4Addr>() {
            if !v4.is_loopback() && !v4.is_unspecified() && !v4.is_multicast() {
                ips.insert(ip.to_string());
            }
        }
    }
    ips
}

/// Discover printers on the local network via mDNS + ARP neighbor scan + IPP probing.
pub fn discover_lan_printers(extra_hosts: &[String]) -> Vec<DiscoveredPrinter> {
    let mut candidates = collect_mdns_candidates(Duration::from_millis(850));
    candidates.extend(collect_arp_candidates());
    for h in extra_hosts {
        if !h.is_empty() {
            candidates.insert(h.clone());
        }
    }

    let handles: Vec<_> = candidates
        .into_iter()
        .map(|host| thread::spawn(move || probe_host(&host)))
        .collect();

    let mut found: BTreeMap<String, DiscoveredPrinter> = BTreeMap::new();
    for h in handles {
        if let Ok(Some(dp)) = h.join() {
            found.insert(dp.host.clone(), dp);
        }
    }
    found.into_values().collect()
}
