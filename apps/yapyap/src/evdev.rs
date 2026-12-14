//! Pure-Rust Linux evdev keyboard chord listener (no external crates).

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_char, c_int, c_short, c_ulong, c_void};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::{AsRawFd, RawFd};
use std::time::{Duration, Instant};

const O_NONBLOCK: c_int = 0x800;
const EV_SYN: u16 = 0x00;
const SYN_DROPPED: u16 = 0x03;
const EV_KEY: u16 = 0x01;
const POLLIN: c_short = 0x0001;
const POLLERR: c_short = 0x0008;
const POLLHUP: c_short = 0x0010;

// Linux ioctl numbers for evdev on x86_64:
// EVIOCGNAME(256) = _IOC(_IOC_READ, 'E', 0x06, 256) = 0x8100_4506
// EVIOCGPHYS(256) = _IOC(_IOC_READ, 'E', 0x07, 256) = 0x8100_4507
// EVIOCGBIT(0, 8) = _IOC(_IOC_READ, 'E', 0x20, 8)   = 0x8008_4520
// EVIOCGBIT(EV_KEY=1, 96) = _IOC(_IOC_READ, 'E', 0x21, 96) = 0x8060_4521
const EVIOCGNAME_256: c_ulong = 0x8100_4506;
const EVIOCGPHYS_256: c_ulong = 0x8100_4507;
const EVIOCGBIT_EV_8: c_ulong = 0x8008_4520;
const EVIOCGBIT_KEY_96: c_ulong = 0x8060_4521;
const EV_REL: usize = 0x02;

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    tv_sec: i64,
    tv_usec: i64,
    type_: u16,
    code: u16,
    value: i32,
}

unsafe extern "C" {
    fn ioctl(fd: c_int, req: c_ulong, ...) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
}

pub fn key_name_to_code(name: &str) -> Option<u16> {
    let n = name.trim().to_ascii_uppercase();
    let k = n.strip_prefix("KEY_").unwrap_or(&n);
    Some(match k {
        "ESC" | "ESCAPE" => 1,
        "1" => 2, "2" => 3, "3" => 4, "4" => 5, "5" => 6,
        "6" => 7, "7" => 8, "8" => 9, "9" => 10, "0" => 11,
        "MINUS" => 12, "EQUAL" => 13, "BACKSPACE" => 14, "TAB" => 15,
        "Q" => 16, "W" => 17, "E" => 18, "R" => 19, "T" => 20,
        "Y" => 21, "U" => 22, "I" => 23, "O" => 24, "P" => 25,
        "LEFTBRACE" => 26, "RIGHTBRACE" => 27, "ENTER" => 28,
        "LEFTCTRL" => 29,
        "A" => 30, "S" => 31, "D" => 32, "F" => 33, "G" => 34,
        "H" => 35, "J" => 36, "K" => 37, "L" => 38,
        "SEMICOLON" => 39, "APOSTROPHE" => 40, "GRAVE" => 41,
        "LEFTSHIFT" => 42, "BACKSLASH" => 43,
        "Z" => 44, "X" => 45, "C" => 46, "V" => 47, "B" => 48, "N" => 49, "M" => 50,
        "COMMA" => 51, "DOT" => 52, "SLASH" => 53,
        "RIGHTSHIFT" => 54, "KPASTERISK" => 55, "LEFTALT" => 56, "SPACE" => 57,
        "CAPSLOCK" => 58,
        "F1" => 59, "F2" => 60, "F3" => 61, "F4" => 62, "F5" => 63,
        "F6" => 64, "F7" => 65, "F8" => 66, "F9" => 67, "F10" => 68,
        "NUMLOCK" => 69, "SCROLLLOCK" => 70,
        "F11" => 87, "F12" => 88,
        "RIGHTCTRL" => 97, "RIGHTALT" => 100,
        "HOME" => 102, "UP" => 103, "PAGEUP" => 104,
        "LEFT" => 105, "RIGHT" => 106, "END" => 107, "DOWN" => 108, "PAGEDOWN" => 109,
        "INSERT" => 110, "DELETE" => 111,
        "PAUSE" => 119,
        "LEFTMETA" => 125, "RIGHTMETA" => 126, "COMPOSE" => 127, "MENU" => 139,
        "F13" => 183, "F14" => 184, "F15" => 185, "F16" => 186,
        "F17" => 187, "F18" => 188, "F19" => 189, "F20" => 190,
        "F21" => 191, "F22" => 192, "F23" => 193, "F24" => 194,
        other => other.parse::<u16>().ok()?,
    })
}

pub fn device_name(fd: RawFd) -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { ioctl(fd, EVIOCGNAME_256, buf.as_mut_ptr() as *mut c_void) };
    if rc < 0 {
        return String::new();
    }
    buf[255] = 0;
    unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
        .to_string_lossy()
        .trim()
        .to_string()
}

pub fn device_phys(fd: RawFd) -> String {
    let mut buf = [0u8; 256];
    let rc = unsafe { ioctl(fd, EVIOCGPHYS_256, buf.as_mut_ptr() as *mut c_void) };
    if rc < 0 {
        return String::new();
    }
    buf[255] = 0;
    unsafe { CStr::from_ptr(buf.as_ptr() as *const c_char) }
        .to_string_lossy()
        .trim()
        .to_string()
}

fn device_has_rel(fd: RawFd) -> bool {
    let mut bits = [0u8; 8];
    let rc = unsafe { ioctl(fd, EVIOCGBIT_EV_8, bits.as_mut_ptr() as *mut c_void) };
    rc >= 0 && (bits[0] & (1u8 << EV_REL)) != 0
}

fn is_non_keyboard_auxiliary(name: &str, phys: &str) -> bool {
    let nl = name.to_ascii_lowercase();
    if nl.contains("yapyap") || nl.contains("virtual") {
        return true;
    }
    // Wireless mice, mouse docks, and USB mouse dongles expose secondary HID interfaces
    // (input1/input2) for vendor sleep/battery/macro packets that are NOT real keyboards.
    if nl.contains("mouse") || nl.contains("dock") || nl.contains("dongle") {
        return true;
    }
    if let Some((_, suffix)) = phys.rsplit_once("/input") {
        if suffix != "0" && (nl.contains("razer") || nl.contains("logitech") || nl.contains("receiver")) {
            return true;
        }
    }
    false
}

pub fn device_has_keys(fd: RawFd, needed: &HashSet<u16>) -> bool {
    if device_has_rel(fd) {
        return false;
    }
    let mut bits = [0u8; 96];
    let rc = unsafe { ioctl(fd, EVIOCGBIT_KEY_96, bits.as_mut_ptr() as *mut c_void) };
    if rc < 0 {
        return false;
    }
    needed.iter().all(|&code| {
        let byte = (code as usize) / 8;
        let bit = (code as usize) % 8;
        byte < bits.len() && (bits[byte] & (1 << bit)) != 0
    })
}

pub fn list_matching_keyboards(chord: &[String]) -> Vec<(String, String)> {
    let needed: HashSet<u16> = chord.iter().filter_map(|s| key_name_to_code(s)).collect();
    if needed.is_empty() {
        return Vec::new();
    }
    let Ok(rd) = fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let fname = entry.file_name().to_string_lossy().to_string();
        if !fname.starts_with("event") {
            continue;
        }
        let path = format!("/dev/input/{fname}");
        let Ok(file) = OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(&path) else {
            continue;
        };
        let fd = file.as_raw_fd();
        if device_has_keys(fd, &needed) {
            let name = device_name(fd);
            let phys = device_phys(fd);
            if !is_non_keyboard_auxiliary(&name, &phys) {
                out.push((path, name));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

struct OpenDev {
    path: String,
    name: String,
    file: File,
    held: HashSet<u16>,
}

pub struct ChordListener {
    chord: HashSet<u16>,
    active: bool,
    devices: HashMap<RawFd, OpenDev>,
    paths: HashSet<String>,
    // Negative cache of probed non-keyboard evdev nodes keyed by path -> inode
    // so steady-state 2s hotplug scans don't re-open/ioctl every mouse/jack.
    ignored: HashMap<String, u64>,
}

impl ChordListener {
    pub fn new(chord_names: &[String]) -> Result<Self, String> {
        let mut chord = HashSet::new();
        for name in chord_names {
            let code = key_name_to_code(name)
                .ok_or_else(|| format!("unknown evdev key name: {name}"))?;
            chord.insert(code);
        }
        if chord.is_empty() {
            return Err("hotkey chord cannot be empty".into());
        }
        Ok(Self {
            chord,
            active: false,
            devices: HashMap::new(),
            paths: HashSet::new(),
            ignored: HashMap::new(),
        })
    }

    fn chord_held(&self) -> bool {
        // Require all keys in the chord to be held on the SAME physical keyboard
        // so a stray/stuck event on an auxiliary device can never combine with a normal key.
        self.devices
            .values()
            .any(|d| self.chord.iter().all(|k| d.held.contains(k)))
    }

    fn clear_all_held(&mut self) {
        for dev in self.devices.values_mut() {
            dev.held.clear();
        }
    }

    fn scan(&mut self) {
        use std::os::unix::fs::MetadataExt;
        let Ok(rd) = fs::read_dir("/dev/input") else {
            return;
        };
        let mut present = HashSet::new();
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if !fname.starts_with("event") {
                continue;
            }
            let path = format!("/dev/input/{fname}");
            present.insert(path.clone());
            if self.paths.contains(&path) {
                continue;
            }
            let ino = entry.metadata().map(|m| m.ino()).unwrap_or(0);
            if ino != 0 && self.ignored.get(&path).copied() == Some(ino) {
                continue;
            }
            let Ok(mut file) = OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(&path) else {
                continue;
            };
            let fd = file.as_raw_fd();
            let name = device_name(fd);
            let phys = device_phys(fd);
            if is_non_keyboard_auxiliary(&name, &phys) || !device_has_keys(fd, &self.chord) {
                if ino != 0 {
                    self.ignored.insert(path, ino);
                }
                continue;
            }
            // Drain any stale queued events before watching.
            let mut drain = [0u8; 512];
            while file.read(&mut drain).is_ok_and(|n| n > 0) {}
            eprintln!("[ferrite-yapyap] watching {name} ({path})");
            self.ignored.remove(&path);
            self.paths.insert(path.clone());
            self.devices.insert(fd, OpenDev { path, name, file, held: HashSet::new() });
        }
        self.ignored.retain(|p, _| present.contains(p));
    }

    pub fn run<FP, FR, FS>(
        &mut self,
        max_hold: Duration,
        mut should_stop: FS,
        mut on_press: FP,
        mut on_release: FR,
    ) where
        FS: FnMut() -> bool,
        FP: FnMut(),
        FR: FnMut(),
    {
        self.scan();
        if self.devices.is_empty() {
            eprintln!("[ferrite-yapyap] warning: no readable keyboard with chord keys yet (is user in 'input' group?)");
        }
        let mut next_scan = Instant::now() + Duration::from_secs(2);
        let mut active_since: Option<Instant> = None;
        let ev_size = std::mem::size_of::<InputEvent>();
        let mut buf = vec![0u8; ev_size * 32];

        while !should_stop() {
            let mut pfds: Vec<PollFd> = self
                .devices
                .keys()
                .map(|&fd| PollFd { fd, events: POLLIN, revents: 0 })
                .collect();

            if pfds.is_empty() {
                std::thread::sleep(Duration::from_millis(250));
            } else {
                let rc = unsafe { poll(pfds.as_mut_ptr(), pfds.len() as c_ulong, 200) };
                if rc > 0 {
                    let mut dead = Vec::new();
                    for pfd in &pfds {
                        if (pfd.revents & (POLLERR | POLLHUP)) != 0 {
                            dead.push(pfd.fd);
                            continue;
                        }
                        if (pfd.revents & POLLIN) == 0 {
                            continue;
                        }
                        let mut events: Vec<Option<(u16, bool)>> = Vec::new();
                        if let Some(dev) = self.devices.get_mut(&pfd.fd) {
                            loop {
                                match dev.file.read(&mut buf) {
                                    Ok(0) => {
                                        dead.push(pfd.fd);
                                        break;
                                    }
                                    Ok(n) => {
                                        let count = n / ev_size;
                                        for i in 0..count {
                                            let ev = unsafe {
                                                std::ptr::read_unaligned(
                                                    buf.as_ptr().add(i * ev_size) as *const InputEvent,
                                                )
                                            };
                                            if ev.type_ == EV_SYN && ev.code == SYN_DROPPED {
                                                events.push(None);
                                            } else if ev.type_ == EV_KEY && (ev.value == 0 || ev.value == 1) {
                                                events.push(Some((ev.code, ev.value == 1)));
                                            }
                                        }
                                    }
                                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                    Err(_) => {
                                        dead.push(pfd.fd);
                                        break;
                                    }
                                }
                            }
                        }
                        for ev in events {
                            match ev {
                                None => {
                                    if let Some(dev) = self.devices.get_mut(&pfd.fd) {
                                        dev.held.clear();
                                    }
                                }
                                Some((code, pressed)) => {
                                    if !self.chord.contains(&code) {
                                        continue;
                                    }
                                    if let Some(dev) = self.devices.get_mut(&pfd.fd) {
                                        if pressed {
                                            dev.held.insert(code);
                                        } else {
                                            dev.held.remove(&code);
                                        }
                                    }
                                }
                            }
                            let now_held = self.chord_held();
                            if !self.active && now_held {
                                self.active = true;
                                active_since = Some(Instant::now());
                                on_press();
                            } else if self.active && !now_held {
                                self.active = false;
                                active_since = None;
                                on_release();
                            }
                        }
                    }
                    let mut detached_any = false;
                    for fd in dead {
                        if let Some(dev) = self.devices.remove(&fd) {
                            eprintln!("[ferrite-yapyap] keyboard {} detached", dev.name);
                            self.paths.remove(&dev.path);
                            detached_any = true;
                        }
                    }
                    if detached_any && self.active && !self.chord_held() {
                        eprintln!("[ferrite-yapyap] keyboard detached while recording; stopping");
                        self.clear_all_held();
                        self.active = false;
                        active_since = None;
                        on_release();
                    }
                }
            }

            if self.active && active_since.is_some_and(|t| t.elapsed() >= max_hold) {
                eprintln!(
                    "[ferrite-yapyap] max recording duration ({}s) reached; auto-stopping",
                    max_hold.as_secs()
                );
                self.clear_all_held();
                self.active = false;
                active_since = None;
                on_release();
            }

            if Instant::now() >= next_scan {
                self.scan();
                next_scan = Instant::now() + Duration::from_secs(2);
            }
        }
    }
}
