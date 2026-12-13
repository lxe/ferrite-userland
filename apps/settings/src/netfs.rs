//! Zero-dependency client for the `ferrite-netfs` daemon Unix JSON-RPC socket.

use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct DiscoveredHost {
    pub name: String,
    pub hostname: String,
    pub address: String,
    pub port: u16,
    pub protocols: Vec<String>,
    pub source: String,
}

#[derive(Clone, Debug, Default)]
pub struct ShareInfo {
    pub name: String,
    pub comment: String,
}

#[derive(Clone, Debug, Default)]
pub struct SharesResult {
    pub host: String,
    pub dialect: String,
    pub encrypted: bool,
    pub shares: Vec<ShareInfo>,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct MountEntry {
    pub id: String,
    pub label: String,
    pub host: String,
    pub port: u16,
    pub share: String,
    pub mount_point: String,
    pub mounted: bool,
    pub auto_mount: bool,
    pub saved: bool,
    pub dialect: String,
    pub encrypted: bool,
    pub guest: bool,
    pub username: String,
    pub error: Option<String>,
}

unsafe extern "C" {
    fn geteuid() -> u32;
}

fn socket_path() -> PathBuf {
    if let Ok(rt) = env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return PathBuf::from(rt).join("ferrite-netfs.sock");
        }
    }
    let uid = unsafe { geteuid() };
    PathBuf::from(format!("/run/user/{uid}/ferrite-netfs.sock"))
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn rpc_call(payload_json: &str, timeout_secs: u64) -> Result<JsonVal, String> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path).map_err(|_| {
        "Network file service (ferrite-netfs) is not running".to_string()
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(timeout_secs)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(payload_json.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("RPC write failed: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("RPC read failed: {e}"))?;
    let val = parse_json(line.trim()).ok_or_else(|| "Invalid response from ferrite-netfs".to_string())?;
    if val.str_field("status") == Some("error") {
        return Err(val
            .str_field("message")
            .unwrap_or("Unknown error")
            .to_string());
    }
    Ok(val)
}

pub fn discover(refresh: bool) -> Result<Vec<DiscoveredHost>, String> {
    let req = format!(
        "{{\"op\":\"discover\",\"refresh\":{}}}",
        if refresh { "true" } else { "false" }
    );
    let val = rpc_call(&req, 8)?;
    let mut hosts = Vec::new();
    if let Some(arr) = val.arr_field("hosts") {
        for item in arr {
            let addrs: Vec<String> = item
                .arr_field("addresses")
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let protocols: Vec<String> = item
                .arr_field("protocols")
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            hosts.push(DiscoveredHost {
                name: item.str_field("name").unwrap_or("").to_string(),
                hostname: item.str_field("hostname").unwrap_or("").to_string(),
                address: addrs.into_iter().next().unwrap_or_default(),
                port: item.u64_field("port").unwrap_or(445) as u16,
                protocols,
                source: item.str_field("source").unwrap_or("mdns").to_string(),
            });
        }
    }
    Ok(hosts)
}

pub fn list_mounts() -> Result<Vec<MountEntry>, String> {
    let val = rpc_call("{\"op\":\"list_mounts\"}", 5)?;
    let mut mounts = Vec::new();
    if let Some(arr) = val.arr_field("mounts") {
        for item in arr {
            mounts.push(parse_mount_entry(item));
        }
    }
    Ok(mounts)
}

pub fn list_shares(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    guest: bool,
) -> Result<SharesResult, String> {
    let req = format!(
        "{{\"op\":\"list_shares\",\"host\":{},\"port\":{},\"username\":{},\"password\":{},\"domain\":\"\",\"guest\":{}}}",
        json_escape(host),
        if port == 0 { 445 } else { port },
        json_escape(username),
        json_escape(password),
        if guest { "true" } else { "false" }
    );
    let val = rpc_call(&req, 15)?;
    let mut shares = Vec::new();
    if let Some(arr) = val.arr_field("shares") {
        for item in arr {
            shares.push(ShareInfo {
                name: item.str_field("name").unwrap_or("").to_string(),
                comment: item.str_field("comment").unwrap_or("").to_string(),
            });
        }
    }
    Ok(SharesResult {
        host: val.str_field("host").unwrap_or(host).to_string(),
        dialect: val.str_field("dialect").unwrap_or("SMB 3.x").to_string(),
        encrypted: val.bool_field("encrypted").unwrap_or(false),
        shares,
    })
}

pub fn mount_share(
    host: &str,
    port: u16,
    share: &str,
    username: &str,
    password: &str,
    guest: bool,
    save: bool,
    auto_mount: bool,
) -> Result<MountEntry, String> {
    let req = format!(
        "{{\"op\":\"mount\",\"host\":{},\"port\":{},\"share\":{},\"label\":\"\",\"username\":{},\"password\":{},\"domain\":\"\",\"guest\":{},\"save\":{},\"auto_mount\":{}}}",
        json_escape(host),
        if port == 0 { 445 } else { port },
        json_escape(share),
        json_escape(username),
        json_escape(password),
        if guest { "true" } else { "false" },
        if save { "true" } else { "false" },
        if auto_mount { "true" } else { "false" }
    );
    let val = rpc_call(&req, 20)?;
    if let Some(m) = val.obj_field("mount") {
        Ok(parse_mount_entry(m))
    } else {
        Err("Mount succeeded but response was malformed".into())
    }
}

pub fn unmount_share(target: &str) -> Result<String, String> {
    let req = format!("{{\"op\":\"unmount\",\"target\":{}}}", json_escape(target));
    let val = rpc_call(&req, 10)?;
    Ok(val.str_field("message").unwrap_or("Unmounted").to_string())
}

pub fn forget_share(id: &str) -> Result<String, String> {
    let req = format!("{{\"op\":\"forget\",\"id\":{}}}", json_escape(id));
    let val = rpc_call(&req, 10)?;
    Ok(val.str_field("message").unwrap_or("Removed").to_string())
}

pub fn set_auto_mount(id: &str, auto_mount: bool) -> Result<(), String> {
    let req = format!(
        "{{\"op\":\"set_auto_mount\",\"id\":{},\"auto_mount\":{}}}",
        json_escape(id),
        if auto_mount { "true" } else { "false" }
    );
    let _ = rpc_call(&req, 5)?;
    Ok(())
}

fn parse_mount_entry(item: &JsonVal) -> MountEntry {
    MountEntry {
        id: item.str_field("id").unwrap_or("").to_string(),
        label: item.str_field("label").unwrap_or("").to_string(),
        host: item.str_field("host").unwrap_or("").to_string(),
        port: item.u64_field("port").unwrap_or(445) as u16,
        share: item.str_field("share").unwrap_or("").to_string(),
        mount_point: item.str_field("mount_point").unwrap_or("").to_string(),
        mounted: item.bool_field("mounted").unwrap_or(false),
        auto_mount: item.bool_field("auto_mount").unwrap_or(false),
        saved: item.bool_field("saved").unwrap_or(false),
        dialect: item.str_field("dialect").unwrap_or("").to_string(),
        encrypted: item.bool_field("encrypted").unwrap_or(false),
        guest: item.bool_field("guest").unwrap_or(true),
        username: item.str_field("username").unwrap_or("").to_string(),
        error: item.str_field("error").map(|s| s.to_string()),
    }
}

// ---- Minimal strict JSON parser (zero external crate deps) ----

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn str_field(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }

    fn bool_field(&self, key: &str) -> Option<bool> {
        match self.get(key) {
            Some(JsonVal::Bool(b)) => Some(*b),
            _ => None,
        }
    }

    fn u64_field(&self, key: &str) -> Option<u64> {
        match self.get(key) {
            Some(JsonVal::Num(n)) if *n >= 0.0 => Some(*n as u64),
            _ => None,
        }
    }

    fn arr_field(&self, key: &str) -> Option<&[JsonVal]> {
        match self.get(key) {
            Some(JsonVal::Arr(a)) => Some(a.as_slice()),
            _ => None,
        }
    }

    fn obj_field(&self, key: &str) -> Option<&JsonVal> {
        match self.get(key) {
            Some(v @ JsonVal::Obj(_)) => Some(v),
            _ => None,
        }
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\n' | b'\r' | b'\t') {
            self.i += 1;
        }
    }

    fn parse_val(&mut self) -> Option<JsonVal> {
        self.skip_ws();
        let &ch = self.b.get(self.i)?;
        match ch {
            b'"' => self.parse_str().map(JsonVal::Str),
            b'{' => self.parse_obj(),
            b'[' => self.parse_arr(),
            b't' if self.b[self.i..].starts_with(b"true") => {
                self.i += 4;
                Some(JsonVal::Bool(true))
            }
            b'f' if self.b[self.i..].starts_with(b"false") => {
                self.i += 5;
                Some(JsonVal::Bool(false))
            }
            b'n' if self.b[self.i..].starts_with(b"null") => {
                self.i += 4;
                Some(JsonVal::Null)
            }
            b'-' | b'0'..=b'9' => self.parse_num(),
            _ => None,
        }
    }

    fn parse_str(&mut self) -> Option<String> {
        if *self.b.get(self.i)? != b'"' {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.b.len() {
            let c = self.b[self.i];
            self.i += 1;
            if c == b'"' {
                return Some(out);
            }
            if c == b'\\' {
                let esc = *self.b.get(self.i)?;
                self.i += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'u' => {
                        let hex = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
                        self.i += 4;
                        if let Ok(code) = u32::from_str_radix(hex, 16) {
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            }
                        }
                    }
                    other => out.push(other as char),
                }
            } else {
                // Handle UTF-8 slices directly
                let start = self.i - 1;
                while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                    self.i += 1;
                }
                out.push_str(std::str::from_utf8(&self.b[start..self.i]).ok()?);
            }
        }
        None
    }

    fn parse_num(&mut self) -> Option<JsonVal> {
        let start = self.i;
        while self.i < self.b.len()
            && matches!(self.b[self.i], b'-' | b'+' | b'0'..=b'9' | b'.' | b'e' | b'E')
        {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        s.parse::<f64>().ok().map(JsonVal::Num)
    }

    fn parse_arr(&mut self) -> Option<JsonVal> {
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if *self.b.get(self.i)? == b']' {
                self.i += 1;
                return Some(JsonVal::Arr(items));
            }
            items.push(self.parse_val()?);
            self.skip_ws();
            match *self.b.get(self.i)? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(JsonVal::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_obj(&mut self) -> Option<JsonVal> {
        self.i += 1;
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            if *self.b.get(self.i)? == b'}' {
                self.i += 1;
                return Some(JsonVal::Obj(entries));
            }
            let key = self.parse_str()?;
            self.skip_ws();
            if *self.b.get(self.i)? != b':' {
                return None;
            }
            self.i += 1;
            let val = self.parse_val()?;
            entries.push((key, val));
            self.skip_ws();
            match *self.b.get(self.i)? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(JsonVal::Obj(entries));
                }
                _ => return None,
            }
        }
    }
}

fn parse_json(s: &str) -> Option<JsonVal> {
    let mut p = Parser {
        b: s.as_bytes(),
        i: 0,
    };
    p.parse_val()
}
