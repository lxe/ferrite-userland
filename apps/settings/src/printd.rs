//! Zero-dependency Unix socket JSON RPC client for `ferrite-printd`.

use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct PrinterInfo {
    pub id: String,
    pub display_name: String,
    pub host: String,
    pub make_model: String,
    pub protocol: String,
    pub supports_duplex: bool,
    pub supports_color: bool,
    pub paper: String,
    pub duplex: String,
    pub dpi: u32,
    pub is_default: bool,
    pub online: bool,
    pub printing: bool,
    pub state_message: String,
}

#[derive(Clone, Debug)]
pub struct DiscoveredPrinter {
    pub host: String,
    pub hostname: String,
    pub make_model: String,
    pub supports_pdf: bool,
    pub supports_pcl: bool,
    pub supports_duplex: bool,
    pub online: bool,
}

#[derive(Clone, Debug)]
pub struct PrintJob {
    pub id: u32,
    pub printer_name: String,
    pub title: String,
    pub state: String,
    pub message: String,
    pub copies: u32,
}

#[derive(Clone, Debug, Default)]
pub struct PrintSnapshot {
    pub daemon_online: bool,
    pub printers: Vec<PrinterInfo>,
    pub discovered: Vec<DiscoveredPrinter>,
    pub jobs: Vec<PrintJob>,
    pub error: Option<String>,
}

fn sock_path() -> String {
    if let Ok(rt) = env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return format!("{rt}/ferrite-printd.sock");
        }
    }
    "/tmp/ferrite-printd.sock".into()
}

fn json_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('/') => out.push('/'),
                Some(other) => out.push(other),
                None => break,
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_flat_obj(s: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let b = s.as_bytes();
    let mut i = 0usize;
    let skip_ws = |idx: &mut usize| {
        while *idx < b.len() && b[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
    };
    let read_str = |idx: &mut usize| -> Option<String> {
        if *idx >= b.len() || b[*idx] != b'"' {
            return None;
        }
        *idx += 1;
        let start = *idx;
        while *idx < b.len() {
            if b[*idx] == b'\\' {
                *idx += 2;
                continue;
            }
            if b[*idx] == b'"' {
                let raw = &s[start..*idx];
                *idx += 1;
                return Some(json_unescape(raw));
            }
            *idx += 1;
        }
        None
    };

    skip_ws(&mut i);
    if i < b.len() && b[i] == b'{' {
        i += 1;
    }
    while i < b.len() {
        skip_ws(&mut i);
        if i >= b.len() || b[i] == b'}' {
            break;
        }
        if b[i] == b',' {
            i += 1;
            continue;
        }
        let Some(key) = read_str(&mut i) else { break };
        skip_ws(&mut i);
        if i >= b.len() || b[i] != b':' {
            break;
        }
        i += 1;
        skip_ws(&mut i);
        if i >= b.len() {
            break;
        }
        let val = if b[i] == b'"' {
            read_str(&mut i).unwrap_or_default()
        } else {
            let start = i;
            let mut depth = 0i32;
            let mut in_str = false;
            while i < b.len() {
                let c = b[i];
                if in_str {
                    if c == b'\\' {
                        i += 2;
                        continue;
                    }
                    if c == b'"' {
                        in_str = false;
                    }
                } else {
                    if c == b'"' {
                        in_str = true;
                    } else if c == b'{' || c == b'[' {
                        depth += 1;
                    } else if c == b'}' || c == b']' {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    } else if c == b',' && depth == 0 {
                        break;
                    }
                }
                i += 1;
            }
            s[start..i].trim().to_string()
        };
        map.insert(key, val);
    }
    map
}

fn split_array_objs(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'{' {
            let start = i;
            let mut depth = 0i32;
            let mut in_str = false;
            while i < b.len() {
                let c = b[i];
                if in_str {
                    if c == b'\\' {
                        i += 2;
                        continue;
                    }
                    if c == b'"' {
                        in_str = false;
                    }
                } else {
                    if c == b'"' {
                        in_str = true;
                    } else if c == b'{' {
                        depth += 1;
                    } else if c == b'}' {
                        depth -= 1;
                        if depth == 0 {
                            out.push(s[start..=i].to_string());
                            i += 1;
                            break;
                        }
                    }
                }
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

fn call_rpc(payload: &str, timeout_secs: u64) -> PrintSnapshot {
    let Ok(mut stream) = UnixStream::connect(sock_path()) else {
        return PrintSnapshot {
            daemon_online: false,
            error: Some("ferrite-printd is not running".into()),
            ..Default::default()
        };
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(timeout_secs)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    if stream.write_all(payload.as_bytes()).is_err() || stream.write_all(b"\n").is_err() {
        return PrintSnapshot {
            daemon_online: false,
            error: Some("Failed to send RPC to ferrite-printd".into()),
            ..Default::default()
        };
    }
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return PrintSnapshot {
            daemon_online: false,
            error: Some("No response from ferrite-printd".into()),
            ..Default::default()
        };
    }

    let top = parse_flat_obj(&line);
    let ok = top.get("ok").map(|v| v == "true").unwrap_or(false);
    if !ok {
        return PrintSnapshot {
            daemon_online: true,
            error: top.get("error").cloned().or_else(|| Some("Request failed".into())),
            ..Default::default()
        };
    }

    let mut snap = PrintSnapshot {
        daemon_online: true,
        ..Default::default()
    };

    if let Some(arr) = top.get("printers") {
        for obj in split_array_objs(arr) {
            let m = parse_flat_obj(&obj);
            let Some(id) = m.get("id").cloned().filter(|s| !s.is_empty()) else { continue };
            snap.printers.push(PrinterInfo {
                id,
                display_name: m.get("display_name").cloned().unwrap_or_default(),
                host: m.get("host").cloned().unwrap_or_default(),
                make_model: m.get("make_model").cloned().unwrap_or_default(),
                protocol: m.get("protocol").cloned().unwrap_or_else(|| "pcl".into()),
                supports_duplex: m.get("supports_duplex").map(|v| v == "true").unwrap_or(false),
                supports_color: m.get("supports_color").map(|v| v == "true").unwrap_or(false),
                paper: m.get("paper").cloned().unwrap_or_else(|| "Letter".into()),
                duplex: m.get("duplex").cloned().unwrap_or_else(|| "one-sided".into()),
                dpi: m.get("dpi").and_then(|v| v.parse().ok()).unwrap_or(600),
                is_default: m.get("is_default").map(|v| v == "true").unwrap_or(false),
                online: m.get("online").map(|v| v == "true").unwrap_or(false),
                printing: m.get("printing").map(|v| v == "true").unwrap_or(false),
                state_message: m.get("state_message").cloned().unwrap_or_else(|| "Online".into()),
            });
        }
    }

    if let Some(arr) = top.get("discovered") {
        for obj in split_array_objs(arr) {
            let m = parse_flat_obj(&obj);
            let Some(host) = m.get("host").cloned().filter(|s| !s.is_empty()) else { continue };
            snap.discovered.push(DiscoveredPrinter {
                host,
                hostname: m.get("hostname").cloned().unwrap_or_default(),
                make_model: m.get("make_model").cloned().unwrap_or_else(|| "Network Printer".into()),
                supports_pdf: m.get("supports_pdf").map(|v| v == "true").unwrap_or(false),
                supports_pcl: m.get("supports_pcl").map(|v| v == "true").unwrap_or(false),
                supports_duplex: m.get("supports_duplex").map(|v| v == "true").unwrap_or(false),
                online: m.get("online").map(|v| v == "true").unwrap_or(true),
            });
        }
    }

    if let Some(arr) = top.get("jobs") {
        for obj in split_array_objs(arr) {
            let m = parse_flat_obj(&obj);
            let Some(id) = m.get("id").and_then(|v| v.parse::<u32>().ok()) else { continue };
            snap.jobs.push(PrintJob {
                id,
                printer_name: m.get("printer_name").cloned().unwrap_or_default(),
                title: m.get("title").cloned().unwrap_or_else(|| "Untitled".into()),
                state: m.get("state").cloned().unwrap_or_default(),
                message: m.get("message").cloned().unwrap_or_default(),
                copies: m.get("copies").and_then(|v| v.parse().ok()).unwrap_or(1),
            });
        }
    }

    snap
}

pub fn fetch_status() -> PrintSnapshot {
    call_rpc("{\"op\":\"Status\"}", 4)
}

pub fn discover() -> PrintSnapshot {
    call_rpc("{\"op\":\"Discover\"}", 10)
}

pub fn add_printer(host: &str, name: &str) -> PrintSnapshot {
    let req = format!(
        "{{\"op\":\"AddPrinter\",\"host\":{},\"name\":{}}}",
        json_esc(host),
        json_esc(name)
    );
    call_rpc(&req, 8)
}

pub fn remove_printer(id: &str) -> PrintSnapshot {
    let req = format!("{{\"op\":\"RemovePrinter\",\"id\":{}}}", json_esc(id));
    call_rpc(&req, 4)
}

pub fn set_default(id: &str) -> PrintSnapshot {
    let req = format!("{{\"op\":\"SetDefault\",\"id\":{}}}", json_esc(id));
    call_rpc(&req, 4)
}

pub fn update_printer(id: &str, paper: Option<&str>, duplex: Option<&str>, dpi: Option<u32>) -> PrintSnapshot {
    let mut parts = vec![
        "\"op\":\"UpdatePrinter\"".to_string(),
        format!("\"id\":{}", json_esc(id)),
    ];
    if let Some(p) = paper {
        parts.push(format!("\"paper\":{}", json_esc(p)));
    }
    if let Some(d) = duplex {
        parts.push(format!("\"duplex\":{}", json_esc(d)));
    }
    if let Some(r) = dpi {
        parts.push(format!("\"dpi\":{r}"));
    }
    call_rpc(&format!("{{{}}}", parts.join(",")), 4)
}

pub fn print_test_page(id: &str) -> PrintSnapshot {
    let req = format!("{{\"op\":\"PrintTestPage\",\"id\":{}}}", json_esc(id));
    call_rpc(&req, 6)
}

pub fn cancel_job(id: u32) -> PrintSnapshot {
    let req = format!("{{\"op\":\"CancelJob\",\"id\":{id}}}");
    call_rpc(&req, 4)
}
