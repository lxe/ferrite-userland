//! `ferrite-printd` — Ferrite OS native zero-bloat CUPS-compatible print daemon.
//!
//! - Speaks CUPS IPP on `/run/cups/cups.sock` and `$XDG_RUNTIME_DIR/ferrite-cups.sock`
//!   (and writes `~/.cups/client.conf`) so Chromium/Helium (`Ctrl+P`), GTK3, and Qt6
//!   discover and print directly without `cupsd`, `cups-filters`, or `ghostscript`.
//! - Rasterizes PDF via `pdftoppm` and encodes PJL + PCL5e TIFF PackBits (with duplex,
//!   copies, Letter/A4/Legal, 300/600 DPI) for PCL laser printers like Brother HL-2270DW,
//!   and streams raw PDF over IPP for IPP Everywhere / AirPrint printers.
//! - Exposes a clean line-delimited JSON Unix socket RPC (`$XDG_RUNTIME_DIR/ferrite-printd.sock`)
//!   for Settings -> Printers and CLI helpers.

mod cups_server;
mod discovery;
mod ipp;
mod pcl;

use discovery::DiscoveredPrinter;
use ipp::{
    http_ipp_post, IppWriter, OP_PRINT_JOB, STATUS_OK, TAG_CHARSET, TAG_LANGUAGE, TAG_MIME,
    TAG_NAME, TAG_OPERATION, TAG_URI,
};
use pcl::{DuplexMode, PaperSize, PclOptions};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct PrinterConfig {
    pub id: String,
    pub display_name: String,
    pub host: String,
    pub make_model: String,
    pub ipp_path: String,
    pub ipp_port: u16,
    pub jetdirect_port: u16,
    pub protocol: String, // "pcl" | "ipp-pdf"
    pub supports_duplex: bool,
    pub supports_color: bool,
    pub paper: String,    // "Letter" | "A4" | "Legal"
    pub duplex: String,   // "one-sided" | "two-sided-long-edge" | "two-sided-short-edge"
    pub dpi: u32,         // 300 | 600
    // Live runtime state (not persisted)
    pub online: bool,
    pub printing: bool,
    pub state_message: String,
    pub active_jobs: usize,
}

impl PrinterConfig {
    pub fn device_uri(&self) -> String {
        if self.protocol == "ipp-pdf" && self.ipp_port > 0 {
            format!("ipp://{}:{}{}", self.host, self.ipp_port, self.ipp_path)
        } else if self.jetdirect_port > 0 {
            format!("socket://{}:{}", self.host, self.jetdirect_port)
        } else {
            format!("ipp://{}:{}{}", self.host, self.ipp_port.max(631), self.ipp_path)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobState {
    Pending,
    Processing,
    Completed,
    Cancelled,
    Aborted,
}

impl JobState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Processing => "printing",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Aborted => "failed",
        }
    }
    pub fn ipp_enum(self) -> i32 {
        match self {
            Self::Pending => 3,
            Self::Processing => 5,
            Self::Cancelled => 7,
            Self::Aborted => 8,
            Self::Completed => 9,
        }
    }
    pub fn ipp_reason(self) -> &'static str {
        match self {
            Self::Pending => "none",
            Self::Processing => "job-printing",
            Self::Cancelled => "job-canceled-by-user",
            Self::Aborted => "aborted-by-system",
            Self::Completed => "job-completed-successfully",
        }
    }
}

#[derive(Clone, Debug)]
pub struct JobRecord {
    pub id: u32,
    pub printer_id: String,
    pub printer_name: String,
    pub title: String,
    pub user: String,
    pub doc_format: String,
    pub copies: u32,
    pub paper_override: Option<String>,
    pub duplex_override: Option<String>,
    pub state: JobState,
    pub message: String,
    pub bytes: usize,
    pub created_epoch: u64,
    pub payload: Option<Vec<u8>>,
}

pub struct AppState {
    pub printers: Vec<PrinterConfig>,
    pub default_printer: Option<String>,
    pub jobs: Vec<JobRecord>,
    pub discovered: Vec<DiscoveredPrinter>,
    pub next_job_id: u32,
    pub started: Instant,
}

impl AppState {
    fn new() -> Self {
        let (printers, default_printer) = load_printers_config();
        Self {
            printers,
            default_printer,
            jobs: Vec::new(),
            discovered: Vec::new(),
            next_job_id: 1,
            started: Instant::now(),
        }
    }

    pub fn create_pending_job(
        &mut self,
        printer_id: &str,
        title: &str,
        user: &str,
        copies: u32,
        paper_override: Option<String>,
        duplex_override: Option<String>,
    ) -> JobRecord {
        let id = self.next_job_id;
        self.next_job_id += 1;
        let pname = self
            .printers
            .iter()
            .find(|p| p.id == printer_id)
            .map(|p| p.display_name.clone())
            .unwrap_or_else(|| printer_id.to_string());
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let rec = JobRecord {
            id,
            printer_id: printer_id.to_string(),
            printer_name: pname,
            title: title.to_string(),
            user: user.to_string(),
            doc_format: "application/pdf".into(),
            copies: copies.clamp(1, 99),
            paper_override,
            duplex_override,
            state: JobState::Pending,
            message: "Waiting for document".into(),
            bytes: 0,
            created_epoch: now,
            payload: None,
        };
        self.jobs.push(rec.clone());
        if self.jobs.len() > 40 {
            let excess = self.jobs.len() - 40;
            self.jobs.drain(0..excess);
        }
        rec
    }

    pub fn attach_document_and_queue(
        &mut self,
        job_id: u32,
        doc_format: &str,
        payload: Vec<u8>,
    ) -> Option<JobRecord> {
        let j = self.jobs.iter_mut().find(|x| x.id == job_id)?;
        j.doc_format = doc_format.to_string();
        j.bytes = payload.len();
        j.payload = Some(payload);
        j.state = JobState::Pending;
        j.message = "Queued".into();
        let copy = j.clone();
        self.recount_active();
        Some(copy)
    }

    pub fn cancel_job(&mut self, job_id: u32) -> bool {
        if let Some(j) = self.jobs.iter_mut().find(|x| x.id == job_id) {
            if matches!(j.state, JobState::Pending | JobState::Processing) {
                j.state = JobState::Cancelled;
                j.message = "Cancelled".into();
                j.payload = None;
                self.recount_active();
                return true;
            }
        }
        false
    }

    fn recount_active(&mut self) {
        for p in &mut self.printers {
            p.active_jobs = self
                .jobs
                .iter()
                .filter(|j| {
                    j.printer_id == p.id
                        && matches!(j.state, JobState::Pending | JobState::Processing)
                })
                .count();
            p.printing = self
                .jobs
                .iter()
                .any(|j| j.printer_id == p.id && j.state == JobState::Processing);
        }
    }
}

fn config_path() -> PathBuf {
    let home = env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".config/ferrite/printers.json")
}

fn runtime_dir() -> String {
    if let Ok(d) = env::var("XDG_RUNTIME_DIR") {
        if !d.is_empty() {
            return d;
        }
    }
    "/tmp".into()
}

fn control_sock_path() -> String {
    format!("{}/ferrite-printd.sock", runtime_dir())
}

fn user_cups_sock_path() -> String {
    format!("{}/ferrite-cups.sock", runtime_dir())
}

fn sanitize_queue_id(name: &str) -> String {
    let mut out = String::new();
    let mut prev_us = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_us = false;
        } else if !prev_us && !out.is_empty() {
            out.push('_');
            prev_us = true;
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "Printer".into()
    } else {
        trimmed.chars().take(40).collect()
    }
}

fn write_cups_client_conf(sock_path: &str) {
    let home = env::var("HOME").unwrap_or_default();
    if home.is_empty() {
        return;
    }
    let dir = PathBuf::from(home).join(".cups");
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(dir.join("client.conf"), format!("ServerName {sock_path}\n"));
}

// ---------------- Minimal Zero-Dep JSON Helpers ----------------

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

/// Parse a flat JSON object (`{"k":"v","n":123,"b":true}`) into string key-value pairs.
fn parse_flat_json_obj(s: &str) -> HashMap<String, String> {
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
            while i < b.len() {
                let c = b[i];
                if c == b'{' || c == b'[' {
                    depth += 1;
                } else if c == b'}' || c == b']' {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                } else if c == b',' && depth == 0 {
                    break;
                }
                i += 1;
            }
            s[start..i].trim().to_string()
        };
        map.insert(key, val);
    }
    map
}

fn split_json_array_objects(s: &str) -> Vec<String> {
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

fn printer_to_json(p: &PrinterConfig, is_default: bool) -> String {
    format!(
        "{{\"id\":{},\"display_name\":{},\"host\":{},\"make_model\":{},\"ipp_path\":{},\"ipp_port\":{},\"jetdirect_port\":{},\"protocol\":{},\"supports_duplex\":{},\"supports_color\":{},\"paper\":{},\"duplex\":{},\"dpi\":{},\"is_default\":{},\"online\":{},\"printing\":{},\"state_message\":{},\"active_jobs\":{}}}",
        json_esc(&p.id),
        json_esc(&p.display_name),
        json_esc(&p.host),
        json_esc(&p.make_model),
        json_esc(&p.ipp_path),
        p.ipp_port,
        p.jetdirect_port,
        json_esc(&p.protocol),
        p.supports_duplex,
        p.supports_color,
        json_esc(&p.paper),
        json_esc(&p.duplex),
        p.dpi,
        is_default,
        p.online,
        p.printing,
        json_esc(&p.state_message),
        p.active_jobs,
    )
}

fn discovered_to_json(d: &DiscoveredPrinter) -> String {
    format!(
        "{{\"host\":{},\"hostname\":{},\"make_model\":{},\"ipp_path\":{},\"ipp_port\":{},\"jetdirect_port\":{},\"supports_pdf\":{},\"supports_pcl\":{},\"supports_duplex\":{},\"supports_color\":{},\"online\":{},\"state_message\":{}}}",
        json_esc(&d.host),
        json_esc(&d.hostname),
        json_esc(&d.make_model),
        json_esc(&d.ipp_path),
        d.ipp_port,
        d.jetdirect_port,
        d.supports_pdf,
        d.supports_pcl,
        d.supports_duplex,
        d.supports_color,
        d.online,
        json_esc(&d.state_message),
    )
}

fn job_to_json(j: &JobRecord) -> String {
    format!(
        "{{\"id\":{},\"printer_id\":{},\"printer_name\":{},\"title\":{},\"user\":{},\"state\":{},\"message\":{},\"copies\":{},\"bytes\":{}}}",
        j.id,
        json_esc(&j.printer_id),
        json_esc(&j.printer_name),
        json_esc(&j.title),
        json_esc(&j.user),
        json_esc(j.state.as_str()),
        json_esc(&j.message),
        j.copies,
        j.bytes,
    )
}

fn save_printers_config(printers: &[PrinterConfig], default_printer: &Option<String>) {
    let path = config_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let items: Vec<String> = printers
        .iter()
        .map(|p| printer_to_json(p, default_printer.as_deref() == Some(p.id.as_str())))
        .collect();
    let def_str = default_printer.as_deref().map(json_esc).unwrap_or_else(|| "null".into());
    let json = format!("{{\"default_printer\":{def_str},\"printers\":[{}]}}\n", items.join(","));
    let _ = fs::write(path, json);
}

fn load_printers_config() -> (Vec<PrinterConfig>, Option<String>) {
    let Ok(text) = fs::read_to_string(config_path()) else {
        return (Vec::new(), None);
    };
    let top = parse_flat_json_obj(&text);
    let def = top.get("default_printer").and_then(|v| {
        if v == "null" || v.is_empty() { None } else { Some(v.clone()) }
    });
    let arr_str = top.get("printers").cloned().unwrap_or_default();
    let mut printers = Vec::new();
    for obj_s in split_json_array_objects(&arr_str) {
        let m = parse_flat_json_obj(&obj_s);
        let Some(id) = m.get("id").cloned().filter(|s| !s.is_empty()) else { continue };
        let Some(host) = m.get("host").cloned().filter(|s| !s.is_empty()) else { continue };
        printers.push(PrinterConfig {
            id: id.clone(),
            display_name: m.get("display_name").cloned().filter(|s| !s.is_empty()).unwrap_or(id),
            host,
            make_model: m.get("make_model").cloned().unwrap_or_else(|| "Network Printer".into()),
            ipp_path: m.get("ipp_path").cloned().unwrap_or_else(|| "/ipp/port1".into()),
            ipp_port: m.get("ipp_port").and_then(|v| v.parse().ok()).unwrap_or(631),
            jetdirect_port: m.get("jetdirect_port").and_then(|v| v.parse().ok()).unwrap_or(9100),
            protocol: m.get("protocol").cloned().unwrap_or_else(|| "pcl".into()),
            supports_duplex: m.get("supports_duplex").map(|v| v == "true").unwrap_or(false),
            supports_color: m.get("supports_color").map(|v| v == "true").unwrap_or(false),
            paper: m.get("paper").cloned().unwrap_or_else(|| "Letter".into()),
            duplex: m.get("duplex").cloned().unwrap_or_else(|| "one-sided".into()),
            dpi: m.get("dpi").and_then(|v| v.parse().ok()).unwrap_or(600),
            online: true,
            printing: false,
            state_message: "Checking…".into(),
            active_jobs: 0,
        });
    }
    let default_printer = def
        .filter(|d| printers.iter().any(|p| &p.id == d))
        .or_else(|| printers.first().map(|p| p.id.clone()));
    (printers, default_printer)
}

// ---------------- Job Execution Engine ----------------

fn send_raw_tcp(host: &str, port: u16, data: &[u8]) -> Result<(), String> {
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .or_else(|_| {
            (host, port)
                .to_socket_addrs()
                .map_err(|e| e.to_string())?
                .next()
                .ok_or_else(|| format!("cannot resolve {host}:{port}"))
        })
        .map_err(|e| e.to_string())?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    let _ = s.set_write_timeout(Some(Duration::from_secs(60)));
    s.write_all(data).map_err(|e| format!("send to {host}:{port}: {e}"))?;
    s.flush().map_err(|e| format!("flush {host}:{port}: {e}"))?;
    Ok(())
}

fn send_ipp_print_job(
    host: &str,
    port: u16,
    path: &str,
    title: &str,
    mime: &str,
    data: &[u8],
) -> Result<(), String> {
    for &(maj, min) in &[(2u8, 0u8), (1u8, 1u8)] {
        let mut w = IppWriter::new(maj, min, OP_PRINT_JOB, 1);
        w.group(TAG_OPERATION);
        w.str_attr(TAG_CHARSET, "attributes-charset", "utf-8");
        w.str_attr(TAG_LANGUAGE, "attributes-natural-language", "en");
        w.str_attr(TAG_URI, "printer-uri", &format!("ipp://{host}:{port}{path}"));
        w.str_attr(TAG_NAME, "job-name", title);
        w.str_attr(TAG_MIME, "document-format", mime);
        let body = w.finish_with_doc(data);
        match http_ipp_post(host, port, path, &body, Duration::from_secs(30)) {
            Ok(resp) if resp.code == STATUS_OK || resp.code <= 0x00ff => return Ok(()),
            Ok(resp) if resp.code == 0x0503 => continue, // version not supported -> try 1.1
            Ok(resp) => return Err(format!("IPP printer returned 0x{:04x}", resp.code)),
            Err(e) if maj == 2 => {
                let _ = e;
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Err("IPP Print-Job failed".into())
}

pub fn spawn_job_worker(state: Arc<Mutex<AppState>>, job_id: u32) {
    thread::spawn(move || {
        let (printer, job_snapshot, payload) = {
            let mut g = state.lock().unwrap();
            let Some(j) = g.jobs.iter_mut().find(|x| x.id == job_id) else { return };
            if j.state != JobState::Pending {
                return;
            }
            let Some(data) = j.payload.take() else {
                j.state = JobState::Aborted;
                j.message = "Empty print payload".into();
                g.recount_active();
                return;
            };
            j.state = JobState::Processing;
            j.message = "Preparing document…".into();
            let snap = j.clone();
            let p_opt = g.printers.iter().find(|p| p.id == snap.printer_id).cloned();
            let Some(p) = p_opt else {
                if let Some(j2) = g.jobs.iter_mut().find(|x| x.id == job_id) {
                    j2.state = JobState::Aborted;
                    j2.message = "Printer removed".into();
                }
                g.recount_active();
                return;
            };
            g.recount_active();
            (p, snap, data)
        };

        let paper = PaperSize::from_str(
            job_snapshot.paper_override.as_deref().unwrap_or(&printer.paper),
        );
        let duplex = if printer.supports_duplex {
            DuplexMode::from_str(
                job_snapshot.duplex_override.as_deref().unwrap_or(&printer.duplex),
            )
        } else {
            DuplexMode::OneSided
        };
        let opts = PclOptions {
            dpi: printer.dpi,
            paper,
            duplex,
            copies: job_snapshot.copies,
        };

        let is_pdf = payload.starts_with(b"%PDF-") || job_snapshot.doc_format.contains("pdf");
        let is_raw_pcl = payload.starts_with(b"\x1b%-12345X") || job_snapshot.doc_format.contains("pcl");

        let result: Result<String, String> = if printer.protocol == "ipp-pdf" && is_pdf && printer.ipp_port > 0 {
            send_ipp_print_job(
                &printer.host,
                printer.ipp_port,
                &printer.ipp_path,
                &job_snapshot.title,
                "application/pdf",
                &payload,
            )
            .map(|()| "Sent PDF via IPP".into())
        } else {
            let wire_res: Result<Vec<u8>, String> = if is_raw_pcl {
                Ok(payload)
            } else if is_pdf {
                if !pcl::has_pdftoppm() {
                    Err("pdftoppm (poppler) not installed".into())
                } else {
                    {
                        let mut g = state.lock().unwrap();
                        if let Some(j) = g.jobs.iter_mut().find(|x| x.id == job_id) {
                            j.message = format!("Rasterizing at {} DPI…", opts.dpi);
                        }
                    }
                    pcl::rasterize_pdf(&payload, opts.dpi, job_id)
                        .map(|pages| pcl::encode_pcl5e(&pages, opts))
                }
            } else {
                let txt = String::from_utf8_lossy(&payload);
                Ok(pcl::encode_plain_text_pcl(&txt, opts))
            };

            match wire_res {
                Ok(pcl_bytes) => {
                    // Check if cancelled during rasterization
                    let cancelled = {
                        let g = state.lock().unwrap();
                        g.jobs
                            .iter()
                            .find(|x| x.id == job_id)
                            .is_some_and(|x| x.state == JobState::Cancelled)
                    };
                    if cancelled {
                        return;
                    }
                    {
                        let mut g = state.lock().unwrap();
                        if let Some(j) = g.jobs.iter_mut().find(|x| x.id == job_id) {
                            j.message = format!("Sending {} KiB to {}…", pcl_bytes.len() / 1024, printer.host);
                        }
                    }
                    if printer.jetdirect_port > 0 {
                        send_raw_tcp(&printer.host, printer.jetdirect_port, &pcl_bytes)
                            .map(|()| format!("Printed ({} KiB PCL5e)", pcl_bytes.len() / 1024))
                    } else if printer.ipp_port > 0 {
                        send_ipp_print_job(
                            &printer.host,
                            printer.ipp_port,
                            &printer.ipp_path,
                            &job_snapshot.title,
                            "application/vnd.hp-PCL",
                            &pcl_bytes,
                        )
                        .map(|()| format!("Printed ({} KiB IPP-PCL)", pcl_bytes.len() / 1024))
                    } else {
                        Err("No reachable print port (9100/631)".into())
                    }
                }
                Err(e) => Err(e),
            }
        };

        let mut g = state.lock().unwrap();
        if let Some(j) = g.jobs.iter_mut().find(|x| x.id == job_id) {
            if j.state != JobState::Cancelled {
                match result {
                    Ok(msg) => {
                        j.state = JobState::Completed;
                        j.message = msg;
                    }
                    Err(err) => {
                        j.state = JobState::Aborted;
                        j.message = err;
                    }
                }
            }
        }
        g.recount_active();
    });
}

// ---------------- Control RPC Socket (for Settings & CLI) ----------------

fn build_state_json(g: &AppState) -> String {
    let printers: Vec<String> = g
        .printers
        .iter()
        .map(|p| printer_to_json(p, g.default_printer.as_deref() == Some(p.id.as_str())))
        .collect();
    let discovered: Vec<String> = g.discovered.iter().map(discovered_to_json).collect();
    let jobs: Vec<String> = g.jobs.iter().rev().take(20).map(job_to_json).collect();
    format!(
        "{{\"ok\":true,\"printers\":[{}],\"discovered\":[{}],\"jobs\":[{}]}}",
        printers.join(","),
        discovered.join(","),
        jobs.join(",")
    )
}

fn add_printer_from_probe(
    g: &mut AppState,
    dp: &DiscoveredPrinter,
    custom_name: Option<&str>,
) -> PrinterConfig {
    let display = custom_name
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(&dp.make_model)
        .to_string();
    let base_id = sanitize_queue_id(&display);
    // If same host already configured, update in place
    if let Some(existing) = g.printers.iter_mut().find(|p| p.host == dp.host) {
        existing.display_name = display;
        existing.make_model = dp.make_model.clone();
        existing.ipp_path = dp.ipp_path.clone();
        existing.ipp_port = dp.ipp_port;
        existing.jetdirect_port = dp.jetdirect_port;
        existing.supports_duplex = dp.supports_duplex;
        existing.supports_color = dp.supports_color;
        existing.online = dp.online;
        existing.state_message = dp.state_message.clone();
        let copy = existing.clone();
        save_printers_config(&g.printers, &g.default_printer);
        return copy;
    }

    let mut id = base_id.clone();
    let mut suffix = 2u32;
    while g.printers.iter().any(|p| p.id == id) {
        id = format!("{base_id}_{suffix}");
        suffix += 1;
    }
    let protocol = if dp.supports_pdf && !dp.supports_pcl {
        "ipp-pdf".into()
    } else if dp.supports_pdf && dp.jetdirect_port == 0 {
        "ipp-pdf".into()
    } else {
        "pcl".into()
    };
    let pc = PrinterConfig {
        id: id.clone(),
        display_name: display,
        host: dp.host.clone(),
        make_model: dp.make_model.clone(),
        ipp_path: dp.ipp_path.clone(),
        ipp_port: dp.ipp_port,
        jetdirect_port: dp.jetdirect_port,
        protocol,
        supports_duplex: dp.supports_duplex,
        supports_color: dp.supports_color,
        paper: "Letter".into(),
        duplex: if dp.supports_duplex {
            "two-sided-long-edge".into()
        } else {
            "one-sided".into()
        },
        dpi: 600,
        online: dp.online,
        printing: false,
        state_message: dp.state_message.clone(),
        active_jobs: 0,
    };
    g.printers.push(pc.clone());
    if g.default_printer.is_none() {
        g.default_printer = Some(id);
    }
    save_printers_config(&g.printers, &g.default_printer);
    pc
}

fn handle_rpc_line(state: &Arc<Mutex<AppState>>, line: &str) -> String {
    let req = parse_flat_json_obj(line);
    let op = req.get("op").map(|s| s.as_str()).unwrap_or("");
    match op {
        "Status" | "List" => {
            let g = state.lock().unwrap();
            build_state_json(&g)
        }
        "Discover" => {
            let known: Vec<String> = {
                let g = state.lock().unwrap();
                g.printers.iter().map(|p| p.host.clone()).collect()
            };
            let found = discovery::discover_lan_printers(&known);
            let mut g = state.lock().unwrap();
            for p in &mut g.printers {
                if let Some(d) = found.iter().find(|x| x.host == p.host) {
                    p.online = d.online;
                    p.state_message = d.state_message.clone();
                } else {
                    let (on, msg) = discovery::probe_online_status(
                        &p.host,
                        p.ipp_port,
                        &p.ipp_path,
                        p.jetdirect_port,
                    );
                    p.online = on;
                    p.state_message = msg;
                }
            }
            g.discovered = found;
            build_state_json(&g)
        }
        "ProbeHost" => {
            let host = req.get("host").map(|s| s.trim()).unwrap_or("");
            if host.is_empty() {
                return "{\"ok\":false,\"error\":\"Host is required\"}".into();
            }
            match discovery::probe_host(host) {
                Some(dp) => format!("{{\"ok\":true,\"printer\":{}}}", discovered_to_json(&dp)),
                None => format!(
                    "{{\"ok\":false,\"error\":{}}}",
                    json_esc(&format!("No IPP (631) or JetDirect (9100) printer found at {host}"))
                ),
            }
        }
        "AddPrinter" => {
            let host = req.get("host").map(|s| s.trim()).unwrap_or("");
            if host.is_empty() {
                return "{\"ok\":false,\"error\":\"Host is required\"}".into();
            }
            let custom_name = req.get("name").map(|s| s.as_str());
            let Some(dp) = discovery::probe_host(host) else {
                return format!(
                    "{{\"ok\":false,\"error\":{}}}",
                    json_esc(&format!("Could not reach printer at {host} (ports 631/9100)"))
                );
            };
            let mut g = state.lock().unwrap();
            let _ = add_printer_from_probe(&mut g, &dp, custom_name);
            build_state_json(&g)
        }
        "RemovePrinter" => {
            let id = req.get("id").map(|s| s.as_str()).unwrap_or("");
            let mut g = state.lock().unwrap();
            g.printers.retain(|p| p.id != id);
            if g.default_printer.as_deref() == Some(id) {
                g.default_printer = g.printers.first().map(|p| p.id.clone());
            }
            save_printers_config(&g.printers, &g.default_printer);
            build_state_json(&g)
        }
        "SetDefault" => {
            let id = req.get("id").map(|s| s.as_str()).unwrap_or("");
            let mut g = state.lock().unwrap();
            if g.printers.iter().any(|p| p.id == id) {
                g.default_printer = Some(id.to_string());
                save_printers_config(&g.printers, &g.default_printer);
            }
            build_state_json(&g)
        }
        "UpdatePrinter" => {
            let id = req.get("id").map(|s| s.as_str()).unwrap_or("");
            let mut g = state.lock().unwrap();
            if let Some(p) = g.printers.iter_mut().find(|p| p.id == id) {
                if let Some(paper) = req.get("paper") {
                    if matches!(paper.as_str(), "Letter" | "A4" | "Legal") {
                        p.paper = paper.clone();
                    }
                }
                if let Some(duplex) = req.get("duplex") {
                    if matches!(
                        duplex.as_str(),
                        "one-sided" | "two-sided-long-edge" | "two-sided-short-edge"
                    ) {
                        p.duplex = duplex.clone();
                    }
                }
                if let Some(dpi) = req.get("dpi").and_then(|v| v.parse::<u32>().ok()) {
                    if dpi == 300 || dpi == 600 {
                        p.dpi = dpi;
                    }
                }
                if let Some(nm) = req.get("display_name") {
                    let t = nm.trim();
                    if !t.is_empty() {
                        p.display_name = t.to_string();
                    }
                }
            }
            save_printers_config(&g.printers, &g.default_printer);
            build_state_json(&g)
        }
        "PrintTestPage" => {
            let id = req.get("id").map(|s| s.as_str()).unwrap_or("");
            let job_id_opt = {
                let mut g = state.lock().unwrap();
                if let Some(p) = g.printers.iter().find(|p| p.id == id).cloned() {
                    let pdf = pcl::generate_test_page_pdf(
                        &p.display_name,
                        &p.make_model,
                        &p.host,
                        p.dpi,
                        &p.duplex,
                    );
                    let user = env::var("USER").unwrap_or_else(|_| "user".into());
                    let j = g.create_pending_job(
                        &p.id,
                        "Ferrite OS Test Page",
                        &user,
                        1,
                        Some(p.paper.clone()),
                        Some("one-sided".into()),
                    );
                    g.attach_document_and_queue(j.id, "application/pdf", pdf)
                        .map(|x| x.id)
                } else {
                    None
                }
            };
            if let Some(jid) = job_id_opt {
                spawn_job_worker(Arc::clone(state), jid);
                let g = state.lock().unwrap();
                build_state_json(&g)
            } else {
                "{\"ok\":false,\"error\":\"Printer not found\"}".into()
            }
        }
        "CancelJob" => {
            let jid = req.get("id").and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
            let mut g = state.lock().unwrap();
            g.cancel_job(jid);
            build_state_json(&g)
        }
        _ => "{\"ok\":false,\"error\":\"Unknown RPC operation\"}".into(),
    }
}

fn run_daemon() -> Result<(), String> {
    let state = Arc::new(Mutex::new(AppState::new()));

    // Bind CUPS sockets: user runtime socket always succeeds; also bind `/run/cups/cups.sock` when writable.
    let user_cups = user_cups_sock_path();
    cups_server::spawn_unix_cups_listener(user_cups.clone(), Arc::clone(&state))?;
    let sys_cups = "/run/cups/cups.sock".to_string();
    let active_cups_sock = if cups_server::spawn_unix_cups_listener(sys_cups.clone(), Arc::clone(&state)).is_ok() {
        sys_cups
    } else {
        user_cups
    };
    write_cups_client_conf(&active_cups_sock);

    // Background initial LAN discovery + periodic online status refresh
    {
        let st = Arc::clone(&state);
        thread::spawn(move || {
            let known: Vec<String> = {
                let g = st.lock().unwrap();
                g.printers.iter().map(|p| p.host.clone()).collect()
            };
            let found = discovery::discover_lan_printers(&known);
            {
                let mut g = st.lock().unwrap();
                for p in &mut g.printers {
                    if let Some(d) = found.iter().find(|x| x.host == p.host) {
                        p.online = d.online;
                        p.state_message = d.state_message.clone();
                    }
                }
                g.discovered = found;
            }
            loop {
                thread::sleep(Duration::from_secs(30));
                let list: Vec<(String, String, u16, String, u16)> = {
                    let g = st.lock().unwrap();
                    g.printers
                        .iter()
                        .map(|p| (p.id.clone(), p.host.clone(), p.ipp_port, p.ipp_path.clone(), p.jetdirect_port))
                        .collect()
                };
                for (id, host, ip_port, ip_path, jd_port) in list {
                    let (on, msg) = discovery::probe_online_status(&host, ip_port, &ip_path, jd_port);
                    let mut g = st.lock().unwrap();
                    if let Some(p) = g.printers.iter_mut().find(|x| x.id == id) {
                        p.online = on;
                        p.state_message = msg;
                    }
                }
            }
        });
    }

    // Bind control RPC socket
    let ctrl_path = control_sock_path();
    let _ = fs::remove_file(&ctrl_path);
    let listener = UnixListener::bind(&ctrl_path)
        .map_err(|e| format!("bind control socket {ctrl_path}: {e}"))?;

    eprintln!("ferrite-printd: CUPS IPP on {active_cups_sock}, control RPC on {ctrl_path}");

    for conn in listener.incoming().flatten() {
        let st = Arc::clone(&state);
        thread::spawn(move || {
            let _ = conn.set_read_timeout(Some(Duration::from_secs(15)));
            let _ = conn.set_write_timeout(Some(Duration::from_secs(15)));
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut writer = conn;
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() && !line.trim().is_empty() {
                let resp = handle_rpc_line(&st, line.trim());
                let _ = writer.write_all(resp.as_bytes());
                let _ = writer.write_all(b"\n");
                let _ = writer.flush();
            }
        });
    }
    Ok(())
}

fn rpc_call(payload: &str) -> Result<String, String> {
    let mut s = UnixStream::connect(control_sock_path())
        .map_err(|e| format!("connect ferrite-printd: {e}"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    s.write_all(payload.as_bytes()).map_err(|e| e.to_string())?;
    s.write_all(b"\n").map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(s);
    let mut out = String::new();
    reader.read_line(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("daemon");
    match cmd {
        "daemon" => {
            if let Err(e) = run_daemon() {
                eprintln!("ferrite-printd error: {e}");
                std::process::exit(1);
            }
        }
        "status" | "list" => match rpc_call("{\"op\":\"Status\"}") {
            Ok(r) => print!("{r}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        "discover" => match rpc_call("{\"op\":\"Discover\"}") {
            Ok(r) => print!("{r}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        "add" => {
            let host = args.get(2).map(|s| s.as_str()).unwrap_or("");
            let name = args.get(3).map(|s| s.as_str()).unwrap_or("");
            let req = format!("{{\"op\":\"AddPrinter\",\"host\":{},\"name\":{}}}", json_esc(host), json_esc(name));
            match rpc_call(&req) {
                Ok(r) => print!("{r}"),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        "test-page" => {
            let id = args.get(2).map(|s| s.as_str()).unwrap_or("");
            let req = format!("{{\"op\":\"PrintTestPage\",\"id\":{}}}", json_esc(id));
            match rpc_call(&req) {
                Ok(r) => print!("{r}"),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!("Usage: ferrite-printd [daemon|status|discover|add <host> [name]|test-page <id>]");
            std::process::exit(2);
        }
    }
}
