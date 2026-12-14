//! Minimal, complete RFC 8010 / IPP 1.1 & 2.0 binary protocol codec + HTTP IPP client.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

// Delimiter tags
pub const TAG_OPERATION: u8 = 0x01;
pub const TAG_JOB: u8 = 0x02;
pub const TAG_END: u8 = 0x03;
pub const TAG_PRINTER: u8 = 0x04;
pub const TAG_UNSUPPORTED: u8 = 0x05;

// Value tags
pub const TAG_INTEGER: u8 = 0x21;
pub const TAG_BOOLEAN: u8 = 0x22;
pub const TAG_ENUM: u8 = 0x23;
pub const TAG_OCTET_STRING: u8 = 0x30;
pub const TAG_RESOLUTION: u8 = 0x32;
pub const TAG_RANGE: u8 = 0x33;
pub const TAG_BEG_COLLECTION: u8 = 0x34;
pub const TAG_TEXT_LANG: u8 = 0x35;
pub const TAG_NAME_LANG: u8 = 0x36;
pub const TAG_END_COLLECTION: u8 = 0x37;
pub const TAG_TEXT: u8 = 0x41;
pub const TAG_NAME: u8 = 0x42;
pub const TAG_KEYWORD: u8 = 0x44;
pub const TAG_URI: u8 = 0x45;
pub const TAG_CHARSET: u8 = 0x47;
pub const TAG_LANGUAGE: u8 = 0x48;
pub const TAG_MIME: u8 = 0x49;
pub const TAG_MEMBER_NAME: u8 = 0x4a;

// IPP Operations
pub const OP_PRINT_JOB: u16 = 0x0002;
pub const OP_VALIDATE_JOB: u16 = 0x0004;
pub const OP_CREATE_JOB: u16 = 0x0005;
pub const OP_SEND_DOCUMENT: u16 = 0x0006;
pub const OP_CANCEL_JOB: u16 = 0x0008;
pub const OP_GET_JOB_ATTRIBUTES: u16 = 0x0009;
pub const OP_GET_JOBS: u16 = 0x000a;
pub const OP_GET_PRINTER_ATTRIBUTES: u16 = 0x000b;
pub const OP_CUPS_GET_DEFAULT: u16 = 0x4001;
pub const OP_CUPS_GET_PRINTERS: u16 = 0x4002;
pub const OP_CUPS_GET_CLASSES: u16 = 0x4005;
pub const OP_CUPS_GET_DEVICES: u16 = 0x400b;

// IPP Status codes
pub const STATUS_OK: u16 = 0x0000;
pub const STATUS_CLIENT_BAD_REQUEST: u16 = 0x0400;
pub const STATUS_CLIENT_NOT_FOUND: u16 = 0x0406;
pub const STATUS_SERVER_OP_NOT_SUPPORTED: u16 = 0x0501;

#[derive(Clone, Debug)]
pub struct IppAttr {
    pub group: u8,
    pub tag: u8,
    pub name: String,
    pub raw: Vec<u8>,
}

impl IppAttr {
    pub fn as_str(&self) -> String {
        String::from_utf8_lossy(&self.raw).to_string()
    }
    pub fn as_i32(&self) -> Option<i32> {
        if self.raw.len() == 4 {
            Some(i32::from_be_bytes([self.raw[0], self.raw[1], self.raw[2], self.raw[3]]))
        } else {
            None
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        self.raw.first().map(|&b| b != 0)
    }
}

#[derive(Clone, Debug)]
pub struct IppMessage {
    pub version_major: u8,
    pub version_minor: u8,
    pub code: u16, // op_id in request, status_code in response
    pub request_id: u32,
    pub attrs: Vec<IppAttr>,
    pub document: Vec<u8>,
}

impl IppMessage {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() < 9 {
            return Err("IPP packet too short".into());
        }
        let version_major = data[0];
        let version_minor = data[1];
        let code = u16::from_be_bytes([data[2], data[3]]);
        let request_id = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
        let mut i = 8usize;
        let mut group = TAG_OPERATION;
        let mut cur_name = String::new();
        let mut attrs = Vec::new();
        let mut found_end = false;

        while i < data.len() {
            let tag = data[i];
            i += 1;
            if tag == TAG_END {
                found_end = true;
                break;
            }
            if tag < 0x10 {
                group = tag;
                cur_name.clear();
                continue;
            }
            if i + 2 > data.len() {
                break;
            }
            let nlen = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
            i += 2;
            if i + nlen + 2 > data.len() {
                break;
            }
            let name_bytes = &data[i..i + nlen];
            i += nlen;
            if !name_bytes.is_empty() {
                cur_name = String::from_utf8_lossy(name_bytes).to_string();
            }
            let vlen = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
            i += 2;
            if i + vlen > data.len() {
                break;
            }
            let raw = data[i..i + vlen].to_vec();
            i += vlen;
            attrs.push(IppAttr {
                group,
                tag,
                name: cur_name.clone(),
                raw,
            });
        }

        let document = if found_end && i < data.len() {
            data[i..].to_vec()
        } else {
            Vec::new()
        };

        Ok(Self {
            version_major,
            version_minor,
            code,
            request_id,
            attrs,
            document,
        })
    }

    pub fn get_str(&self, name: &str) -> Option<String> {
        self.attrs.iter().find(|a| a.name == name).map(|a| a.as_str())
    }

    pub fn get_all_str(&self, name: &str) -> Vec<String> {
        self.attrs.iter().filter(|a| a.name == name).map(|a| a.as_str()).collect()
    }

    pub fn get_i32(&self, name: &str) -> Option<i32> {
        self.attrs.iter().find(|a| a.name == name).and_then(|a| a.as_i32())
    }

    pub fn get_bool(&self, name: &str) -> Option<bool> {
        self.attrs.iter().find(|a| a.name == name).and_then(|a| a.as_bool())
    }
}

pub struct IppWriter {
    buf: Vec<u8>,
}

impl IppWriter {
    pub fn new(major: u8, minor: u8, code: u16, request_id: u32) -> Self {
        let mut buf = Vec::with_capacity(512);
        buf.push(major);
        buf.push(minor);
        buf.extend_from_slice(&code.to_be_bytes());
        buf.extend_from_slice(&request_id.to_be_bytes());
        Self { buf }
    }

    pub fn response(req: &IppMessage, status: u16) -> Self {
        let mut w = Self::new(req.version_major.max(1), req.version_minor, status, req.request_id);
        w.group(TAG_OPERATION);
        w.str_attr(TAG_CHARSET, "attributes-charset", "utf-8");
        w.str_attr(TAG_LANGUAGE, "attributes-natural-language", "en-us");
        w
    }

    pub fn group(&mut self, tag: u8) {
        self.buf.push(tag);
    }

    pub fn raw_attr(&mut self, tag: u8, name: &str, val: &[u8]) {
        self.buf.push(tag);
        let nb = name.as_bytes();
        self.buf.extend_from_slice(&(nb.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(nb);
        self.buf.extend_from_slice(&(val.len() as u16).to_be_bytes());
        self.buf.extend_from_slice(val);
    }

    pub fn str_attr(&mut self, tag: u8, name: &str, val: &str) {
        self.raw_attr(tag, name, val.as_bytes());
    }

    pub fn str_list(&mut self, tag: u8, name: &str, vals: &[&str]) {
        for (idx, v) in vals.iter().enumerate() {
            self.str_attr(tag, if idx == 0 { name } else { "" }, v);
        }
    }

    pub fn i32_attr(&mut self, tag: u8, name: &str, val: i32) {
        self.raw_attr(tag, name, &val.to_be_bytes());
    }

    pub fn i32_list(&mut self, tag: u8, name: &str, vals: &[i32]) {
        for (idx, &v) in vals.iter().enumerate() {
            self.i32_attr(tag, if idx == 0 { name } else { "" }, v);
        }
    }

    pub fn bool_attr(&mut self, name: &str, val: bool) {
        self.raw_attr(TAG_BOOLEAN, name, &[if val { 1 } else { 0 }]);
    }

    pub fn range_attr(&mut self, name: &str, lo: i32, hi: i32) {
        let mut b = [0u8; 8];
        b[0..4].copy_from_slice(&lo.to_be_bytes());
        b[4..8].copy_from_slice(&hi.to_be_bytes());
        self.raw_attr(TAG_RANGE, name, &b);
    }

    pub fn resolution_attr(&mut self, name: &str, x_dpi: i32, y_dpi: i32) {
        let mut b = [0u8; 9];
        b[0..4].copy_from_slice(&x_dpi.to_be_bytes());
        b[4..8].copy_from_slice(&y_dpi.to_be_bytes());
        b[8] = 3; // dots per inch
        self.raw_attr(TAG_RESOLUTION, name, &b);
    }

    pub fn resolution_list(&mut self, name: &str, dpis: &[i32]) {
        for (idx, &d) in dpis.iter().enumerate() {
            self.resolution_attr(if idx == 0 { name } else { "" }, d, d);
        }
    }

    pub fn finish(mut self) -> Vec<u8> {
        self.buf.push(TAG_END);
        self.buf
    }

    pub fn finish_with_doc(mut self, doc: &[u8]) -> Vec<u8> {
        self.buf.push(TAG_END);
        self.buf.extend_from_slice(doc);
        self.buf
    }
}

/// Send an HTTP POST `application/ipp` request to `host:port/path` and parse the IPP response.
pub fn http_ipp_post(
    host: &str,
    port: u16,
    path: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<IppMessage, String> {
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .or_else(|_| {
            use std::net::ToSocketAddrs;
            (host, port)
                .to_socket_addrs()
                .map_err(|e| e.to_string())?
                .next()
                .ok_or_else(|| format!("cannot resolve {host}:{port}"))
        })
        .map_err(|e| e.to_string())?;

    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect {host}:{port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let hdr = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(hdr.as_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(body).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err("malformed HTTP response from printer".into());
    };
    let head = String::from_utf8_lossy(&raw[..pos]);
    let status_line = head.lines().next().unwrap_or("");
    if !status_line.contains(" 200 ") && !status_line.contains(" 100 ") {
        return Err(format!("HTTP error: {status_line}"));
    }
    let body_raw = &raw[pos + 4..];
    let decoded = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        decode_chunked(body_raw)
    } else {
        body_raw.to_vec()
    };
    IppMessage::parse(&decoded)
}

pub fn decode_chunked(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < src.len() {
        let Some(crlf) = src[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let sz_line = String::from_utf8_lossy(&src[i..i + crlf]);
        let sz_hex = sz_line.split(';').next().unwrap_or("").trim();
        let Ok(sz) = usize::from_str_radix(sz_hex, 16) else {
            break;
        };
        i += crlf + 2;
        if sz == 0 || i + sz > src.len() {
            break;
        }
        out.extend_from_slice(&src[i..i + sz]);
        i += sz + 2;
    }
    out
}
