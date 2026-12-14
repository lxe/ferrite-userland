//! CUPS-compatible HTTP/1.1 + IPP 1.1/2.0 server over Unix domain socket
//! (`/run/cups/cups.sock` & `$XDG_RUNTIME_DIR/ferrite-cups.sock`) so Chromium/Helium,
//! GTK3 (`libprintbackend-cups.so`), Qt6, and `libcups.so.2` clients discover and
//! print natively without `cupsd`.

use crate::ipp::{
    decode_chunked, IppMessage, IppWriter, OP_CANCEL_JOB, OP_CREATE_JOB, OP_CUPS_GET_CLASSES,
    OP_CUPS_GET_DEFAULT, OP_CUPS_GET_DEVICES, OP_CUPS_GET_PRINTERS, OP_GET_JOBS,
    OP_GET_JOB_ATTRIBUTES, OP_GET_PRINTER_ATTRIBUTES, OP_PRINT_JOB, OP_SEND_DOCUMENT,
    OP_VALIDATE_JOB, STATUS_CLIENT_BAD_REQUEST, STATUS_CLIENT_NOT_FOUND, STATUS_OK,
    STATUS_SERVER_OP_NOT_SUPPORTED, TAG_CHARSET, TAG_ENUM, TAG_INTEGER, TAG_JOB, TAG_KEYWORD,
    TAG_LANGUAGE, TAG_MIME, TAG_NAME, TAG_PRINTER, TAG_TEXT, TAG_URI,
};
use crate::pcl::{DuplexMode, PaperSize};
use crate::{AppState, JobRecord, JobState, PrinterConfig};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

fn generate_ppd(p: &PrinterConfig) -> String {
    let default_paper = match PaperSize::from_str(&p.paper) {
        PaperSize::A4 => "A4",
        PaperSize::Legal => "Legal",
        PaperSize::Letter => "Letter",
    };
    let default_duplex = match DuplexMode::from_str(&p.duplex) {
        DuplexMode::LongEdge if p.supports_duplex => "DuplexNoTumble",
        DuplexMode::ShortEdge if p.supports_duplex => "DuplexTumble",
        _ => "None",
    };
    let default_dpi = if p.dpi <= 300 { "300dpi" } else { "600dpi" };
    let color_dev = if p.supports_color { "True" } else { "False" };
    let default_color = if p.supports_color { "RGB" } else { "Gray" };
    let safe_model = p.make_model.replace('"', "'");
    let safe_name = p.display_name.replace('"', "'");

    let mut ppd = format!(
        concat!(
            "*PPD-Adobe: \"4.3\"\n",
            "*FormatVersion: \"4.3\"\n",
            "*FileVersion: \"1.0\"\n",
            "*LanguageVersion: English\n",
            "*LanguageEncoding: ISOLatin1\n",
            "*PCFileName: \"FERRITE.PPD\"\n",
            "*Manufacturer: \"Ferrite\"\n",
            "*Product: \"({model})\"\n",
            "*ModelName: \"{model}\"\n",
            "*ShortNickName: \"{name}\"\n",
            "*NickName: \"{model} (Ferrite Print)\"\n",
            "*PSVersion: \"(3010.000) 0\"\n",
            "*LanguageLevel: \"3\"\n",
            "*ColorDevice: {color_dev}\n",
            "*DefaultColorSpace: {default_color}\n",
            "*FileSystem: False\n",
            "*Throughput: \"24\"\n",
            "*LandscapeOrientation: Plus90\n",
            "*TTRasterizer: Type42\n",
            "*cupsVersion: 2.4\n",
            "*cupsModelNumber: 0\n",
            "*cupsManualCopies: False\n",
            "*cupsFilter2: \"application/pdf application/pdf 0 -\"\n",
            "*OpenUI *PageSize/Media Size: PickOne\n",
            "*OrderDependency: 10 AnySetup *PageSize\n",
            "*DefaultPageSize: {default_paper}\n",
            "*PageSize Letter/US Letter: \"<</PageSize[612 792]/ImagingBBox null>>setpagedevice\"\n",
            "*PageSize A4/A4: \"<</PageSize[595 842]/ImagingBBox null>>setpagedevice\"\n",
            "*PageSize Legal/US Legal: \"<</PageSize[612 1008]/ImagingBBox null>>setpagedevice\"\n",
            "*CloseUI: *PageSize\n",
            "*OpenUI *PageRegion/Media Size: PickOne\n",
            "*OrderDependency: 10 AnySetup *PageRegion\n",
            "*DefaultPageRegion: {default_paper}\n",
            "*PageRegion Letter/US Letter: \"<</PageSize[612 792]/ImagingBBox null>>setpagedevice\"\n",
            "*PageRegion A4/A4: \"<</PageSize[595 842]/ImagingBBox null>>setpagedevice\"\n",
            "*PageRegion Legal/US Legal: \"<</PageSize[612 1008]/ImagingBBox null>>setpagedevice\"\n",
            "*CloseUI: *PageRegion\n",
            "*DefaultImageableArea: {default_paper}\n",
            "*ImageableArea Letter/US Letter: \"12 12 600 780\"\n",
            "*ImageableArea A4/A4: \"12 12 583 830\"\n",
            "*ImageableArea Legal/US Legal: \"12 12 600 996\"\n",
            "*DefaultPaperDimension: {default_paper}\n",
            "*PaperDimension Letter/US Letter: \"612 792\"\n",
            "*PaperDimension A4/A4: \"595 842\"\n",
            "*PaperDimension Legal/US Legal: \"612 1008\"\n",
            "*OpenUI *Resolution/Print Quality: PickOne\n",
            "*OrderDependency: 20 AnySetup *Resolution\n",
            "*DefaultResolution: {default_dpi}\n",
            "*Resolution 300dpi/300 DPI (Draft): \"<</HWResolution[300 300]>>setpagedevice\"\n",
            "*Resolution 600dpi/600 DPI (Normal): \"<</HWResolution[600 600]>>setpagedevice\"\n",
            "*CloseUI: *Resolution\n",
            "*OpenUI *ColorModel/Color Mode: PickOne\n",
            "*OrderDependency: 15 AnySetup *ColorModel\n",
            "*DefaultColorModel: {default_color}\n",
            "*ColorModel Gray/Grayscale: \"<</cupsColorSpace 3/cupsBitsPerColor 8>>setpagedevice\"\n",
        ),
        model = safe_model,
        name = safe_name,
        color_dev = color_dev,
        default_color = default_color,
        default_paper = default_paper,
        default_dpi = default_dpi,
    );

    if p.supports_color {
        ppd.push_str("*ColorModel RGB/Color: \"<</cupsColorSpace 1/cupsBitsPerColor 8>>setpagedevice\"\n");
    }
    ppd.push_str("*CloseUI: *ColorModel\n");

    if p.supports_duplex {
        ppd.push_str(&format!(
            concat!(
                "*OpenUI *Duplex/Two-Sided: PickOne\n",
                "*OrderDependency: 30 AnySetup *Duplex\n",
                "*DefaultDuplex: {default_duplex}\n",
                "*Duplex None/Off: \"<</Duplex false>>setpagedevice\"\n",
                "*Duplex DuplexNoTumble/Long-Edge Binding: \"<</Duplex true/Tumble false>>setpagedevice\"\n",
                "*Duplex DuplexTumble/Short-Edge Binding: \"<</Duplex true/Tumble true>>setpagedevice\"\n",
                "*CloseUI: *Duplex\n",
            ),
            default_duplex = default_duplex,
        ));
    }

    ppd.push_str("*DefaultFont: Courier\n*End\n");
    ppd
}

fn write_printer_attrs(w: &mut IppWriter, p: &PrinterConfig, is_default: bool, uptime: i32) {
    w.group(TAG_PRINTER);
    let uri = format!("ipp://localhost:631/printers/{}", p.id);
    w.str_attr(TAG_URI, "printer-uri-supported", &uri);
    w.str_attr(TAG_NAME, "printer-name", &p.id);
    w.str_attr(TAG_TEXT, "printer-info", &p.display_name);
    w.str_attr(TAG_TEXT, "printer-location", &p.host);
    w.str_attr(TAG_TEXT, "printer-make-and-model", &p.make_model);
    w.str_attr(TAG_URI, "device-uri", &p.device_uri());
    let state_enum = if !p.online { 5 } else if p.printing { 4 } else { 3 };
    w.i32_attr(TAG_ENUM, "printer-state", state_enum);
    w.str_attr(TAG_KEYWORD, "printer-state-reasons", if p.online { "none" } else { "offline-report" });
    w.str_attr(TAG_TEXT, "printer-state-message", &p.state_message);
    w.bool_attr("printer-is-accepting-jobs", true);
    w.bool_attr("printer-is-shared", false);
    w.i32_attr(TAG_INTEGER, "printer-up-time", uptime);
    w.i32_attr(TAG_INTEGER, "queued-job-count", p.active_jobs as i32);

    // CUPS printer-type bitmask:
    // 0x0004 = BW, 0x0008 = COLOR, 0x0010 = DUPLEX, 0x0000 = LOCAL
    let mut ptype: i32 = 0x0004;
    if p.supports_color {
        ptype |= 0x0008;
    }
    if p.supports_duplex {
        ptype |= 0x0010;
    }
    if is_default {
        ptype |= 0x0001_0000;
    }
    w.i32_attr(TAG_ENUM, "printer-type", ptype);

    w.str_attr(TAG_CHARSET, "charset-configured", "utf-8");
    w.str_attr(TAG_CHARSET, "charset-supported", "utf-8");
    w.str_attr(TAG_LANGUAGE, "natural-language-configured", "en-us");
    w.str_attr(TAG_LANGUAGE, "generated-natural-language-supported", "en-us");
    w.str_list(TAG_KEYWORD, "ipp-versions-supported", &["1.0", "1.1", "2.0"]);
    w.i32_list(
        TAG_ENUM,
        "operations-supported",
        &[
            OP_PRINT_JOB as i32,
            OP_VALIDATE_JOB as i32,
            OP_CREATE_JOB as i32,
            OP_SEND_DOCUMENT as i32,
            OP_CANCEL_JOB as i32,
            OP_GET_JOB_ATTRIBUTES as i32,
            OP_GET_JOBS as i32,
            OP_GET_PRINTER_ATTRIBUTES as i32,
            OP_CUPS_GET_DEFAULT as i32,
            OP_CUPS_GET_PRINTERS as i32,
            OP_CUPS_GET_CLASSES as i32,
        ],
    );
    w.str_attr(TAG_MIME, "document-format-default", "application/pdf");
    w.str_list(
        TAG_MIME,
        "document-format-supported",
        &[
            "application/pdf",
            "application/octet-stream",
            "text/plain",
            "application/vnd.hp-PCL",
        ],
    );
    w.str_list(TAG_KEYWORD, "compression-supported", &["none"]);
    w.str_list(TAG_KEYWORD, "uri-authentication-supported", &["none"]);
    w.str_list(TAG_KEYWORD, "uri-security-supported", &["none"]);
    w.bool_attr("color-supported", p.supports_color);
    w.str_list(
        TAG_KEYWORD,
        "print-color-mode-supported",
        if p.supports_color { &["monochrome", "color"] } else { &["monochrome"] },
    );
    w.str_attr(
        TAG_KEYWORD,
        "print-color-mode-default",
        if p.supports_color { "color" } else { "monochrome" },
    );

    let paper = PaperSize::from_str(&p.paper);
    w.str_attr(TAG_KEYWORD, "media-default", paper.ipp_name());
    w.str_list(
        TAG_KEYWORD,
        "media-supported",
        &["na_letter_8.5x11in", "iso_a4_210x297mm", "na_legal_8.5x14in"],
    );

    let duplex = if p.supports_duplex {
        DuplexMode::from_str(&p.duplex)
    } else {
        DuplexMode::OneSided
    };
    w.str_attr(TAG_KEYWORD, "sides-default", duplex.ipp_name());
    if p.supports_duplex {
        w.str_list(
            TAG_KEYWORD,
            "sides-supported",
            &["one-sided", "two-sided-long-edge", "two-sided-short-edge"],
        );
    } else {
        w.str_list(TAG_KEYWORD, "sides-supported", &["one-sided"]);
    }

    w.i32_attr(TAG_INTEGER, "copies-default", 1);
    w.range_attr("copies-supported", 1, 99);
    w.resolution_attr("printer-resolution-default", p.dpi as i32, p.dpi as i32);
    w.resolution_list("printer-resolution-supported", &[300, 600]);
    w.i32_attr(TAG_ENUM, "orientation-requested-default", 3);
    w.i32_list(TAG_ENUM, "orientation-requested-supported", &[3, 4, 5, 6]);
    w.bool_attr("multiple-document-jobs-supported", false);
    w.str_attr(TAG_KEYWORD, "pdl-override-supported", "attempted");
}

fn write_job_attrs(w: &mut IppWriter, j: &JobRecord) {
    w.group(TAG_JOB);
    w.i32_attr(TAG_INTEGER, "job-id", j.id as i32);
    w.str_attr(TAG_URI, "job-uri", &format!("ipp://localhost:631/jobs/{}", j.id));
    w.str_attr(TAG_URI, "job-printer-uri", &format!("ipp://localhost:631/printers/{}", j.printer_id));
    w.str_attr(TAG_NAME, "job-name", &j.title);
    w.str_attr(TAG_NAME, "job-originating-user-name", &j.user);
    w.i32_attr(TAG_ENUM, "job-state", j.state.ipp_enum());
    w.str_attr(TAG_KEYWORD, "job-state-reasons", j.state.ipp_reason());
    w.i32_attr(TAG_INTEGER, "job-k-octets", ((j.bytes + 1023) / 1024) as i32);
    w.i32_attr(TAG_INTEGER, "time-at-creation", j.created_epoch as i32);
    w.i32_attr(TAG_INTEGER, "time-at-processing", j.created_epoch as i32);
    w.i32_attr(TAG_INTEGER, "time-at-completed", j.created_epoch as i32);
}

fn extract_printer_id_from_uri(uri: &str, http_path: &str) -> Option<String> {
    for src in [uri, http_path] {
        if let Some(rest) = src.split("/printers/").nth(1) {
            let name = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn handle_ipp(state: &Arc<Mutex<AppState>>, http_path: &str, req: &IppMessage) -> Vec<u8> {
    let uptime = {
        let g = state.lock().unwrap();
        g.started.elapsed().as_secs() as i32
    };

    match req.code {
        OP_CUPS_GET_PRINTERS => {
            let g = state.lock().unwrap();
            let mut w = IppWriter::response(req, STATUS_OK);
            for p in &g.printers {
                let is_def = g.default_printer.as_deref() == Some(p.id.as_str());
                write_printer_attrs(&mut w, p, is_def, uptime);
            }
            w.finish()
        }
        OP_CUPS_GET_DEFAULT => {
            let g = state.lock().unwrap();
            let chosen = g
                .default_printer
                .as_deref()
                .and_then(|id| g.printers.iter().find(|p| p.id == id))
                .or_else(|| g.printers.first());
            if let Some(p) = chosen {
                let mut w = IppWriter::response(req, STATUS_OK);
                write_printer_attrs(&mut w, p, true, uptime);
                w.finish()
            } else {
                IppWriter::response(req, STATUS_CLIENT_NOT_FOUND).finish()
            }
        }
        OP_CUPS_GET_CLASSES | OP_CUPS_GET_DEVICES => {
            IppWriter::response(req, STATUS_CLIENT_NOT_FOUND).finish()
        }
        OP_GET_PRINTER_ATTRIBUTES => {
            let uri = req.get_str("printer-uri").unwrap_or_default();
            let pid = extract_printer_id_from_uri(&uri, http_path);
            let g = state.lock().unwrap();
            let found = pid
                .as_deref()
                .and_then(|id| g.printers.iter().find(|p| p.id == id))
                .or_else(|| g.printers.first());
            if let Some(p) = found {
                let is_def = g.default_printer.as_deref() == Some(p.id.as_str());
                let mut w = IppWriter::response(req, STATUS_OK);
                write_printer_attrs(&mut w, p, is_def, uptime);
                w.finish()
            } else {
                IppWriter::response(req, STATUS_CLIENT_NOT_FOUND).finish()
            }
        }
        OP_VALIDATE_JOB => IppWriter::response(req, STATUS_OK).finish(),
        OP_CREATE_JOB => {
            let uri = req.get_str("printer-uri").unwrap_or_default();
            let pid = extract_printer_id_from_uri(&uri, http_path);
            let title = req.get_str("job-name").unwrap_or_else(|| "Untitled Document".into());
            let user = req
                .get_str("requesting-user-name")
                .unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| "user".into()));
            let copies = req.get_i32("copies").unwrap_or(1).clamp(1, 99) as u32;
            let media = req.get_str("media");
            let sides = req.get_str("sides");

            let mut g = state.lock().unwrap();
            let Some(printer_id) = pid
                .and_then(|id| g.printers.iter().find(|p| p.id == id).map(|p| p.id.clone()))
                .or_else(|| g.default_printer.clone())
                .or_else(|| g.printers.first().map(|p| p.id.clone()))
            else {
                return IppWriter::response(req, STATUS_CLIENT_NOT_FOUND).finish();
            };

            let job = g.create_pending_job(&printer_id, &title, &user, copies, media, sides);
            let mut w = IppWriter::response(req, STATUS_OK);
            write_job_attrs(&mut w, &job);
            w.finish()
        }
        OP_SEND_DOCUMENT => {
            let job_id = req.get_i32("job-id").unwrap_or(0) as u32;
            let doc_fmt = req
                .get_str("document-format")
                .unwrap_or_else(|| "application/pdf".into());
            let job_opt = {
                let mut g = state.lock().unwrap();
                g.attach_document_and_queue(job_id, &doc_fmt, req.document.clone())
            };
            if let Some(job) = job_opt {
                crate::spawn_job_worker(Arc::clone(state), job.id);
                let mut w = IppWriter::response(req, STATUS_OK);
                write_job_attrs(&mut w, &job);
                w.finish()
            } else {
                IppWriter::response(req, STATUS_CLIENT_NOT_FOUND).finish()
            }
        }
        OP_PRINT_JOB => {
            let uri = req.get_str("printer-uri").unwrap_or_default();
            let pid = extract_printer_id_from_uri(&uri, http_path);
            let title = req.get_str("job-name").unwrap_or_else(|| "Untitled Document".into());
            let user = req
                .get_str("requesting-user-name")
                .unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| "user".into()));
            let copies = req.get_i32("copies").unwrap_or(1).clamp(1, 99) as u32;
            let media = req.get_str("media");
            let sides = req.get_str("sides");
            let doc_fmt = req
                .get_str("document-format")
                .unwrap_or_else(|| "application/pdf".into());

            let job_opt = {
                let mut g = state.lock().unwrap();
                let printer_id = pid
                    .and_then(|id| g.printers.iter().find(|p| p.id == id).map(|p| p.id.clone()))
                    .or_else(|| g.default_printer.clone())
                    .or_else(|| g.printers.first().map(|p| p.id.clone()));
                printer_id.and_then(|id| {
                    let j = g.create_pending_job(&id, &title, &user, copies, media, sides);
                    g.attach_document_and_queue(j.id, &doc_fmt, req.document.clone())
                })
            };
            if let Some(job) = job_opt {
                crate::spawn_job_worker(Arc::clone(state), job.id);
                let mut w = IppWriter::response(req, STATUS_OK);
                write_job_attrs(&mut w, &job);
                w.finish()
            } else {
                IppWriter::response(req, STATUS_CLIENT_NOT_FOUND).finish()
            }
        }
        OP_GET_JOBS => {
            let which = req.get_str("which-jobs").unwrap_or_else(|| "not-completed".into());
            let uri = req.get_str("printer-uri").unwrap_or_default();
            let pid = extract_printer_id_from_uri(&uri, http_path);
            let g = state.lock().unwrap();
            let mut w = IppWriter::response(req, STATUS_OK);
            for j in &g.jobs {
                if let Some(ref filter) = pid {
                    if &j.printer_id != filter {
                        continue;
                    }
                }
                let active = matches!(j.state, JobState::Pending | JobState::Processing);
                if which == "not-completed" && !active {
                    continue;
                }
                if which == "completed" && active {
                    continue;
                }
                write_job_attrs(&mut w, j);
            }
            w.finish()
        }
        OP_GET_JOB_ATTRIBUTES => {
            let job_id = req.get_i32("job-id").unwrap_or(0) as u32;
            let g = state.lock().unwrap();
            if let Some(j) = g.jobs.iter().find(|x| x.id == job_id) {
                let mut w = IppWriter::response(req, STATUS_OK);
                write_job_attrs(&mut w, j);
                w.finish()
            } else {
                IppWriter::response(req, STATUS_CLIENT_NOT_FOUND).finish()
            }
        }
        OP_CANCEL_JOB => {
            let job_id = req.get_i32("job-id").unwrap_or(0) as u32;
            let ok = {
                let mut g = state.lock().unwrap();
                g.cancel_job(job_id)
            };
            let st = if ok { STATUS_OK } else { STATUS_CLIENT_NOT_FOUND };
            IppWriter::response(req, st).finish()
        }
        _ => IppWriter::response(req, STATUS_SERVER_OP_NOT_SUPPORTED).finish(),
    }
}

fn read_exact_or_eof(stream: &mut UnixStream, buf: &mut Vec<u8>, need: usize) -> std::io::Result<()> {
    let mut tmp = [0u8; 8192];
    while buf.len() < need {
        let want = (need - buf.len()).min(tmp.len());
        let n = stream.read(&mut tmp[..want])?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    Ok(())
}

fn read_chunked_stream(stream: &mut UnixStream, initial: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut raw = initial.to_vec();
    let mut tmp = [0u8; 8192];
    loop {
        // Check if we already have the terminating 0\r\n\r\n chunk
        let mut i = 0usize;
        let mut complete = false;
        while i < raw.len() {
            let Some(crlf) = raw[i..].windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let line = String::from_utf8_lossy(&raw[i..i + crlf]);
            let sz_hex = line.split(';').next().unwrap_or("").trim();
            let Ok(sz) = usize::from_str_radix(sz_hex, 16) else {
                break;
            };
            i += crlf + 2;
            if sz == 0 {
                if i + 2 <= raw.len() {
                    complete = true;
                }
                break;
            }
            if i + sz + 2 > raw.len() {
                break;
            }
            i += sz + 2;
        }
        if complete {
            break;
        }
        let n = stream.read(&mut tmp)?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&tmp[..n]);
        if raw.len() > 128 * 1024 * 1024 {
            break;
        }
    }
    Ok(decode_chunked(&raw))
}

fn write_http_response(
    stream: &mut UnixStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    keep_alive: bool,
) -> std::io::Result<()> {
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: {conn}\r\nServer: CUPS/2.4 FerritePrint/1.0\r\n\r\n",
        body.len()
    );
    stream.write_all(hdr.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn handle_client(mut stream: UnixStream, state: Arc<Mutex<AppState>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));

    let mut leftover: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 8192];

    loop {
        // Read until end of HTTP headers
        let hdr_end = loop {
            if let Some(pos) = leftover.windows(4).position(|w| w == b"\r\n\r\n") {
                break Some(pos);
            }
            match stream.read(&mut tmp) {
                Ok(0) => break None,
                Ok(n) => {
                    leftover.extend_from_slice(&tmp[..n]);
                    if leftover.len() > 65_536 {
                        break None;
                    }
                }
                Err(_) => break None,
            }
        };
        let Some(pos) = hdr_end else { break };

        let head = String::from_utf8_lossy(&leftover[..pos]).to_string();
        let rest = leftover[pos + 4..].to_vec();
        leftover.clear();

        let mut lines = head.lines();
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("/");

        let mut content_len: Option<usize> = None;
        let mut is_chunked = false;
        let mut expect_100 = false;
        let mut keep_alive = true;

        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let vl = v.trim().to_ascii_lowercase();
                match kl.as_str() {
                    "content-length" => content_len = vl.parse().ok(),
                    "transfer-encoding" if vl.contains("chunked") => is_chunked = true,
                    "expect" if vl.contains("100-continue") => expect_100 = true,
                    "connection" if vl.contains("close") => keep_alive = false,
                    _ => {}
                }
            }
        }

        if expect_100 {
            if stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").is_err() {
                break;
            }
            let _ = stream.flush();
        }

        let body = if is_chunked {
            match read_chunked_stream(&mut stream, &rest) {
                Ok(b) => b,
                Err(_) => break,
            }
        } else if let Some(cl) = content_len {
            let mut b = rest;
            if b.len() < cl {
                if read_exact_or_eof(&mut stream, &mut b, cl).is_err() {
                    break;
                }
            }
            if b.len() > cl {
                leftover = b.split_off(cl);
            }
            b
        } else {
            leftover = rest;
            Vec::new()
        };

        let write_res = if method == "GET" && path.ends_with(".ppd") {
            let pid = extract_printer_id_from_uri("", path)
                .map(|s| s.trim_end_matches(".ppd").to_string());
            let ppd_opt = {
                let g = state.lock().unwrap();
                pid.as_deref()
                    .and_then(|id| g.printers.iter().find(|p| p.id == id))
                    .or_else(|| g.printers.first())
                    .map(generate_ppd)
            };
            if let Some(ppd) = ppd_opt {
                write_http_response(
                    &mut stream,
                    "200 OK",
                    "application/vnd.cups-ppd",
                    ppd.as_bytes(),
                    keep_alive,
                )
            } else {
                write_http_response(&mut stream, "404 Not Found", "text/plain", b"Not Found", keep_alive)
            }
        } else if method == "POST" {
            let resp_bytes = match IppMessage::parse(&body) {
                Ok(req) => handle_ipp(&state, path, &req),
                Err(_) => IppWriter::new(1, 1, STATUS_CLIENT_BAD_REQUEST, 0).finish(),
            };
            write_http_response(&mut stream, "200 OK", "application/ipp", &resp_bytes, keep_alive)
        } else {
            write_http_response(&mut stream, "200 OK", "text/plain", b"Ferrite Print Daemon\n", keep_alive)
        };

        if write_res.is_err() || !keep_alive {
            break;
        }
    }
}

pub fn spawn_unix_cups_listener(sock_path: String, state: Arc<Mutex<AppState>>) -> Result<(), String> {
    if let Some(parent) = std::path::Path::new(&sock_path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)
        .map_err(|e| format!("bind CUPS socket {sock_path}: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o666));
    }
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let st = Arc::clone(&state);
            thread::spawn(move || handle_client(conn, st));
        }
    });
    Ok(())
}
