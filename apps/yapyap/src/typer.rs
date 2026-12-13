//! Wayland `zwp_virtual_keyboard_v1` typer using authentic US-QWERTY evdev keycodes.
//! Uses real physical US PC-104 keycodes for all ASCII (so Chromium/Electron DomCode,
//! GTK, Qt, foot, and labwc always accept every character cleanly) plus F13..F24 slots
//! for any extra Unicode characters. Never emits modifier or ESC key presses.

use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void};
use std::thread;
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn vkb_connect() -> *mut c_void;
    fn vkb_set_keymap(h: *mut c_void, keymap_str: *const c_char, len: usize) -> c_int;
    fn vkb_key(h: *mut c_void, time_ms: u32, key: u32, state: u32) -> c_int;
    fn vkb_modifiers(h: *mut c_void, depressed: u32, latched: u32, locked: u32, group: u32) -> c_int;
    fn vkb_roundtrip(h: *mut c_void) -> c_int;
    fn vkb_disconnect(h: *mut c_void);
}

const MOD_SHIFT: u32 = 1 << 0;

/// Authentic US QWERTY (evdev_keycode, unshifted_char, shifted_char).
const US_QWERTY: &[(u32, char, char)] = &[
    (2, '1', '!'),   (3, '2', '@'),   (4, '3', '#'),   (5, '4', '$'),
    (6, '5', '%'),   (7, '6', '^'),   (8, '7', '&'),   (9, '8', '*'),
    (10, '9', '('),  (11, '0', ')'),  (12, '-', '_'),  (13, '=', '+'),
    (16, 'q', 'Q'),  (17, 'w', 'W'),  (18, 'e', 'E'),  (19, 'r', 'R'),
    (20, 't', 'T'),  (21, 'y', 'Y'),  (22, 'u', 'U'),  (23, 'i', 'I'),
    (24, 'o', 'O'),  (25, 'p', 'P'),  (26, '[', '{'),  (27, ']', '}'),
    (30, 'a', 'A'),  (31, 's', 'S'),  (32, 'd', 'D'),  (33, 'f', 'F'),
    (34, 'g', 'G'),  (35, 'h', 'H'),  (36, 'j', 'J'),  (37, 'k', 'K'),
    (38, 'l', 'L'),  (39, ';', ':'),  (40, '\'', '"'), (41, '`', '~'),
    (43, '\\', '|'), (44, 'z', 'Z'),  (45, 'x', 'X'),  (46, 'c', 'C'),
    (47, 'v', 'V'),  (48, 'b', 'B'),  (49, 'n', 'N'),  (50, 'm', 'M'),
    (51, ',', '<'),  (52, '.', '>'),  (53, '/', '?'),
];

/// Extra evdev keycodes (F13..F24 + keypad) for non-ASCII Unicode characters.
const EXTRA_EVDEV_CODES: &[u32] = &[
    183, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194,
    71, 72, 73, 74, 75, 76, 77, 78, 79, 80, 81, 82, 83,
];

fn char_to_keysym_name(ch: char) -> String {
    match ch {
        ' ' => "space".into(),
        '\t' => "Tab".into(),
        '\n' | '\r' => "Return".into(),
        '!' => "exclam".into(),
        '"' => "quotedbl".into(),
        '#' => "numbersign".into(),
        '$' => "dollar".into(),
        '%' => "percent".into(),
        '&' => "ampersand".into(),
        '\'' => "apostrophe".into(),
        '(' => "parenleft".into(),
        ')' => "parenright".into(),
        '*' => "asterisk".into(),
        '+' => "plus".into(),
        ',' => "comma".into(),
        '-' => "minus".into(),
        '.' => "period".into(),
        '/' => "slash".into(),
        ':' => "colon".into(),
        ';' => "semicolon".into(),
        '<' => "less".into(),
        '=' => "equal".into(),
        '>' => "greater".into(),
        '?' => "question".into(),
        '@' => "at".into(),
        '[' => "bracketleft".into(),
        '\\' => "backslash".into(),
        ']' => "bracketright".into(),
        '^' => "asciicircum".into(),
        '_' => "underscore".into(),
        '`' => "grave".into(),
        '{' => "braceleft".into(),
        '|' => "bar".into(),
        '}' => "braceright".into(),
        '~' => "asciitilde".into(),
        '0'..='9' | 'a'..='z' | 'A'..='Z' => ch.to_string(),
        other => format!("U{:04X}", other as u32),
    }
}

fn build_xkb_keymap(extra_chars: &[char]) -> String {
    let mut s = String::with_capacity(4096);
    s.push_str("xkb_keymap {\n");
    s.push_str("xkb_keycodes \"ferrite_vkb\" {\n");
    s.push_str("    minimum = 8;\n");
    s.push_str("    maximum = 255;\n");
    s.push_str("    <SPCE> = 65;\n"); // evdev 57
    s.push_str("    <RTRN> = 36;\n"); // evdev 28
    s.push_str("    <TAB>  = 23;\n"); // evdev 15
    s.push_str("    <LFSH> = 50;\n"); // evdev 42 (for Shift modifier_map)
    for &(ev, _, _) in US_QWERTY {
        s.push_str(&format!("    <Q{ev:03}> = {};\n", ev + 8));
    }
    for (idx, _) in extra_chars.iter().enumerate() {
        let ev = EXTRA_EVDEV_CODES[idx];
        s.push_str(&format!("    <U{idx:03}> = {};\n", ev + 8));
    }
    s.push_str("};\n");

    s.push_str("xkb_types \"ferrite_vkb\" {\n");
    s.push_str("    type \"ONE_LEVEL\" {\n");
    s.push_str("        modifiers = none;\n");
    s.push_str("        level_name[Level1] = \"Any\";\n");
    s.push_str("    };\n");
    s.push_str("    type \"TWO_LEVEL\" {\n");
    s.push_str("        modifiers = Shift;\n");
    s.push_str("        map[Shift] = Level2;\n");
    s.push_str("        level_name[Level1] = \"Base\";\n");
    s.push_str("        level_name[Level2] = \"Shift\";\n");
    s.push_str("    };\n");
    s.push_str("};\n");

    s.push_str("xkb_compatibility \"ferrite_vkb\" {\n");
    s.push_str("    interpret Shift_L+AnyOf(all) {\n");
    s.push_str("        action = SetMods(modifiers=Shift,clearLocks);\n");
    s.push_str("    };\n");
    s.push_str("    interpret Any+AnyOf(all) {\n");
    s.push_str("        action = SetMods(modifiers=modMapMods,clearLocks);\n");
    s.push_str("    };\n");
    s.push_str("};\n");

    s.push_str("xkb_symbols \"ferrite_vkb\" {\n");
    s.push_str("    name[group1] = \"English (US)\";\n");
    s.push_str("    key <SPCE> { type = \"ONE_LEVEL\", [ space ] };\n");
    s.push_str("    key <RTRN> { type = \"ONE_LEVEL\", [ Return ] };\n");
    s.push_str("    key <TAB>  { type = \"ONE_LEVEL\", [ Tab ] };\n");
    s.push_str("    key <LFSH> { [ Shift_L ] };\n");
    s.push_str("    modifier_map Shift { <LFSH> };\n");
    for &(ev, lo, hi) in US_QWERTY {
        let s_lo = char_to_keysym_name(lo);
        let s_hi = char_to_keysym_name(hi);
        s.push_str(&format!(
            "    key <Q{ev:03}> {{ type = \"TWO_LEVEL\", [ {s_lo}, {s_hi} ] }};\n"
        ));
    }
    for (idx, &ch) in extra_chars.iter().enumerate() {
        let sym = char_to_keysym_name(ch);
        s.push_str(&format!(
            "    key <U{idx:03}> {{ type = \"ONE_LEVEL\", [ {sym} ] }};\n"
        ));
    }
    s.push_str("};\n");
    s.push_str("};\n");
    s
}

pub struct WaylandTyper {
    handle: *mut c_void,
    started: Instant,
    burst_events: usize,
    burst_pause: Duration,
    /// char -> (evdev_keycode, needs_shift)
    keymap: HashMap<char, (u32, bool)>,
    extra_chars: Vec<char>,
}

impl WaylandTyper {
    pub fn connect(burst_events: usize, burst_pause_ms: f64) -> Result<Self, String> {
        let handle = unsafe { vkb_connect() };
        if handle.is_null() {
            return Err("could not bind zwp_virtual_keyboard_manager_v1 on WAYLAND_DISPLAY".into());
        }
        let mut typer = Self {
            handle,
            started: Instant::now(),
            burst_events: burst_events.max(4),
            burst_pause: Duration::from_secs_f64((burst_pause_ms / 1000.0).max(0.0)),
            keymap: HashMap::new(),
            extra_chars: Vec::new(),
        };
        typer.install_keymap(&[])?;
        Ok(typer)
    }

    fn install_keymap(&mut self, extras: &[char]) -> Result<(), String> {
        let km = build_xkb_keymap(extras);
        let rc = unsafe { vkb_set_keymap(self.handle, km.as_ptr() as *const c_char, km.len()) };
        if rc != 0 {
            return Err("zwp_virtual_keyboard_v1.keymap failed".into());
        }
        unsafe {
            vkb_modifiers(self.handle, 0, 0, 0, 0);
            vkb_roundtrip(self.handle);
        }
        self.keymap.clear();
        self.keymap.insert(' ', (57, false));
        self.keymap.insert('\n', (28, false));
        self.keymap.insert('\t', (15, false));
        for &(ev, lo, hi) in US_QWERTY {
            self.keymap.insert(lo, (ev, false));
            self.keymap.insert(hi, (ev, true));
        }
        self.extra_chars.clear();
        for (idx, &ch) in extras.iter().enumerate() {
            self.keymap.insert(ch, (EXTRA_EVDEV_CODES[idx], false));
            self.extra_chars.push(ch);
        }
        thread::sleep(Duration::from_millis(10));
        Ok(())
    }

    fn ensure_chars(&mut self, text: &str) -> Result<(), String> {
        let mut missing = Vec::new();
        for ch in text.chars() {
            if ch == '\r' {
                continue;
            }
            if !self.keymap.contains_key(&ch) && !missing.contains(&ch) {
                missing.push(ch);
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        if self.extra_chars.len() + missing.len() <= EXTRA_EVDEV_CODES.len() {
            let mut next = self.extra_chars.clone();
            next.extend(missing);
            self.install_keymap(&next)
        } else {
            missing.truncate(EXTRA_EVDEV_CODES.len());
            self.install_keymap(&missing)
        }
    }

    pub fn type_text(&mut self, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        self.ensure_chars(text)?;
        let mut cur_mods: u32 = 0;
        unsafe { vkb_modifiers(self.handle, 0, 0, 0, 0) };
        let mut sent = 0usize;
        for ch in text.chars() {
            if ch == '\r' {
                continue;
            }
            let Some(&(code, shift)) = self.keymap.get(&ch) else {
                continue;
            };
            let want_mods = if shift { MOD_SHIFT } else { 0 };
            if want_mods != cur_mods {
                unsafe {
                    if vkb_modifiers(self.handle, want_mods, 0, 0, 0) != 0 {
                        return Err("wayland virtual keyboard disconnected".into());
                    }
                }
                cur_mods = want_mods;
            }
            let ts = self.started.elapsed().as_millis() as u32;
            unsafe {
                if vkb_key(self.handle, ts, code, 1) != 0 {
                    return Err("wayland virtual keyboard disconnected".into());
                }
                if vkb_key(self.handle, ts + 1, code, 0) != 0 {
                    return Err("wayland virtual keyboard disconnected".into());
                }
            }
            sent += 2;
            if sent >= self.burst_events {
                unsafe { vkb_roundtrip(self.handle) };
                if !self.burst_pause.is_zero() {
                    thread::sleep(self.burst_pause);
                }
                sent = 0;
            }
        }
        if cur_mods != 0 {
            unsafe { vkb_modifiers(self.handle, 0, 0, 0, 0) };
        }
        unsafe { vkb_roundtrip(self.handle) };
        Ok(())
    }
}

impl Drop for WaylandTyper {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { vkb_disconnect(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

pub fn check_available() -> bool {
    let h = unsafe { vkb_connect() };
    if h.is_null() {
        return false;
    }
    unsafe { vkb_disconnect(h) };
    true
}
