//! Native VESA DDC/CI (MCCS) monitor hardware control directly over `/dev/i2c-*`.
//!
//! Works with Ferrite OS's native NVIDIA OpenRM `/dev/i2c-N` bridge as well as
//! standard Linux `i2c-dev` buses — zero external `ddcutil` dependency required.

use std::ffi::{c_int, c_ulong};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use std::thread;
use std::time::Duration;

const I2C_SLAVE_FORCE: c_ulong = 0x0706;
const DDC_ADDR: u8 = 0x37;
const HOST_ADDR_WRITE: u8 = 0x6E; // 0x37 << 1
const HOST_SRC_ADDR: u8 = 0x51;
const REPLY_XOR_INIT: u8 = 0x50;

pub const VCP_BRIGHTNESS: u8 = 0x10;
pub const VCP_CONTRAST: u8 = 0x12;
pub const VCP_COLOR_PRESET: u8 = 0x14;
pub const VCP_INPUT_SOURCE: u8 = 0x60;
pub const VCP_AUDIO_VOLUME: u8 = 0x62;
pub const VCP_SHARPNESS: u8 = 0x87;

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

#[derive(Clone, Copy, Debug)]
pub struct VcpValue {
    pub current: u16,
    pub max: u16,
}

#[derive(Clone, Debug, Default)]
pub struct DdcMonitor {
    pub bus_path: String,
    pub bus_name: String,
    pub brightness: Option<VcpValue>,
    pub contrast: Option<VcpValue>,
    pub sharpness: Option<VcpValue>,
    pub volume: Option<VcpValue>,
    pub color_preset: Option<VcpValue>,
    pub input_source: Option<VcpValue>,
}

fn open_ddc_bus(path: &str) -> Result<File, String> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("open {path}: {e}"))?;
    let rc = unsafe { ioctl(f.as_raw_fd(), I2C_SLAVE_FORCE, DDC_ADDR as c_ulong) };
    if rc < 0 {
        return Err(format!("I2C_SLAVE_FORCE 0x37 failed on {path}"));
    }
    Ok(f)
}

fn build_ddc_packet(payload: &[u8]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(payload.len() + 3);
    pkt.push(HOST_SRC_ADDR);
    pkt.push(0x80 | (payload.len() as u8));
    pkt.extend_from_slice(payload);
    let mut cksum = HOST_ADDR_WRITE;
    for &b in &pkt {
        cksum ^= b;
    }
    pkt.push(cksum);
    pkt
}

fn ddc_lock_path() -> String {
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return format!("{rt}/ferrite-ddc.lock");
        }
    }
    "/tmp/ferrite-ddc.lock".into()
}

struct DdcBusLock {
    _file: File,
}

/// Cross-process exclusive `flock` serializing all `/dev/i2c-*` DDC/CI transactions
/// across `ferrite-bar`, `--ddc-bump`, brightness popover, and Settings.
fn acquire_ddc_lock() -> Option<DdcBusLock> {
    const LOCK_EX: i32 = 2;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(ddc_lock_path())
        .ok()?;
    let _ = unsafe { flock(f.as_raw_fd(), LOCK_EX) };
    Some(DdcBusLock { _file: f })
}

fn get_vcp_unlocked(bus_path: &str, vcp: u8) -> Result<VcpValue, String> {
    let mut f = open_ddc_bus(bus_path)?;
    let pkt = build_ddc_packet(&[0x01, vcp]);
    let mut last_err = String::from("no response");
    for _attempt in 0..3 {
        if let Err(e) = f.write_all(&pkt) {
            last_err = format!("write: {e}");
            thread::sleep(Duration::from_millis(45));
            continue;
        }
        thread::sleep(Duration::from_millis(45));
        let mut resp = [0u8; 12];
        match f.read(&mut resp) {
            Ok(n) if n >= 11 => {
                // Standard DDC/CI VCP Feature Reply:
                // [0]=0x6E, [1]=0x88 (len=8), [2]=0x02 (reply), [3]=result (0=OK),
                // [4]=vcp, [5]=type, [6]=mh, [7]=ml, [8]=sh, [9]=sl, [10]=checksum
                if resp[0] == HOST_ADDR_WRITE && resp[2] == 0x02 && resp[4] == vcp {
                    let mut cksum = REPLY_XOR_INIT;
                    for &b in &resp[..10] {
                        cksum ^= b;
                    }
                    if cksum == resp[10] && resp[3] == 0x00 {
                        let max = u16::from_be_bytes([resp[6], resp[7]]);
                        let current = u16::from_be_bytes([resp[8], resp[9]]);
                        if max > 0 {
                            return Ok(VcpValue { current, max });
                        }
                        last_err = "unsupported VCP (max=0)".into();
                    } else if resp[3] != 0x00 {
                        return Err(format!("VCP 0x{vcp:02x} unsupported (rc={})", resp[3]));
                    } else {
                        last_err = "checksum mismatch".into();
                    }
                } else {
                    last_err = format!("unexpected reply {:02x} {:02x} {:02x}", resp[0], resp[2], resp[4]);
                }
            }
            Ok(n) => last_err = format!("short read ({n} bytes)"),
            Err(e) => last_err = format!("read: {e}"),
        }
        thread::sleep(Duration::from_millis(40));
    }
    Err(last_err)
}

#[allow(dead_code)]
pub fn get_vcp(bus_path: &str, vcp: u8) -> Result<VcpValue, String> {
    let _lk = acquire_ddc_lock();
    get_vcp_unlocked(bus_path, vcp)
}

pub fn set_vcp(bus_path: &str, vcp: u8, value: u16) -> Result<(), String> {
    let _lk = acquire_ddc_lock();
    let mut f = open_ddc_bus(bus_path)?;
    let [hi, lo] = value.to_be_bytes();
    let pkt = build_ddc_packet(&[0x03, vcp, hi, lo]);
    let mut last_err = String::from("write failed");
    for _attempt in 0..2 {
        match f.write_all(&pkt) {
            Ok(()) => {
                thread::sleep(Duration::from_millis(45));
                return Ok(());
            }
            Err(e) => {
                last_err = format!("write: {e}");
                thread::sleep(Duration::from_millis(45));
            }
        }
    }
    Err(last_err)
}

/// Scan `/dev/i2c-*` buses and return the first monitor responding to DDC/CI.
/// Probes the cached bus first so warm lookups take ~90 ms instead of scanning every bus.
pub fn probe_primary_monitor() -> Option<DdcMonitor> {
    let _lk = acquire_ddc_lock();
    let rd = fs::read_dir("/dev").ok()?;
    let mut buses: Vec<(u32, String)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if let Some(num_s) = name.strip_prefix("i2c-") {
            if let Ok(n) = num_s.parse::<u32>() {
                buses.push((n, format!("/dev/{name}")));
            }
        }
    }
    buses.sort_by_key(|(n, _)| *n);
    if let Some((cached_bus, _, _, _)) = read_state_cache() {
        if let Some(pos) = buses.iter().position(|(_, p)| p == &cached_bus) {
            let item = buses.remove(pos);
            buses.insert(0, item);
        }
    }

    for (idx, bus_path) in buses {
        let bus_name = fs::read_to_string(format!("/sys/bus/i2c/devices/i2c-{idx}/name"))
            .unwrap_or_else(|_| format!("i2c-{idx}"))
            .trim()
            .to_string();
        let brightness = get_vcp_unlocked(&bus_path, VCP_BRIGHTNESS).ok();
        let contrast = if brightness.is_some() {
            get_vcp_unlocked(&bus_path, VCP_CONTRAST).ok()
        } else {
            None
        };
        if brightness.is_some() || contrast.is_some() {
            let sharpness = get_vcp_unlocked(&bus_path, VCP_SHARPNESS).ok();
            let volume = get_vcp_unlocked(&bus_path, VCP_AUDIO_VOLUME).ok();
            let color_preset = get_vcp_unlocked(&bus_path, VCP_COLOR_PRESET).ok();
            let input_source = get_vcp_unlocked(&bus_path, VCP_INPUT_SOURCE).ok();
            if let Some(b) = brightness {
                write_state_cache(&bus_path, &bus_name, b.current, b.max);
            }
            return Some(DdcMonitor {
                bus_path,
                bus_name,
                brightness,
                contrast,
                sharpness,
                volume,
                color_preset,
                input_source,
            });
        }
    }
    None
}

pub fn state_cache_path() -> String {
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return format!("{rt}/ferrite-ddc.state");
        }
    }
    "/tmp/ferrite-ddc.state".into()
}

pub fn write_state_cache(bus_path: &str, bus_name: &str, current: u16, max: u16) {
    let pct = if max > 0 {
        ((current as u32 * 100 + (max as u32 / 2)) / max as u32).min(100)
    } else {
        0
    };
    let path = state_cache_path();
    let tmp = format!("{path}.tmp");
    let body = format!("pct={pct}\ncurrent={current}\nmax={max}\nbus={bus_path}\nname={bus_name}\n");
    if fs::write(&tmp, body).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

pub fn read_state_cache() -> Option<(String, String, u16, u16)> {
    let text = fs::read_to_string(state_cache_path()).ok()?;
    let mut bus = String::new();
    let mut name = String::new();
    let mut current: Option<u16> = None;
    let mut max: Option<u16> = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("bus=") {
            bus = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("name=") {
            name = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("current=") {
            current = v.trim().parse().ok();
        } else if let Some(v) = line.strip_prefix("max=") {
            max = v.trim().parse().ok();
        }
    }
    if !bus.is_empty() {
        Some((bus, name, current?, max?))
    } else {
        None
    }
}

/// Adjust monitor DDC/CI brightness by `delta_pct` (-100..+100) and update the runtime cache.
pub fn bump_brightness(delta_pct: i32) -> Result<u16, String> {
    let (bus, name, cur, max) = if let Some(c) = read_state_cache() {
        c
    } else if let Some(mon) = probe_primary_monitor() {
        let b = mon.brightness.ok_or_else(|| "monitor has no brightness VCP".to_string())?;
        (mon.bus_path, mon.bus_name, b.current, b.max)
    } else {
        return Err("no DDC/CI monitor detected".into());
    };
    let max_i = max.max(1) as i32;
    let cur_pct = ((cur as i32 * 100 + max_i / 2) / max_i).clamp(0, 100);
    let new_pct = (cur_pct + delta_pct).clamp(0, 100);
    let new_val = ((new_pct * max_i + 50) / 100).clamp(0, max_i) as u16;
    set_vcp(&bus, VCP_BRIGHTNESS, new_val)?;
    write_state_cache(&bus, &name, new_val, max);
    Ok(new_pct as u16)
}

/// Set monitor DDC/CI brightness to an absolute percentage (0..=100) and update the runtime cache.
pub fn set_brightness_pct(pct: u16) -> Result<u16, String> {
    let (bus, name, _cur, max) = if let Some(c) = read_state_cache() {
        c
    } else if let Some(mon) = probe_primary_monitor() {
        let b = mon.brightness.ok_or_else(|| "monitor has no brightness VCP".to_string())?;
        (mon.bus_path, mon.bus_name, b.current, b.max)
    } else {
        return Err("no DDC/CI monitor detected".into());
    };
    let max_i = max.max(1) as i32;
    let clamped = (pct as i32).clamp(0, 100);
    let new_val = ((clamped * max_i + 50) / 100).clamp(0, max_i) as u16;
    set_vcp(&bus, VCP_BRIGHTNESS, new_val)?;
    write_state_cache(&bus, &name, new_val, max);
    Ok(clamped as u16)
}

pub fn color_preset_choices() -> &'static [(u16, &'static str)] {
    &[
        (0x01, "sRGB"),
        (0x04, "5000K (Warm)"),
        (0x05, "6500K (Neutral)"),
        (0x06, "7500K (Cool)"),
        (0x08, "9300K (Crisp)"),
        (0x0B, "User 1"),
    ]
}

pub fn input_source_choices() -> &'static [(u16, &'static str)] {
    &[
        (0x0F, "DisplayPort 1"),
        (0x10, "DisplayPort 2"),
        (0x11, "HDMI 1"),
        (0x12, "HDMI 2"),
        (0x1B, "USB-C"),
    ]
}
