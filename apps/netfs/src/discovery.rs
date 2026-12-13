use crate::protocol::DiscoveredHost;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MDNS_SMB_SERVICE: &str = "_smb._tcp.local.";
const MDNS_WORKSTATION_SERVICE: &str = "_workstation._tcp.local.";
const WSD_MULTICAST_V4: &str = "239.255.255.250:3702";

pub struct DiscoveryEngine {
    hosts: Arc<RwLock<HashMap<String, DiscoveredHost>>>,
    mdns: Option<ServiceDaemon>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .or_else(|_| std::fs::read_to_string("/proc/sys/kernel/hostname"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ferrite".into())
}

fn looks_like_ip(s: &str) -> bool {
    s.parse::<IpAddr>().is_ok()
}

fn upsert_host(
    map: &Arc<RwLock<HashMap<String, DiscoveredHost>>>,
    key: String,
    name: String,
    hostname: String,
    addrs: Vec<String>,
    port: u16,
    protocol: &str,
    source: &str,
) {
    let mut guard = match map.write() {
        Ok(g) => g,
        Err(_) => return,
    };
    let ts = now_secs();
    // Merge by matching IP if an existing entry already represents this host
    let target_key = if guard.contains_key(&key) {
        key.clone()
    } else if let Some(existing_key) = guard
        .iter()
        .find(|(_, v)| addrs.iter().any(|a| !a.is_empty() && v.addresses.contains(a)))
        .map(|(k, _)| k.clone())
    {
        existing_key
    } else {
        key.clone()
    };

    let entry = guard.entry(target_key.clone()).or_insert_with(|| DiscoveredHost {
        id: target_key,
        name: name.clone(),
        hostname: hostname.clone(),
        addresses: Vec::new(),
        port,
        protocols: Vec::new(),
        source: source.to_string(),
        last_seen: ts,
    });
    if !name.is_empty() && (entry.name.is_empty() || looks_like_ip(&entry.name) || !looks_like_ip(&name)) {
        // Keep a nicer mixed-case mDNS name if we already have one and the new one is all-caps NBSTAT
        let keep_existing = !entry.name.is_empty()
            && !looks_like_ip(&entry.name)
            && entry.name.eq_ignore_ascii_case(&name)
            && entry.name.chars().any(|c| c.is_ascii_lowercase())
            && !name.chars().any(|c| c.is_ascii_lowercase());
        if !keep_existing {
            entry.name = name;
        }
    }
    if !hostname.is_empty() && (entry.hostname.is_empty() || looks_like_ip(&entry.hostname) || !looks_like_ip(&hostname)) {
        entry.hostname = hostname;
    }
    if port != 0 {
        entry.port = port;
    }
    for a in addrs {
        if !a.is_empty() && !entry.addresses.contains(&a) {
            entry.addresses.push(a);
        }
    }
    // Prefer IPv4 addresses first so SMB connects cleanly on IPv4 LANs
    entry.addresses.sort_by_key(|ip| {
        if ip.contains(':') {
            1u8
        } else {
            0u8
        }
    });
    if !entry.protocols.iter().any(|p| p == protocol) {
        entry.protocols.push(protocol.to_string());
    }
    if !entry.source.contains(source) {
        if entry.source.is_empty() {
            entry.source = source.to_string();
        } else {
            entry.source = format!("{},{}", entry.source, source);
        }
    }
    entry.last_seen = ts;
}

impl DiscoveryEngine {
    pub fn start() -> Arc<Self> {
        let hosts: Arc<RwLock<HashMap<String, DiscoveredHost>>> =
            Arc::new(RwLock::new(HashMap::new()));

        let mdns = match ServiceDaemon::new() {
            Ok(daemon) => {
                // Advertise Ferrite OS workstation presence over Bonjour/mDNS
                let host = read_hostname();
                let host_local = format!("{}.local.", host.trim_end_matches('.'));
                if let Ok(info) = ServiceInfo::new(
                    MDNS_WORKSTATION_SERVICE,
                    &host,
                    &host_local,
                    "",
                    9,
                    None::<HashMap<String, String>>,
                ) {
                    let info = info.enable_addr_auto();
                    let _ = daemon.register(info);
                }

                // Browse SMB shares (_smb._tcp.local.)
                spawn_mdns_browser(&daemon, MDNS_SMB_SERVICE, "smb", Arc::clone(&hosts));
                // Browse workstations (_workstation._tcp.local.) for LAN presence
                spawn_mdns_browser(
                    &daemon,
                    MDNS_WORKSTATION_SERVICE,
                    "workstation",
                    Arc::clone(&hosts),
                );
                Some(daemon)
            }
            Err(e) => {
                eprintln!("ferrite-netfs: mDNS daemon unavailable ({e}); continuing with WS-Discovery");
                None
            }
        };

        let engine = Arc::new(Self { hosts, mdns });

        // Kick off initial WS-Discovery probe in background
        let eng_clone = Arc::clone(&engine);
        std::thread::spawn(move || {
            eng_clone.probe_ws_discovery();
        });

        engine
    }

    pub fn trigger_refresh(&self) {
        if let Some(ref daemon) = self.mdns {
            let _ = daemon.stop_browse(MDNS_SMB_SERVICE);
            spawn_mdns_browser(daemon, MDNS_SMB_SERVICE, "smb", Arc::clone(&self.hosts));
        }
        let hosts = Arc::clone(&self.hosts);
        std::thread::spawn(move || {
            run_ws_discovery_probe(&hosts);
        });
    }

    pub fn probe_ws_discovery(&self) {
        run_ws_discovery_probe(&self.hosts);
    }

    pub fn snapshot(&self) -> Vec<DiscoveredHost> {
        let mut list: Vec<DiscoveredHost> = self
            .hosts
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        // Put SMB-advertising hosts first, then alphabetically by name
        list.sort_by(|a, b| {
            let a_smb = a.protocols.iter().any(|p| p == "smb");
            let b_smb = b.protocols.iter().any(|p| p == "smb");
            b_smb
                .cmp(&a_smb)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        list
    }
}

fn spawn_mdns_browser(
    daemon: &ServiceDaemon,
    service_type: &'static str,
    proto_label: &'static str,
    hosts: Arc<RwLock<HashMap<String, DiscoveredHost>>>,
) {
    let Ok(rx) = daemon.browse(service_type) else {
        return;
    };
    let self_host = read_hostname().to_ascii_lowercase();
    std::thread::spawn(move || {
        while let Ok(event) = rx.recv() {
            match event {
                ServiceEvent::ServiceResolved(info) => {
                    let raw_host = info.get_hostname().trim_end_matches('.').to_string();
                    let short_host = raw_host
                        .strip_suffix(".local")
                        .unwrap_or(&raw_host)
                        .to_string();
                    if short_host.eq_ignore_ascii_case(&self_host) && proto_label == "workstation" {
                        continue;
                    }
                    let instance_name = info
                        .get_fullname()
                        .split('.')
                        .next()
                        .unwrap_or(&short_host)
                        .to_string();
                    // Strip trailing " [mac]" that Avahi adds to _workstation._tcp names
                    let display_name = instance_name
                        .split(" [")
                        .next()
                        .unwrap_or(&instance_name)
                        .trim()
                        .to_string();

                    let addrs: Vec<String> = info
                        .get_addresses()
                        .iter()
                        .filter_map(|scoped| {
                            let ip: IpAddr = scoped.to_ip_addr();
                            if ip.is_loopback() {
                                None
                            } else {
                                Some(ip.to_string())
                            }
                        })
                        .collect();
                    if addrs.is_empty() {
                        continue;
                    }
                    let port = if proto_label == "smb" && info.get_port() != 0 {
                        info.get_port()
                    } else {
                        445
                    };
                    let key = short_host.to_ascii_lowercase();
                    upsert_host(
                        &hosts,
                        key,
                        if display_name.is_empty() {
                            short_host.clone()
                        } else {
                            display_name
                        },
                        raw_host,
                        addrs,
                        port,
                        proto_label,
                        "mdns",
                    );
                }
                ServiceEvent::ServiceRemoved(_ty, _fullname) => {}
                _ => {}
            }
        }
    });
}

/// Lightweight WS-Discovery (WSD) multicast probe on 239.255.255.250:3702 so
/// Windows 10/11 PCs and NAS devices speaking WS-Discovery appear automatically.
fn run_ws_discovery_probe(hosts: &Arc<RwLock<HashMap<String, DiscoveredHost>>>) {
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else {
        return;
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(600)));
    let _ = sock.set_multicast_ttl_v4(4);

    let msg_id = format!(
        "urn:uuid:ferrite-{:016x}-{:08x}",
        now_secs(),
        std::process::id()
    );
    let probe = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<soap:Envelope xmlns:soap=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" \
xmlns:wsd=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\" \
xmlns:wsdp=\"http://schemas.xmlsoap.org/ws/2006/02/devprof\">\
<soap:Header>\
<wsa:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</wsa:To>\
<wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</wsa:Action>\
<wsa:MessageID>{msg_id}</wsa:MessageID>\
</soap:Header>\
<soap:Body>\
<wsd:Probe><wsd:Types>wsdp:Device</wsd:Types></wsd:Probe>\
</soap:Body></soap:Envelope>"
    );

    if sock.send_to(probe.as_bytes(), WSD_MULTICAST_V4).is_err() {
        return;
    }

    let deadline = std::time::Instant::now() + Duration::from_millis(1400);
    let mut buf = [0u8; 8192];
    while std::time::Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((n, SocketAddr::V4(peer))) => {
                let ip = peer.ip().to_string();
                let xml = String::from_utf8_lossy(&buf[..n]);
                if !xml.contains("ProbeMatch") {
                    continue;
                }
                let xml_name = extract_xml_tag(&xml, "Computer")
                    .or_else(|| extract_xml_tag(&xml, "FriendlyName"))
                    .map(|s| s.split('/').next().unwrap_or(&s).trim().to_string())
                    .filter(|s| !s.is_empty());
                let name = xml_name
                    .or_else(|| nbstat_lookup(*peer.ip()))
                    .unwrap_or_else(|| ip.clone());
                let key = name.to_ascii_lowercase();
                upsert_host(
                    hosts,
                    key,
                    name.clone(),
                    name,
                    vec![ip],
                    445,
                    "smb",
                    "ws-discovery",
                );
            }
            Ok((n, SocketAddr::V6(peer))) => {
                let ip = peer.ip().to_string();
                let xml = String::from_utf8_lossy(&buf[..n]);
                if !xml.contains("ProbeMatch") {
                    continue;
                }
                let name = extract_xml_tag(&xml, "Computer")
                    .or_else(|| extract_xml_tag(&xml, "FriendlyName"))
                    .unwrap_or_else(|| ip.clone());
                upsert_host(
                    hosts,
                    name.to_ascii_lowercase(),
                    name.clone(),
                    name,
                    vec![ip],
                    445,
                    "smb",
                    "ws-discovery",
                );
            }
            Err(_) => break,
        }
    }
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    // Matches `<tag>val</tag>` or `<ns:tag>val</ns:tag>`
    let close_pat = format!("{tag}>");
    for (idx, _) in xml.match_indices(&close_pat) {
        if idx == 0 {
            continue;
        }
        let prev = xml.as_bytes()[idx - 1];
        if prev != b'<' && prev != b':' {
            continue;
        }
        let start = idx + close_pat.len();
        if let Some(end_rel) = xml[start..].find("</") {
            let val = xml[start..start + end_rel].trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// Query NetBIOS Node Status (NBSTAT, UDP port 137) for the server's SMB/Workstation name.
fn nbstat_lookup(ip: std::net::Ipv4Addr) -> Option<String> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    let _ = sock.set_read_timeout(Some(Duration::from_millis(350)));
    // Standard NBSTAT wildcard query ("*" encoded as CKAA..AA)
    const QUERY: &[u8] = b"\xab\xcd\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\
        \x20CKAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\x00\x00\x21\x00\x01";
    sock.send_to(QUERY, (ip, 137)).ok()?;
    let mut buf = [0u8; 1024];
    let (n, _) = sock.recv_from(&mut buf).ok()?;
    if n < 57 {
        return None;
    }
    // Skip 12-byte header + answer name
    let mut idx = 12usize;
    while idx < n && buf[idx] != 0 {
        if (buf[idx] & 0xC0) == 0xC0 {
            idx += 2;
            break;
        }
        idx += 1 + buf[idx] as usize;
    }
    if idx < n && buf[idx] == 0 {
        idx += 1;
    }
    // Skip TYPE(2) + CLASS(2) + TTL(4) + RDLENGTH(2)
    idx += 10;
    if idx >= n {
        return None;
    }
    let count = buf[idx] as usize;
    idx += 1;
    let mut file_srv: Option<String> = None;
    let mut workstation: Option<String> = None;
    for _ in 0..count {
        if idx + 18 > n {
            break;
        }
        let raw = &buf[idx..idx + 15];
        let suffix = buf[idx + 15];
        let flags = u16::from_be_bytes([buf[idx + 16], buf[idx + 17]]);
        idx += 18;
        let is_group = (flags & 0x8000) != 0;
        if is_group {
            continue;
        }
        let name: String = raw
            .iter()
            .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { ' ' })
            .collect::<String>()
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        if suffix == 0x20 && file_srv.is_none() {
            file_srv = Some(name);
        } else if suffix == 0x00 && workstation.is_none() {
            workstation = Some(name);
        }
    }
    file_srv.or(workstation)
}
