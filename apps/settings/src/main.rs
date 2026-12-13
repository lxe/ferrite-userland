//! `ferrite-settings` — Unified GTK3 System Settings for Ferrite OS.
//!
//! Styled with Ferrite-Dark's OKLCH hue-268 Obsidian palette:
//! 240 px `#101218` navigation rail with live search (`/`) + symbolic icons,
//! `#15171d` cardless content pane with hairline-divided setting rows,
//! monochrome porcelain controls, and live kernel/ALSA/labwc/hwmon integration.

mod audio;
mod ddc;
mod fonts;
mod gtk;
mod input;
mod launcher;
mod netfs;
mod network;
mod picker;
mod popover;
mod system;
mod time_ntp;
mod yapyap;

use audio::{CardInfo, PcmDevice, VolumeState};
use ddc::DdcMonitor;
use fonts::FontSmoothingConfig;
use gtk::*;
use input::InputSettings;
use std::collections::HashMap;
use std::env;
use std::ffi::{c_char, c_int, c_void};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use system::{DisplayInfo, RaplTracker};
use time_ntp::TimeConfig;
use yapyap::{DownloadProgress, YapYapConfig};

const THEME_CSS: &str = include_str!("../../../theme/gtk-3.0/gtk.css");

const APP_CSS: &str = r#"
window.ferrite-settings,
window.ferrite-settings.background {
  background-color: transparent;
  background-image: none;
}

.sh-right-pane {
  background-color: transparent;
}

.sh-shortcut-key {
  padding: 3px 9px 4px 9px;
  border-radius: 7px;
  background-color: #101218;
  border: 1px solid rgba(255, 255, 255, 0.09);
  color: #c6c9d0;
  font-size: 12px;
  font-weight: 500;
}

.sh-about-hero {
  padding: 20px 22px;
}

.sh-about-name {
  color: #eef0f5;
  font-size: 20px;
  font-weight: 600;
}

.sh-about-sub {
  color: #8e929c;
  font-size: 13px;
}

.sh-rail {
  background-color: transparent;
}

.sh-search-wrap {
  margin: 0;
  padding: 0 8px 0 10px;
  min-height: 36px;
}

.sh-search-wrap entry {
  border: none;
  background-color: transparent;
  box-shadow: none;
  min-height: 32px;
  padding: 0 6px;
  font-size: 13px;
}

.sh-search-wrap entry:focus {
  border: none;
  background-color: transparent;
  box-shadow: none;
}

.sh-keycap {
  min-width: 22px;
  min-height: 22px;
  padding: 0 6px;
  border-radius: 6px;
  background-color: rgba(255, 255, 255, 0.06);
  color: #646770;
  font-size: 11px;
  font-weight: 600;
}

.sh-search-clear {
  min-width: 22px;
  min-height: 22px;
  padding: 0;
  border-radius: 9999px;
  color: #8e929c;
}

.sh-search-clear:hover {
  color: #eef0f5;
  background-color: rgba(255, 255, 255, 0.08);
}

list.sh-nav-list > row.sh-nav-sec-row,
list.sh-nav-list > row.sh-nav-sec-row:hover {
  padding: 0;
  margin: 0;
  background-color: transparent;
  background-image: none;
  border: none;
}

.sh-nav-section {
  color: #646770;
  font-size: 11.5px;
  font-weight: 500;
  margin: 12px 10px 4px 10px;
}

.sh-nav-section-first {
  margin-top: 4px;
}

.sh-nav-scroll,
.sh-nav-scroll viewport {
  background-color: transparent;
  border: none;
}

.sh-nav-list,
list.sh-nav-list {
  padding: 0 12px 6px 12px;
  background-color: transparent;
}

list.sh-nav-list > row.sh-nav-row,
list.sh-nav-list > row.sh-nav-row:hover,
list.sh-nav-list > row.sh-nav-row:selected,
list.sh-nav-list > row.sh-nav-row:selected:hover,
list.sh-nav-list > row.sh-nav-row:selected:focus {
  padding: 0;
  margin: 0;
  border: none;
  border-radius: 0;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #eef0f5;
}

.sh-nav-item {
  min-height: 34px;
  padding: 0 10px;
}

.sh-nav-icon {
  color: #8e929c;
}

.sh-nav-row:selected .sh-nav-icon {
  color: #eef0f5;
}

.sh-nav-label {
  color: #8e929c;
  font-size: 13.5px;
  font-weight: 400;
}

.sh-nav-row:hover .sh-nav-label {
  color: #c6c9d0;
}

.sh-nav-row:selected .sh-nav-label {
  color: #eef0f5;
  font-weight: 500;
}

.sh-rail-footer {
  min-height: 56px;
  padding: 0 18px;
  background-color: transparent;
}

.sh-brand-title {
  color: #c6c9d0;
  font-size: 12.5px;
  font-weight: 600;
}

.sh-brand-sub {
  color: #646770;
  font-size: 11px;
}

.sh-pane-header {
  padding: 18px 26px 12px 32px;
  background-color: transparent;
}

.sh-pane-title {
  color: #eef0f5;
  font-size: 19px;
  font-weight: 600;
}

.sh-close-btn {
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  border-radius: 8px;
}

.sh-close-btn:hover {
  background-color: rgba(244, 63, 94, 0.80);
  color: #ffffff;
}

.sh-pane-body {
  padding: 4px 32px 10px 32px;
}

.sh-group {
  margin-bottom: 18px;
}

.sh-group-title {
  color: #8e929c;
  font-size: 12.5px;
  font-weight: 500;
  margin-bottom: 8px;
}

.sh-row {
  padding: 13px 0;
  border-top: 1px solid rgba(255, 255, 255, 0.055);
}

.sh-row-title {
  color: #eef0f5;
  font-size: 14px;
  font-weight: 500;
}

.sh-row-subtitle {
  color: #8e929c;
  font-size: 12.5px;
  font-weight: 400;
}

.sh-value-mono {
  color: #eef0f5;
  font-size: 13px;
  font-weight: 500;
}

.sh-value-muted {
  color: #8e929c;
  font-size: 13px;
}

.sh-text-muted-sm {
  color: #8e929c;
  font-size: 12.5px;
  font-weight: 500;
}

.sh-text-success {
  color: #34d399;
  font-size: 12.5px;
  font-weight: 500;
}

.sh-text-danger {
  color: #fb7185;
  font-size: 12.5px;
  font-weight: 500;
}

.sh-mute-btn {
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  border-radius: 7px;
  color: #c6c9d0;
}

.sh-mute-btn.muted {
  color: #fb7185;
}

.sh-pill {
  border-radius: 9999px;
  padding: 3px 11px 5px 11px;
  font-size: 11.5px;
  font-weight: 500;
}

.sh-pill-neutral {
  background-color: rgba(255, 255, 255, 0.07);
  color: #c6c9d0;
}

.sh-pill-success {
  background-color: rgba(16, 185, 129, 0.15);
  color: #6ee7b7;
}

.sh-pill-warn {
  background-color: rgba(245, 158, 11, 0.15);
  color: #fcd34d;
}

.sh-pill-danger {
  background-color: rgba(244, 63, 94, 0.16);
  color: #fda4af;
}

.sh-pill-info {
  background-color: rgba(96, 165, 250, 0.16);
  color: #93c5fd;
}

.sh-meter-box {
  padding: 12px 0;
  border-top: 1px solid rgba(255, 255, 255, 0.055);
}

.sh-meter-inline {
  padding: 2px 0 10px 0;
}

.sh-status-bar {
  min-height: 56px;
  padding: 0 28px 0 32px;
  background-color: transparent;
}

.sh-seg-track {
  min-height: 34px;
  padding: 3px;
}

button.sh-seg-btn {
  min-height: 28px;
  padding: 2px 12px;
  border: none;
  border-radius: 7px;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #8e929c;
  font-size: 13px;
  font-weight: 500;
}

button.sh-seg-btn:hover {
  color: #c6c9d0;
  background-color: rgba(255, 255, 255, 0.04);
}

button.sh-seg-btn.seg-active,
button.sh-seg-btn.seg-active:hover {
  background-color: #252934;
  color: #eef0f5;
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.30), inset 0 1px 0 rgba(255, 255, 255, 0.09);
}

.sh-status-text {
  color: #8e929c;
  font-size: 12px;
}

.sh-sq,
.sh-sq:hover,
.sh-sq:active,
.sh-sq:checked,
.sh-sq:focus,
button.sh-sq,
button.sh-sq:hover,
button.sh-sq:active,
button.sh-sq:checked,
button.sh-sq.suggested-action,
button.sh-sq.suggested-action:hover,
button.sh-sq.suggested-action:active,
button.sh-sq.destructive-action,
button.sh-sq.destructive-action:hover {
  background-color: transparent;
  background-image: none;
  border-color: transparent;
  box-shadow: none;
}

button.sh-sq {
  min-height: 32px;
  padding: 5px 14px;
  border: none;
  color: #eef0f5;
}

button.sh-sq.suggested-action {
  min-height: 28px;
  padding: 3px 14px;
  font-size: 13px;
  font-weight: 500;
  color: #eef0f5;
}

button.sh-sq.suggested-action:hover {
  color: #ffffff;
}

button.sh-sq.destructive-action {
  color: #fda4af;
}

button.sh-sq.destructive-action:hover {
  color: #fecdd3;
}

button.sh-chord-btn.recording {
  color: #c7d2fe;
}

.sh-device-row {
  padding: 10px 0;
  border-top: 1px solid rgba(255, 255, 255, 0.055);
}

.sh-stepper {
  min-height: 32px;
}

.sh-stepper button {
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  border: none;
  border-radius: 0;
  background-color: transparent;
  box-shadow: none;
  outline: none;
  color: #8e929c;
}

.sh-stepper button:hover {
  background-color: rgba(255, 255, 255, 0.06);
  color: #eef0f5;
}

.sh-stepper button.step-minus {
  border-right: 1px solid rgba(255, 255, 255, 0.06);
  border-radius: 7px 0 0 7px;
}

.sh-stepper button.step-plus {
  border-left: 1px solid rgba(255, 255, 255, 0.06);
  border-radius: 0 7px 7px 0;
}

.sh-stepper entry,
.sh-stepper entry:focus {
  min-height: 28px;
  min-width: 42px;
  padding: 0 2px 0 8px;
  border: none;
  border-radius: 0;
  background-color: transparent;
  box-shadow: none;
  outline: none;
  color: #eef0f5;
  font-size: 13px;
  font-weight: 500;
}

.sh-stepper-unit {
  padding: 2px 10px 0 2px;
  color: #646770;
  font-size: 12px;
}

.sh-chord-btn {
  min-height: 32px;
  padding: 4px 12px;
  color: #eef0f5;
}

.sh-bento-card {
  padding: 16px 18px;
}

.sh-bento-label {
  color: #8e929c;
  font-size: 12px;
  font-weight: 500;
}

.sh-bento-metric {
  color: #eef0f5;
  font-size: 24px;
  font-weight: 600;
  margin-top: 6px;
  margin-bottom: 4px;
}

.sh-bento-sub {
  color: #8e929c;
  font-size: 12px;
  margin-top: 4px;
}

.sh-bento-bar trough {
  min-height: 5px;
  border-radius: 9999px;
  background-color: rgba(255, 255, 255, 0.08);
}

.sh-bento-bar progress {
  min-height: 5px;
  border-radius: 9999px;
  background-color: #34d399;
}

.sh-bento-bar.bar-info progress {
  background-color: #60a5fa;
}

.sh-bento-bar.bar-warn progress {
  background-color: #fbbf24;
}

.sh-bento-bar.bar-danger progress {
  background-color: #fb7185;
}

.sh-bento-kv-row {
  padding: 6px 0;
  border-top: 1px solid rgba(255, 255, 255, 0.05);
}

.sh-sec-hdr {
  margin-bottom: 10px;
}

.sh-sec-title {
  color: #9ba0ac;
  font-size: 12.5px;
  font-weight: 600;
  letter-spacing: 0.01em;
}

.sh-sec-meta {
  color: #676c78;
  font-size: 12px;
  font-weight: 400;
}

.sh-well {
  padding: 2px 0;
}

.sh-well-row {
  padding: 12px 16px;
}

.sh-well-row-sep {
  border-top: 1px solid rgba(255, 255, 255, 0.055);
}

.sh-row-badge {
  min-width: 34px;
  min-height: 34px;
  border-radius: 9px;
  background-color: rgba(255, 255, 255, 0.045);
  border: 1px solid rgba(255, 255, 255, 0.065);
  color: #c6c9d0;
}

.sh-row-badge-active {
  background-color: rgba(52, 211, 153, 0.11);
  border-color: rgba(52, 211, 153, 0.22);
  color: #6ee7b7;
}

.sh-empty-well {
  padding: 28px 24px 26px 24px;
}

.sh-empty-ico {
  opacity: 0.34;
  color: #9ba0ac;
}

.sh-empty-title {
  color: #cfd3dc;
  font-size: 14px;
  font-weight: 500;
}

.sh-empty-sub {
  color: #6f7480;
  font-size: 12px;
  font-weight: 400;
}

button.sh-sq.sh-icon-sq {
  min-width: 30px;
  min-height: 30px;
  padding: 0 7px;
}

button.sh-sq.sh-compact-btn {
  min-height: 29px;
  padding: 3px 11px;
  font-size: 12.5px;
}

.sh-modal-scrim {
  background-color: rgba(7, 9, 13, 0.68);
  border-radius: 16px;
}

.sh-modal-card {
  padding: 0;
}

.sh-modal-hdr {
  padding: 18px 18px 12px 22px;
}

.sh-modal-title {
  color: #eef0f5;
  font-size: 16px;
  font-weight: 600;
}

.sh-modal-body {
  padding: 4px 22px 14px 22px;
}

.sh-modal-foot {
  padding: 12px 22px 16px 22px;
  border-top: 1px solid rgba(255, 255, 255, 0.06);
}

.sh-field-lbl {
  color: #9ba0ac;
  font-size: 12px;
  font-weight: 500;
  margin-bottom: 5px;
}

.sh-shares-wrap {
  padding: 10px 12px;
}

.sh-shares-hdr {
  color: #8b909d;
  font-size: 11.5px;
  font-weight: 500;
}

.sh-shares-empty {
  padding: 2px 2px;
}

.sh-shares-empty-badge {
  min-width: 30px;
  min-height: 30px;
  border-radius: 8px;
  background-color: rgba(255, 255, 255, 0.04);
  border: 1px solid rgba(255, 255, 255, 0.065);
  color: #7c8290;
}

.sh-shares-empty-title {
  color: #cfd3dc;
  font-size: 12.5px;
  font-weight: 500;
}

.sh-shares-empty-sub {
  color: #777c89;
  font-size: 11.5px;
  font-weight: 400;
}

.sh-icon-preview-well {
  padding: 12px 16px;
  margin-top: 10px;
}

.sh-icon-preview-cap {
  color: #777c89;
  font-size: 11px;
  font-weight: 500;
}

.sh-btn-group {
  padding: 1px;
}

button.sh-grp-btn {
  background: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  border-radius: 7px;
  min-height: 28px;
  padding: 0 10px;
  color: #cfd3dc;
  font-size: 12.5px;
  font-weight: 500;
}

button.sh-grp-btn:hover {
  background-color: rgba(255, 255, 255, 0.08);
  color: #eef0f6;
}

button.sh-grp-btn:active {
  background-color: rgba(255, 255, 255, 0.04);
}

button.sh-grp-btn-danger {
  padding: 0 8px;
  color: #8e929c;
}

button.sh-grp-btn-danger:hover {
  background-color: rgba(245, 105, 130, 0.16);
  color: #f56982;
}

.sh-grp-sep {
  min-width: 1px;
  background-color: rgba(255, 255, 255, 0.085);
  margin: 5px 0;
}

.sh-net-auto-lbl {
  color: #8e929c;
  font-size: 12px;
  font-weight: 400;
}
"#;

#[derive(Clone, Copy)]
struct NavPage {
    id: &'static str,
    title: &'static str,
    icon: &'static str,
    section: &'static str,
    keywords: &'static str,
}

const PAGES: &[NavPage] = &[
    NavPage {
        id: "display",
        title: "Display",
        icon: "ferrite-display-symbolic",
        section: "Display & Appearance",
        keywords: "display monitor resolution scale hidpi fractional refresh wlr-randr ddc brightness contrast sharpness input",
    },
    NavPage {
        id: "appearance",
        title: "Appearance",
        icon: "ferrite-appearance-symbolic",
        section: "Display & Appearance",
        keywords: "appearance theme icons color monochrome mono wallpaper background desktop style",
    },
    NavPage {
        id: "fonts",
        title: "Fonts",
        icon: "ferrite-font-symbolic",
        section: "Display & Appearance",
        keywords: "font fonts smoothing antialias hinting subpixel rgba lcdfilter freetype crisp text rendering",
    },
    NavPage {
        id: "sound",
        title: "Sound",
        icon: "ferrite-sound-symbolic",
        section: "Audio & Voice",
        keywords: "sound audio volume mute speaker output microphone mic input alsa mixer",
    },
    NavPage {
        id: "dictation",
        title: "Dictation",
        icon: "ferrite-mic-symbolic",
        section: "Audio & Voice",
        keywords: "dictation yapyap voice speech whisper server token hotkey ducking",
    },
    NavPage {
        id: "keyboard",
        title: "Keyboard",
        icon: "ferrite-keyboard-symbolic",
        section: "Input",
        keywords: "keyboard layout caps lock repeat rate delay numlock swap alt super xkb",
    },
    NavPage {
        id: "mouse",
        title: "Mouse",
        icon: "ferrite-mouse-symbolic",
        section: "Input",
        keywords: "mouse pointer acceleration flat adaptive speed scroll natural libinput",
    },
    NavPage {
        id: "shortcuts",
        title: "Shortcuts",
        icon: "ferrite-shortcuts-symbolic",
        section: "Input",
        keywords: "shortcuts keybindings hotkeys keys super alt tab snap close terminal launcher",
    },
    NavPage {
        id: "network",
        title: "Network",
        icon: "network-wired-symbolic",
        section: "System",
        keywords: "network smb cifs bonjour mdns ws-discovery nas share drive mount remote files lan",
    },
    NavPage {
        id: "time",
        title: "Time & Date",
        icon: "ferrite-clock-symbolic",
        section: "System",
        keywords: "time date clock timezone location ntp sync utc 24h calendar region",
    },
    NavPage {
        id: "sensors",
        title: "Sensors",
        icon: "ferrite-sensors-symbolic",
        section: "System",
        keywords: "sensors temperature cpu gpu fan wattage rapl nvme memory thermal telemetry",
    },
    NavPage {
        id: "about",
        title: "About",
        icon: "ferrite-info-symbolic",
        section: "System",
        keywords: "about system os kernel processor cpu uptime ferrite version",
    },
];

struct StepperState {
    val: i32,
    min: i32,
    max: i32,
    step: i32,
    entry: *mut c_void,
}

impl StepperState {
    fn sync_from_entry(&mut self) {
        let raw = get_entry_text(self.entry);
        if let Ok(parsed) = raw.trim().parse::<i32>() {
            self.val = parsed.clamp(self.min, self.max);
        }
        set_entry_text(self.entry, &self.val.to_string());
    }
    fn value(&mut self) -> i32 {
        self.sync_from_entry();
        self.val
    }
    fn bump(&mut self, delta: i32) {
        self.sync_from_entry();
        self.val = (self.val + delta).clamp(self.min, self.max);
        set_entry_text(self.entry, &self.val.to_string());
    }
}

fn make_stepper(initial: i32, min: i32, max: i32, step: i32, unit: &'static str) -> (*mut c_void, *mut StepperState) {
    unsafe {
        let ebox = gtk_event_box_new();
        gtk_event_box_set_visible_window(ebox, 0);
        gtk_widget_add_events(ebox, GDK_SCROLL_MASK | GDK_SMOOTH_SCROLL_MASK);

        let box_w = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        add_class(box_w, "sh-stepper");
        attach_squircle(box_w, SquircleKind::Inset);
        gtk_widget_set_size_request(box_w, 156, 34);

        let btn_minus = make_icon_button("ferrite-minus-symbolic", "", None);
        add_class(btn_minus, "step-minus");

        let entry = gtk_entry_new();
        gtk_entry_set_width_chars(entry, 4);
        gtk_entry_set_alignment(entry, 1.0);
        gtk_widget_set_valign(entry, GTK_ALIGN_BASELINE);
        set_entry_text(entry, &initial.clamp(min, max).to_string());
        gtk_widget_add_events(entry, GDK_SCROLL_MASK | GDK_SMOOTH_SCROLL_MASK);

        let unit_lbl = make_label(unit, "sh-stepper-unit");
        gtk_widget_set_size_request(unit_lbl, 28, -1);
        gtk_widget_set_valign(unit_lbl, GTK_ALIGN_BASELINE);

        let btn_plus = make_icon_button("ferrite-plus-symbolic", "", None);
        add_class(btn_plus, "step-plus");

        gtk_box_pack_start(box_w, btn_minus, 0, 0, 0);
        gtk_box_pack_start(box_w, entry, 1, 1, 0);
        gtk_box_pack_start(box_w, unit_lbl, 0, 0, 0);
        gtk_box_pack_start(box_w, btn_plus, 0, 0, 0);
        gtk_container_add(ebox, box_w);

        let st = Box::into_raw(Box::new(StepperState {
            val: initial.clamp(min, max),
            min,
            max,
            step,
            entry,
        }));
        connect(btn_minus, "clicked", on_stepper_minus as *const c_void, st as *mut c_void);
        connect(btn_plus, "clicked", on_stepper_plus as *const c_void, st as *mut c_void);
        connect(entry, "activate", on_stepper_commit as *const c_void, st as *mut c_void);
        connect(entry, "focus-out-event", on_stepper_focus_out as *const c_void, st as *mut c_void);
        connect(entry, "scroll-event", on_stepper_scroll as *const c_void, st as *mut c_void);
        connect(ebox, "scroll-event", on_stepper_scroll as *const c_void, st as *mut c_void);
        (ebox, st)
    }
}

extern "C" fn on_stepper_minus(_btn: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut StepperState) };
    st.bump(-st.step);
}

extern "C" fn on_stepper_plus(_btn: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut StepperState) };
    st.bump(st.step);
}

extern "C" fn on_stepper_commit(_entry: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut StepperState) };
    st.sync_from_entry();
}

extern "C" fn on_stepper_focus_out(_entry: *mut c_void, _ev: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut StepperState) };
    st.sync_from_entry();
    0
}

extern "C" fn on_stepper_scroll(_w: *mut c_void, ev: *mut GdkEventScroll, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut StepperState) };
    let e = unsafe { &*ev };
    match e.direction {
        GDK_SCROLL_UP => { st.bump(st.step); 1 }
        GDK_SCROLL_DOWN => { st.bump(-st.step); 1 }
        GDK_SCROLL_SMOOTH => {
            if e.delta_y < -0.05 { st.bump(st.step); 1 }
            else if e.delta_y > 0.05 { st.bump(-st.step); 1 }
            else { 0 }
        }
        _ => 0,
    }
}

struct NavEntry {
    page: NavPage,
    row: *mut c_void,
}

struct NavSection {
    name: &'static str,
    row: *mut c_void,
}

struct App {
    window: *mut c_void,
    hover_resize_edge: Option<c_int>,
    search_entry: *mut c_void,
    search_keycap: *mut c_void,
    search_clear_btn: *mut c_void,
    nav_list: *mut c_void,
    nav_entries: Vec<NavEntry>,
    nav_sections: Vec<NavSection>,
    stack: *mut c_void,
    pane_title: *mut c_void,
    footer_bar: *mut c_void,
    active_page: &'static str,
    ipc_listener: Option<UnixListener>,
    ipc_sock_path: String,

    updating_ui: bool,

    // Sound widgets & state
    vol_scale: *mut c_void,
    vol_val_lbl: *mut c_void,
    mute_btn: *mut c_void,
    mic_vol_scale: *mut c_void,
    mic_vol_val_lbl: *mut c_void,
    mic_mute_btn: *mut c_void,
    out_combo: *mut c_void,
    in_combo: *mut c_void,
    chime_btn: *mut c_void,
    mic_test_btn: *mut c_void,
    mic_bar: *mut c_void,
    mic_pct_lbl: *mut c_void,
    mic_err_lbl: *mut c_void,

    cards: Vec<CardInfo>,
    outputs: Vec<PcmDevice>,
    inputs: Vec<PcmDevice>,
    mix_card: Option<u32>,
    vol: VolumeState,
    mic_vol: VolumeState,
    mic_gain_packed: Arc<AtomicU32>,
    target_is_auto: bool,
    target: Option<(u32, u32)>,
    capture_target: Option<(u32, u32)>,
    last_out_sig: String,
    last_in_sig: String,
    playing_chime: Arc<AtomicBool>,
    mic_stop: Option<Arc<AtomicBool>>,
    mic_hear: Arc<AtomicBool>,
    mic_level_milli: Arc<AtomicU32>,
    mic_status: Arc<Mutex<String>>,

    // Dictation (YapYap) widgets & state
    yy_cfg: YapYapConfig,
    yy_state_pill: *mut c_void,
    yy_daemon_sw: *mut c_void,
    yy_autostart_sw: *mut c_void,
    yy_url_entry: *mut c_void,
    yy_token_entry: *mut c_void,
    yy_test_btn: *mut c_void,
    yy_test_lbl: *mut c_void,
    yy_seg_remote: *mut c_void,
    yy_seg_local: *mut c_void,
    yy_remote_box: *mut c_void,
    yy_local_box: *mut c_void,
    yy_local_model_combo: *mut c_void,
    yy_local_status_lbl: *mut c_void,
    yy_local_dl_btn: *mut c_void,
    yy_local_dl_bar: *mut c_void,
    yy_dl_prog: Arc<Mutex<DownloadProgress>>,
    yy_chord_btn: *mut c_void,
    yy_chord_recording: bool,
    yy_chord_held: Vec<String>,
    yy_chord_captured: Vec<String>,
    yy_mic_combo: *mut c_void,
    yy_mode_combo: *mut c_void,
    yy_duck_sw: *mut c_void,
    yy_duck_scale: *mut c_void,
    yy_duck_val_lbl: *mut c_void,
    yy_last_lbl: *mut c_void,
    yy_testing: Arc<AtomicBool>,
    yy_test_result: Arc<Mutex<Option<(bool, String)>>>,

    // Keyboard & Mouse widgets & state
    inp: InputSettings,
    kb_layout_combo: *mut c_void,
    kb_variant_combo: *mut c_void,
    kb_caps_combo: *mut c_void,
    kb_swap_win_sw: *mut c_void,
    kb_swap_ctl_sw: *mut c_void,
    kb_rate_step: *mut StepperState,
    kb_delay_step: *mut StepperState,
    kb_numlock_sw: *mut c_void,

    ms_accel_combo: *mut c_void,
    ms_speed_scale: *mut c_void,
    ms_speed_lbl: *mut c_void,
    ms_scroll_scale: *mut c_void,
    ms_scroll_lbl: *mut c_void,
    ms_natural_sw: *mut c_void,
    ms_left_sw: *mut c_void,
    ms_middle_sw: *mut c_void,
    ms_dblclick_step: *mut StepperState,

    // Display & DDC/CI widgets & state
    disp: DisplayInfo,
    disp_mode_combo: *mut c_void,
    disp_scale_combo: *mut c_void,
    ddc_mon: Option<DdcMonitor>,
    ddc_status_lbl: *mut c_void,
    ddc_rescan_btn: *mut c_void,
    ddc_bright_row: *mut c_void,
    ddc_bright_scale: *mut c_void,
    ddc_bright_lbl: *mut c_void,
    ddc_contrast_row: *mut c_void,
    ddc_contrast_scale: *mut c_void,
    ddc_contrast_lbl: *mut c_void,
    ddc_sharp_row: *mut c_void,
    ddc_sharp_scale: *mut c_void,
    ddc_sharp_lbl: *mut c_void,
    ddc_vol_row: *mut c_void,
    ddc_vol_scale: *mut c_void,
    ddc_vol_lbl: *mut c_void,
    ddc_color_row: *mut c_void,
    ddc_color_combo: *mut c_void,
    ddc_input_row: *mut c_void,
    ddc_input_combo: *mut c_void,
    ddc_probing: Arc<AtomicBool>,
    ddc_probe_result: Arc<Mutex<Option<Option<DdcMonitor>>>>,
    ddc_pending_writes: HashMap<u8, (u16, Instant)>,

    // Appearance widgets & state
    app_icon_seg_color: *mut c_void,
    app_icon_seg_mono: *mut c_void,
    app_icon_mono: bool,

    // Font smoothing widgets & state
    font_cfg: FontSmoothingConfig,
    font_preset_combo: *mut c_void,
    font_aa_sw: *mut c_void,
    font_hint_sw: *mut c_void,
    font_hintstyle_combo: *mut c_void,
    font_rgba_combo: *mut c_void,
    font_lcd_combo: *mut c_void,
    font_interp_combo: *mut c_void,
    font_autohint_sw: *mut c_void,
    font_bitmap_sw: *mut c_void,
    font_note_lbl: *mut c_void,

    // Time, Date, Location & NTP widgets & state
    time_cfg: TimeConfig,
    time_clock_lbl: *mut c_void,
    time_date_lbl: *mut c_void,
    time_tz_sub_lbl: *mut c_void,
    time_auto_tz_sw: *mut c_void,
    time_loc_lbl: *mut c_void,
    time_detect_btn: *mut c_void,
    time_tz_combo: *mut c_void,
    time_tz_loaded: bool,
    time_24h_sw: *mut c_void,
    time_ntp_sw: *mut c_void,
    time_ntp_entry: *mut c_void,
    time_sync_btn: *mut c_void,
    time_sync_lbl: *mut c_void,
    time_manual_date_entry: *mut c_void,
    time_manual_time_entry: *mut c_void,
    time_manual_btn: *mut c_void,
    time_ntp_busy: Arc<AtomicBool>,
    time_ntp_result: Arc<Mutex<Option<Result<time_ntp::NtpResult, String>>>>,
    time_geo_busy: Arc<AtomicBool>,
    time_geo_result: Arc<Mutex<Option<Result<time_ntp::GeoLocation, String>>>>,

    // Network Drives & Discovery (SMB2/3 + Bonjour/mDNS + WS-Discovery)
    net_mounts_box: *mut c_void,
    net_mounts_meta_lbl: *mut c_void,
    net_hosts_box: *mut c_void,
    net_disc_meta_lbl: *mut c_void,
    net_scan_btn: *mut c_void,
    net_modal_overlay: *mut c_void,
    net_shares_wrap: *mut c_void,
    net_shares_hdr: *mut c_void,
    net_shares_box: *mut c_void,
    net_host_entry: *mut c_void,
    net_share_entry: *mut c_void,
    net_seg_guest: *mut c_void,
    net_seg_user: *mut c_void,
    net_creds_box: *mut c_void,
    net_user_entry: *mut c_void,
    net_pass_entry: *mut c_void,
    net_pass_visible: bool,
    net_guest_mode: bool,
    net_auto_sw: *mut c_void,
    net_browse_btn: *mut c_void,
    net_mount_btn: *mut c_void,
    net_status_lbl: *mut c_void,
    net_busy: Arc<AtomicBool>,
    net_mounts_cache: Vec<netfs::MountEntry>,
    net_hosts_cache: Vec<netfs::DiscoveredHost>,
    net_mounts_result: Arc<Mutex<Option<Result<Vec<netfs::MountEntry>, String>>>>,
    net_hosts_result: Arc<Mutex<Option<Result<Vec<netfs::DiscoveredHost>, String>>>>,
    net_shares_result: Arc<Mutex<Option<Result<netfs::SharesResult, String>>>>,
    net_action_result: Arc<Mutex<Option<Result<String, String>>>>,
    net_loaded_once: bool,
    net_modal_open: bool,

    // System & Sensors widgets & state
    rapl: RaplTracker,
    sys_os_lbl: *mut c_void,
    sys_kernel_lbl: *mut c_void,
    sys_cpu_lbl: *mut c_void,
    sys_uptime_lbl: *mut c_void,
    bento_temp_val: *mut c_void,
    bento_temp_sub: *mut c_void,
    bento_temp_bar: *mut c_void,
    bento_pwr_val: *mut c_void,
    bento_pwr_sub: *mut c_void,
    bento_pwr_bar: *mut c_void,
    bento_mem_val: *mut c_void,
    bento_mem_sub: *mut c_void,
    bento_mem_bar: *mut c_void,
    bento_nvme_val: *mut c_void,
    bento_nvme_sub: *mut c_void,
    bento_nvme_bar: *mut c_void,
    bento_board_card: *mut c_void,
    bento_board_box: *mut c_void,
}

fn set_status(_app: &App, _msg: &str) {
    // Bottom taskbar status text removed per user design; feedback stays inline in each page.
}

fn set_pill(w: *mut c_void, text: &str, variant: &str) {
    set_label(w, text);
    for c in ["sh-pill-neutral", "sh-pill-success", "sh-pill-warn", "sh-pill-danger", "sh-pill-info"] {
        remove_class(w, c);
    }
    add_class(w, variant);
}

fn page_has_save_cta(page_id: &str) -> bool {
    matches!(page_id, "dictation" | "keyboard" | "mouse" | "fonts" | "display" | "time")
}

fn ensure_timezones_loaded(app: &mut App) {
    if app.time_tz_loaded {
        return;
    }
    app.time_tz_loaded = true;
    let cur_tz = time_ntp::current_timezone();
    app.updating_ui = true;
    unsafe { gtk_combo_box_text_remove_all(app.time_tz_combo) };
    for tz in time_ntp::list_timezones() {
        combo_append(app.time_tz_combo, &tz, &tz);
    }
    set_combo_id(app.time_tz_combo, &cur_tz);
    app.updating_ui = false;
}

fn update_footer_cta(app: &mut App, page_id: &'static str) {
    app.active_page = page_id;
    match page_id {
        "sound" => refresh_sound(app),
        "dictation" => refresh_yapyap_state(app),
        "sensors" => refresh_sensors(app),
        "network" => {
            if !app.net_loaded_once {
                app.net_loaded_once = true;
                trigger_net_refresh(app, false);
            } else {
                trigger_net_mounts_refresh(app);
            }
        }
        "time" => {
            ensure_timezones_loaded(app);
            refresh_time_clock(app);
        }
        "display" => {
            if app.ddc_mon.is_none() {
                start_ddc_probe(app);
            }
        }
        "appearance" => {
            app.app_icon_mono = launcher::is_mono_icon_theme();
            sync_appearance_icon_mode(app);
        }
        _ => {}
    }
    unsafe {
        gtk_widget_set_visible(app.footer_bar, if page_has_save_cta(page_id) { 1 } else { 0 });
        gtk_widget_queue_draw(app.window);
    }
}

fn select_page(app: &mut App, page_id: &str) {
    let open_connect = page_id == "network-add" || page_id == "connect";
    let target = match page_id {
        "input" => "keyboard",
        "audio" => "sound",
        "yapyap" | "voice" => "dictation",
        "system" => "sensors",
        "smb" | "shares" | "drives" | "lan" | "cifs" | "network-add" | "connect" => "network",
        "clock" | "date" | "location" | "ntp" => "time",
        "theme" | "icons" | "icon" | "wallpaper" => "appearance",
        "font" | "smoothing" => "fonts",
        other => other,
    };
    if let Some(page) = app.nav_entries.iter().find(|e| e.page.id == target).map(|e| (e.page, e.row)) {
        let id_c = cstr(page.0.id);
        unsafe {
            gtk_list_box_select_row(app.nav_list, page.1);
            gtk_stack_set_visible_child_name(app.stack, id_c.as_ptr());
        }
        set_label(app.pane_title, page.0.title);
        update_footer_cta(app, page.0.id);
        if open_connect {
            open_net_modal(app, None, None);
        }
    }
}

// ---------------- Appearance Logic ----------------

fn sync_appearance_icon_mode(app: &App) {
    if app.app_icon_mono {
        remove_class(app.app_icon_seg_color, "seg-active");
        add_class(app.app_icon_seg_mono, "seg-active");
    } else {
        add_class(app.app_icon_seg_color, "seg-active");
        remove_class(app.app_icon_seg_mono, "seg-active");
    }
}

fn apply_appearance_icon_theme(app: &mut App, mono: bool) {
    app.app_icon_mono = mono;
    sync_appearance_icon_mode(app);
    let next = launcher::set_icon_theme(mono);
    unsafe {
        let settings = gtk_settings_get_default();
        if !settings.is_null() {
            let prop = cstr("gtk-icon-theme-name");
            let val = cstr(next);
            g_object_set(settings, prop.as_ptr(), val.as_ptr(), ptr::null::<c_void>());
        }
    }
}

extern "C" fn on_app_icon_color_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    apply_appearance_icon_theme(app, false);
}

extern "C" fn on_app_icon_mono_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    apply_appearance_icon_theme(app, true);
}

extern "C" fn on_app_wallpaper_clicked(_btn: *mut c_void, _data: *mut c_void) {
    let exe = env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("ferrite-settings"));
    let _ = std::process::Command::new(exe)
        .arg("--wallpaper-picker")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

// ---------------- Network Drives & Discovery Logic ----------------

fn set_net_status(app: &App, msg: &str, kind: &str) {
    set_label(app.net_status_lbl, if msg.is_empty() { " " } else { msg });
    for c in ["sh-text-muted-sm", "sh-text-success", "sh-text-danger"] {
        remove_class(app.net_status_lbl, c);
    }
    add_class(app.net_status_lbl, kind);
}

fn sync_net_auth_mode(app: &App) {
    unsafe {
        if app.net_guest_mode {
            add_class(app.net_seg_guest, "seg-active");
            remove_class(app.net_seg_user, "seg-active");
            gtk_widget_set_visible(app.net_creds_box, 0);
        } else {
            remove_class(app.net_seg_guest, "seg-active");
            add_class(app.net_seg_user, "seg-active");
            gtk_widget_set_visible(app.net_creds_box, 1);
        }
    }
}

fn reset_net_password_field(app: &mut App) {
    app.net_pass_visible = false;
    set_entry_text(app.net_pass_entry, "");
    unsafe {
        gtk_entry_set_visibility(app.net_pass_entry, 0);
        let eye_ic = cstr("ferrite-eye-symbolic");
        gtk_entry_set_icon_from_icon_name(app.net_pass_entry, GTK_ENTRY_ICON_SECONDARY, eye_ic.as_ptr());
    }
}

fn open_net_modal(app: &mut App, prefill_host: Option<&str>, auto_browse_port: Option<u16>) {
    app.net_modal_open = true;
    app.net_guest_mode = true;
    sync_net_auth_mode(app);
    set_net_status(app, " ", "sh-text-muted-sm");
    clear_box(app.net_shares_box);
    set_entry_text(app.net_user_entry, "");
    reset_net_password_field(app);
    unsafe {
        gtk_widget_set_visible(app.net_shares_wrap, 0);
        gtk_switch_set_active(app.net_auto_sw, 0);
        if let Some(h) = prefill_host {
            set_entry_text(app.net_host_entry, h);
            set_entry_text(app.net_share_entry, "");
        } else {
            set_entry_text(app.net_host_entry, "");
            set_entry_text(app.net_share_entry, "");
        }
        gtk_widget_set_visible(app.net_modal_overlay, 1);
        gtk_widget_grab_focus(if prefill_host.is_some() {
            app.net_share_entry
        } else {
            app.net_host_entry
        });
    }
    if let (Some(h), Some(port)) = (prefill_host, auto_browse_port) {
        trigger_net_browse_shares(app, h.to_string(), port);
    }
}

fn close_net_modal(app: &mut App) {
    app.net_modal_open = false;
    reset_net_password_field(app);
    unsafe {
        gtk_widget_set_visible(app.net_modal_overlay, 0);
    }
}

extern "C" fn on_net_open_modal_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    open_net_modal(app, None, None);
}

extern "C" fn on_net_close_modal_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    close_net_modal(app);
}

extern "C" fn on_net_scrim_press(_w: *mut c_void, _ev: *mut GdkEventButton, data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    close_net_modal(app);
    1
}

extern "C" fn on_net_modal_card_press(_w: *mut c_void, _ev: *mut GdkEventButton, _data: *mut c_void) -> c_int {
    // Consume clicks inside the modal sheet so they don't bubble to the scrim
    1
}

fn trigger_net_mounts_refresh(app: &App) {
    let slot = app.net_mounts_result.clone();
    thread::spawn(move || {
        let res = netfs::list_mounts();
        if let Ok(mut g) = slot.lock() {
            *g = Some(res);
        }
    });
}

fn trigger_net_refresh(app: &App, active_scan: bool) {
    trigger_net_mounts_refresh(app);
    let hslot = app.net_hosts_result.clone();
    unsafe { gtk_widget_set_sensitive(app.net_scan_btn, 0) };
    if active_scan {
        set_label(app.net_disc_meta_lbl, "Scanning…");
    }
    thread::spawn(move || {
        let res = netfs::discover(active_scan);
        if let Ok(mut g) = hslot.lock() {
            *g = Some(res);
        }
    });
}

fn trigger_net_browse_shares(app: &App, host: String, port: u16) {
    if host.trim().is_empty() {
        set_net_status(app, "Enter a server hostname or IP first", "sh-text-danger");
        return;
    }
    let user = get_entry_text(app.net_user_entry);
    let pass = get_entry_text(app.net_pass_entry);
    let guest = app.net_guest_mode || (user.trim().is_empty() && pass.is_empty());
    let slot = app.net_shares_result.clone();
    set_net_status(app, &format!("Listing shares on {host}…"), "sh-text-muted-sm");
    clear_box(app.net_shares_box);
    unsafe {
        gtk_widget_set_visible(app.net_shares_wrap, 0);
        gtk_widget_set_sensitive(app.net_browse_btn, 0);
    }
    thread::spawn(move || {
        let res = netfs::list_shares(host.trim(), port, user.trim(), &pass, guest);
        if let Ok(mut g) = slot.lock() {
            *g = Some(res);
        }
    });
}

fn trigger_net_mount(
    app: &App,
    host: String,
    port: u16,
    share: String,
    user: String,
    pass: String,
    guest: bool,
    save: bool,
    auto_mount: bool,
) {
    if host.trim().is_empty() || share.trim().is_empty() {
        set_net_status(app, "Enter both server and share name", "sh-text-danger");
        return;
    }
    if app.net_busy.swap(true, Ordering::AcqRel) {
        return;
    }
    set_net_status(app, &format!("Mounting //{host}/{share}…"), "sh-text-muted-sm");
    unsafe { gtk_widget_set_sensitive(app.net_mount_btn, 0) };
    let aslot = app.net_action_result.clone();
    let mslot = app.net_mounts_result.clone();
    thread::spawn(move || {
        let res = match netfs::mount_share(
            host.trim(),
            port,
            share.trim().trim_matches('/'),
            user.trim(),
            &pass,
            guest,
            save,
            auto_mount,
        ) {
            Ok(m) => Ok(format!(
                "Mounted {} ({}{})",
                m.label,
                m.dialect,
                if m.encrypted { " · Encrypted" } else { "" }
            )),
            Err(e) => Err(e),
        };
        let mounts = netfs::list_mounts();
        if let Ok(mut g) = mslot.lock() {
            *g = Some(mounts);
        }
        if let Ok(mut g) = aslot.lock() {
            *g = Some(res);
        }
    });
}

fn parse_host_and_share(raw_host: &str, raw_share: &str) -> (String, u16, String) {
    let trimmed = raw_host
        .trim()
        .strip_prefix("smb://")
        .or_else(|| raw_host.trim().strip_prefix("//"))
        .unwrap_or(raw_host.trim());
    let mut parts = trimmed.splitn(2, '/');
    let hp = parts.next().unwrap_or("");
    let url_share = parts
        .next()
        .map(|s| s.trim_matches('/').to_string())
        .unwrap_or_default();
    let (host, port) = if let Some((h, p)) = hp.rsplit_once(':') {
        if let Ok(pn) = p.parse::<u16>() {
            (h.to_string(), pn)
        } else {
            (hp.to_string(), 445)
        }
    } else {
        (hp.to_string(), 445)
    };
    let share = if !raw_share.trim().is_empty() {
        raw_share.trim().trim_matches('/').to_string()
    } else {
        url_share
    };
    (host, port, share)
}

struct NetRowPayload {
    app: *mut App,
    arg1: String,
    arg2: String,
    port: u16,
}

extern "C" fn drop_net_payload(p: *mut c_void) {
    if !p.is_null() {
        unsafe { drop(Box::from_raw(p as *mut NetRowPayload)) };
    }
}

unsafe fn attach_net_click(btn: *mut c_void, cb: *const c_void, payload: NetRowPayload) {
    let raw = Box::into_raw(Box::new(payload)) as *mut c_void;
    unsafe {
        let key = cstr("ferrite-net-payload");
        g_object_set_data_full(btn, key.as_ptr(), raw, Some(drop_net_payload));
        connect(btn, "clicked", cb, raw);
    }
}

extern "C" fn on_net_open_mount_clicked(_btn: *mut c_void, data: *mut c_void) {
    let p = unsafe { &*(data as *const NetRowPayload) };
    let _ = std::process::Command::new("thunar")
        .arg(&p.arg1)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

extern "C" fn on_net_unmount_clicked(_btn: *mut c_void, data: *mut c_void) {
    let p = unsafe { &*(data as *const NetRowPayload) };
    let app = unsafe { &mut *p.app };
    let target = p.arg1.clone();
    set_net_status(app, "Unmounting…", "sh-text-muted-sm");
    let aslot = app.net_action_result.clone();
    let mslot = app.net_mounts_result.clone();
    thread::spawn(move || {
        let res = netfs::unmount_share(&target);
        let mounts = netfs::list_mounts();
        if let Ok(mut g) = mslot.lock() {
            *g = Some(mounts);
        }
        if let Ok(mut g) = aslot.lock() {
            *g = Some(res);
        }
    });
}

extern "C" fn on_net_remount_clicked(_btn: *mut c_void, data: *mut c_void) {
    let p = unsafe { &*(data as *const NetRowPayload) };
    let app = unsafe { &mut *p.app };
    trigger_net_mount(
        app,
        p.arg1.clone(),
        p.port,
        p.arg2.clone(),
        String::new(),
        String::new(),
        true,
        false,
        true,
    );
}

extern "C" fn on_net_forget_clicked(_btn: *mut c_void, data: *mut c_void) {
    let p = unsafe { &*(data as *const NetRowPayload) };
    let app = unsafe { &mut *p.app };
    let id = p.arg1.clone();
    set_net_status(app, "Removing saved drive…", "sh-text-muted-sm");
    let aslot = app.net_action_result.clone();
    let mslot = app.net_mounts_result.clone();
    thread::spawn(move || {
        let res = netfs::forget_share(&id);
        let mounts = netfs::list_mounts();
        if let Ok(mut g) = mslot.lock() {
            *g = Some(mounts);
        }
        if let Ok(mut g) = aslot.lock() {
            *g = Some(res);
        }
    });
}

extern "C" fn on_net_auto_toggled(sw: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let p = unsafe { &*(data as *const NetRowPayload) };
    let app = unsafe { &mut *p.app };
    let id = p.arg1.clone();
    let on = unsafe { gtk_switch_get_active(sw) != 0 };
    let aslot = app.net_action_result.clone();
    let mslot = app.net_mounts_result.clone();
    thread::spawn(move || {
        let res = netfs::set_auto_mount(&id, on).map(|_| {
            if on {
                "Auto-mount enabled".to_string()
            } else {
                "Auto-mount disabled".to_string()
            }
        });
        let mounts = netfs::list_mounts();
        if let Ok(mut g) = mslot.lock() {
            *g = Some(mounts);
        }
        if let Ok(mut g) = aslot.lock() {
            *g = Some(res);
        }
    });
}

extern "C" fn on_net_host_browse_clicked(_btn: *mut c_void, data: *mut c_void) {
    let p = unsafe { &*(data as *const NetRowPayload) };
    let app = unsafe { &mut *p.app };
    open_net_modal(app, Some(&p.arg1), Some(p.port));
}

extern "C" fn on_net_share_pick_clicked(_btn: *mut c_void, data: *mut c_void) {
    let p = unsafe { &*(data as *const NetRowPayload) };
    let app = unsafe { &mut *p.app };
    set_entry_text(app.net_host_entry, &p.arg1);
    set_entry_text(app.net_share_entry, &p.arg2);
    reset_net_password_field(app);
}

extern "C" fn on_net_scan_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    trigger_net_refresh(app, true);
}

extern "C" fn on_net_guest_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    app.net_guest_mode = true;
    sync_net_auth_mode(app);
}

extern "C" fn on_net_user_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    app.net_guest_mode = false;
    sync_net_auth_mode(app);
}

extern "C" fn on_net_pass_eye_press(
    entry: *mut c_void,
    pos: c_int,
    _ev: *mut c_void,
    data: *mut c_void,
) {
    if pos != GTK_ENTRY_ICON_SECONDARY {
        return;
    }
    let app = unsafe { &mut *(data as *mut App) };
    app.net_pass_visible = !app.net_pass_visible;
    unsafe {
        gtk_entry_set_visibility(entry, if app.net_pass_visible { 1 } else { 0 });
        let ic = cstr(if app.net_pass_visible {
            "ferrite-eye-off-symbolic"
        } else {
            "ferrite-eye-symbolic"
        });
        gtk_entry_set_icon_from_icon_name(entry, GTK_ENTRY_ICON_SECONDARY, ic.as_ptr());
    }
}

extern "C" fn on_net_browse_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    let (host, port, _) =
        parse_host_and_share(&get_entry_text(app.net_host_entry), &get_entry_text(app.net_share_entry));
    trigger_net_browse_shares(app, host, port);
}

extern "C" fn on_net_mount_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    let (host, port, share) =
        parse_host_and_share(&get_entry_text(app.net_host_entry), &get_entry_text(app.net_share_entry));
    let user = get_entry_text(app.net_user_entry);
    let pass = get_entry_text(app.net_pass_entry);
    let guest = app.net_guest_mode || (user.trim().is_empty() && pass.is_empty());
    let remember = unsafe { gtk_switch_get_active(app.net_auto_sw) != 0 };
    trigger_net_mount(app, host, port, share, user, pass, guest, remember, remember);
}

fn make_well_row(
    icon_name: &str,
    active_badge: bool,
    title: &str,
    subtitle: &str,
    control: *mut c_void,
    first: bool,
) -> *mut c_void {
    unsafe {
        let row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
        add_class(row, "sh-well-row");
        if !first {
            add_class(row, "sh-well-row-sep");
        }
        let badge = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        add_class(badge, "sh-row-badge");
        if active_badge {
            add_class(badge, "sh-row-badge-active");
        }
        gtk_widget_set_valign(badge, GTK_ALIGN_CENTER);
        let ico = make_icon(icon_name, 16);
        gtk_widget_set_halign(ico, GTK_ALIGN_CENTER);
        gtk_widget_set_valign(ico, GTK_ALIGN_CENTER);
        gtk_box_pack_start(badge, ico, 1, 1, 0);
        gtk_box_pack_start(row, badge, 0, 0, 0);

        let text_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 2);
        gtk_widget_set_valign(text_col, GTK_ALIGN_CENTER);
        let t_lbl = make_label(title, "sh-row-title");
        gtk_box_pack_start(text_col, t_lbl, 0, 0, 0);
        if !subtitle.is_empty() {
            let s_lbl = make_label(subtitle, "sh-row-subtitle");
            gtk_box_pack_start(text_col, s_lbl, 0, 0, 0);
        }
        gtk_box_pack_start(row, text_col, 1, 1, 0);
        gtk_widget_set_valign(control, GTK_ALIGN_CENTER);
        gtk_box_pack_end(row, control, 0, 0, 0);
        row
    }
}

fn make_group_sep() -> *mut c_void {
    unsafe {
        let sep = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(sep, "sh-grp-sep");
        gtk_widget_set_size_request(sep, 1, -1);
        sep
    }
}

fn rebuild_net_unified_ui(app: *mut App) {
    let app_ref = unsafe { &*app };
    clear_box(app_ref.net_mounts_box);
    clear_box(app_ref.net_hosts_box);
    let mounts = &app_ref.net_mounts_cache;
    let hosts = &app_ref.net_hosts_cache;

    let mounts_meta = match mounts.len() {
        0 => String::new(),
        1 => "1 share".to_string(),
        n => format!("{n} shares"),
    };
    set_label(app_ref.net_mounts_meta_lbl, &mounts_meta);

    let hosts_meta = match hosts.len() {
        0 => String::new(),
        1 => "1 server".to_string(),
        n => format!("{n} servers"),
    };
    set_label(app_ref.net_disc_meta_lbl, &hosts_meta);

    unsafe {
        // ---- Section 1: Mounted / Saved Shares ----
        if mounts.is_empty() {
            let box_v = gtk_box_new(GTK_ORIENTATION_VERTICAL, 4);
            add_class(box_v, "sh-empty-well");
            gtk_widget_set_halign(box_v, GTK_ALIGN_CENTER);

            let ttl = make_label("No shares connected", "sh-empty-title");
            gtk_widget_set_halign(ttl, GTK_ALIGN_CENTER);
            let sub = make_label("Press + or connect to a server below", "sh-empty-sub");
            gtk_widget_set_halign(sub, GTK_ALIGN_CENTER);

            gtk_box_pack_start(box_v, ttl, 0, 0, 0);
            gtk_box_pack_start(box_v, sub, 0, 0, 0);
            gtk_box_pack_start(app_ref.net_mounts_box, box_v, 0, 0, 0);
        } else {
            for (idx, m) in mounts.iter().enumerate() {
                // Resolve discovered hostname for this share's host IP if available
                let resolved_name = hosts
                    .iter()
                    .find(|h| {
                        h.address == m.host
                            || h.hostname.eq_ignore_ascii_case(&m.host)
                            || h.name.eq_ignore_ascii_case(&m.host)
                    })
                    .map(|h| h.name.as_str())
                    .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(&m.host));

                let host_str = match resolved_name {
                    Some(name) => format!("{name} · {}", m.host),
                    None => m.host.clone(),
                };
                let sub = if m.mounted {
                    host_str
                } else if let Some(ref e) = m.error {
                    format!("{host_str} · {e}")
                } else {
                    format!("{host_str} · Unmounted")
                };

                // Aligned right-hand columns: [ Auto-mount on login  (switch) ]  [ Open | Unmount | Delete ]
                let right_cols = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 16);

                let auto_col = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
                gtk_widget_set_size_request(auto_col, 178, -1);
                gtk_widget_set_halign(auto_col, GTK_ALIGN_END);
                gtk_widget_set_valign(auto_col, GTK_ALIGN_CENTER);
                let auto_lbl = make_label("Auto-mount on login", "sh-net-auto-lbl");
                gtk_widget_set_valign(auto_lbl, GTK_ALIGN_CENTER);
                let sw = gtk_switch_new();
                gtk_switch_set_active(sw, if m.auto_mount { 1 } else { 0 });
                gtk_widget_set_valign(sw, GTK_ALIGN_CENTER);
                let raw = Box::into_raw(Box::new(NetRowPayload {
                    app,
                    arg1: m.id.clone(),
                    arg2: String::new(),
                    port: m.port,
                })) as *mut c_void;
                let key = cstr("ferrite-net-auto");
                g_object_set_data_full(sw, key.as_ptr(), raw, Some(drop_net_payload));
                connect(sw, "notify::active", on_net_auto_toggled as *const c_void, raw);
                gtk_box_pack_end(auto_col, sw, 0, 0, 0);
                gtk_box_pack_end(auto_col, auto_lbl, 0, 0, 0);
                gtk_box_pack_start(right_cols, auto_col, 0, 0, 0);

                // Unified joined button group: Open | Unmount | Delete (fixed 196px width for column alignment)
                let btn_grp = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
                add_class(btn_grp, "sh-btn-group");
                attach_squircle(btn_grp, SquircleKind::Button);
                gtk_widget_set_size_request(btn_grp, 196, 30);
                gtk_widget_set_valign(btn_grp, GTK_ALIGN_CENTER);

                if m.mounted {
                    let open_btn = make_icon_button("folder-symbolic", "Open", Some("sh-grp-btn"));
                    gtk_widget_set_size_request(open_btn, 76, -1);
                    attach_net_click(
                        open_btn,
                        on_net_open_mount_clicked as *const c_void,
                        NetRowPayload {
                            app,
                            arg1: m.mount_point.clone(),
                            arg2: String::new(),
                            port: m.port,
                        },
                    );
                    let um_btn = make_icon_button("", "Unmount", Some("sh-grp-btn"));
                    gtk_widget_set_size_request(um_btn, 82, -1);
                    attach_net_click(
                        um_btn,
                        on_net_unmount_clicked as *const c_void,
                        NetRowPayload {
                            app,
                            arg1: m.id.clone(),
                            arg2: String::new(),
                            port: m.port,
                        },
                    );
                    gtk_box_pack_start(btn_grp, open_btn, 0, 0, 0);
                    gtk_box_pack_start(btn_grp, make_group_sep(), 0, 0, 0);
                    gtk_box_pack_start(btn_grp, um_btn, 1, 1, 0);
                } else {
                    let m_btn = make_icon_button("", "Mount", Some("sh-grp-btn"));
                    gtk_widget_set_size_request(m_btn, 159, -1);
                    attach_net_click(
                        m_btn,
                        on_net_remount_clicked as *const c_void,
                        NetRowPayload {
                            app,
                            arg1: m.host.clone(),
                            arg2: m.share.clone(),
                            port: m.port,
                        },
                    );
                    gtk_box_pack_start(btn_grp, m_btn, 1, 1, 0);
                }

                let del_btn = gtk_button_new();
                add_class(del_btn, "sh-grp-btn");
                add_class(del_btn, "sh-grp-btn-danger");
                gtk_button_set_image(del_btn, make_icon("user-trash-symbolic", 14));
                gtk_widget_set_size_request(del_btn, 34, -1);
                let dtip = cstr("Delete share");
                gtk_widget_set_tooltip_text(del_btn, dtip.as_ptr());
                attach_net_click(
                    del_btn,
                    on_net_forget_clicked as *const c_void,
                    NetRowPayload {
                        app,
                        arg1: m.id.clone(),
                        arg2: String::new(),
                        port: m.port,
                    },
                );
                gtk_box_pack_start(btn_grp, make_group_sep(), 0, 0, 0);
                gtk_box_pack_start(btn_grp, del_btn, 0, 0, 0);

                gtk_box_pack_start(right_cols, btn_grp, 0, 0, 0);

                let share_title = if m.share.is_empty() { m.label.as_str() } else { m.share.as_str() };
                gtk_box_pack_start(
                    app_ref.net_mounts_box,
                    make_well_row("folder-symbolic", m.mounted, share_title, &sub, right_cols, idx == 0),
                    0,
                    0,
                    0,
                );
            }
        }
        gtk_widget_show_all(app_ref.net_mounts_box);

        // ---- Section 2: Discovered LAN Servers ----
        if hosts.is_empty() {
            let box_v = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
            add_class(box_v, "sh-empty-well");
            gtk_widget_set_halign(box_v, GTK_ALIGN_CENTER);

            let ico = make_icon("network-wired-symbolic", 32);
            add_class(ico, "sh-empty-ico");
            gtk_widget_set_halign(ico, GTK_ALIGN_CENTER);
            gtk_widget_set_margin_bottom(ico, 2);

            let ttl = make_label("No servers discovered", "sh-empty-title");
            gtk_widget_set_halign(ttl, GTK_ALIGN_CENTER);
            let sub = make_label("Click Rescan to search your local network", "sh-empty-sub");
            gtk_widget_set_halign(sub, GTK_ALIGN_CENTER);

            gtk_box_pack_start(box_v, ico, 0, 0, 0);
            gtk_box_pack_start(box_v, ttl, 0, 0, 0);
            gtk_box_pack_start(box_v, sub, 0, 0, 0);
            gtk_box_pack_start(app_ref.net_hosts_box, box_v, 0, 0, 0);
        } else {
            for (idx, h) in hosts.iter().enumerate() {
                let title = if !h.name.is_empty() {
                    h.name.as_str()
                } else if !h.hostname.is_empty() {
                    h.hostname.as_str()
                } else {
                    h.address.as_str()
                };
                let sub = if !h.address.is_empty() && h.address != title {
                    h.address.as_str()
                } else {
                    ""
                };
                let target = if !h.address.is_empty() {
                    h.address.clone()
                } else {
                    h.hostname.clone()
                };
                let browse_btn = make_icon_button("pan-end-symbolic", "Connect", None);
                add_class(browse_btn, "sh-compact-btn");
                attach_squircle(browse_btn, SquircleKind::Button);
                attach_net_click(
                    browse_btn,
                    on_net_host_browse_clicked as *const c_void,
                    NetRowPayload {
                        app,
                        arg1: target,
                        arg2: String::new(),
                        port: h.port,
                    },
                );
                gtk_box_pack_start(
                    app_ref.net_hosts_box,
                    make_well_row("network-server-symbolic", false, title, sub, browse_btn, idx == 0),
                    0,
                    0,
                    0,
                );
            }
        }
        gtk_widget_show_all(app_ref.net_hosts_box);
    }
}

fn rebuild_net_shares_ui(app: *mut App, res: &netfs::SharesResult) {
    let app_ref = unsafe { &*app };
    clear_box(app_ref.net_shares_box);
    unsafe {
        if res.shares.is_empty() {
            gtk_widget_set_visible(app_ref.net_shares_hdr, 0);
            let row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
            add_class(row, "sh-shares-empty");

            let badge = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
            add_class(badge, "sh-shares-empty-badge");
            gtk_widget_set_valign(badge, GTK_ALIGN_CENTER);
            let ico = make_icon("ferrite-eye-off-symbolic", 14);
            gtk_widget_set_halign(ico, GTK_ALIGN_CENTER);
            gtk_widget_set_valign(ico, GTK_ALIGN_CENTER);
            gtk_box_pack_start(badge, ico, 1, 1, 0);
            gtk_box_pack_start(row, badge, 0, 0, 0);

            let txt = gtk_box_new(GTK_ORIENTATION_VERTICAL, 2);
            gtk_widget_set_valign(txt, GTK_ALIGN_CENTER);
            let title = make_label("No visible shares", "sh-shares-empty-title");
            let sub = make_label(
                "Shares may be hidden or require authentication. Enter a share name below to connect directly.",
                "sh-shares-empty-sub",
            );
            gtk_label_set_line_wrap(sub, 1);
            gtk_label_set_max_width_chars(sub, 42);
            gtk_box_pack_start(txt, title, 0, 0, 0);
            gtk_box_pack_start(txt, sub, 0, 0, 0);
            gtk_box_pack_start(row, txt, 1, 1, 0);

            gtk_box_pack_start(app_ref.net_shares_box, row, 0, 0, 0);
        } else {
            let title = format!(
                "Available shares · {}{}",
                res.dialect,
                if res.encrypted { " · Encrypted" } else { "" }
            );
            set_label(app_ref.net_shares_hdr, &title);
            gtk_widget_set_visible(app_ref.net_shares_hdr, 1);

            let rows_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
            let mut chip_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
            let mut row_est_px: usize = 0;
            let mut row_items: usize = 0;
            const MAX_ROW_PX: usize = 368;

            for s in &res.shares {
                let est_px = 52 + s.name.chars().count() * 8;
                if row_items > 0 && row_est_px + 6 + est_px > MAX_ROW_PX {
                    gtk_box_pack_start(rows_box, chip_row, 0, 0, 0);
                    chip_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
                    row_est_px = 0;
                    row_items = 0;
                }
                let chip = make_icon_button("folder-symbolic", &s.name, None);
                add_class(chip, "sh-compact-btn");
                if !s.comment.is_empty() {
                    let tip = cstr(&s.comment);
                    gtk_widget_set_tooltip_text(chip, tip.as_ptr());
                }
                attach_squircle(chip, SquircleKind::Button);
                attach_net_click(
                    chip,
                    on_net_share_pick_clicked as *const c_void,
                    NetRowPayload {
                        app,
                        arg1: res.host.clone(),
                        arg2: s.name.clone(),
                        port: 445,
                    },
                );
                gtk_box_pack_start(chip_row, chip, 0, 0, 0);
                row_est_px += if row_items > 0 { 6 + est_px } else { est_px };
                row_items += 1;
            }
            if row_items > 0 {
                gtk_box_pack_start(rows_box, chip_row, 0, 0, 0);
            }
            gtk_box_pack_start(app_ref.net_shares_box, rows_box, 0, 0, 0);
        }
        gtk_widget_show_all(app_ref.net_shares_box);
        gtk_widget_set_visible(app_ref.net_shares_wrap, 1);
    }
}

fn poll_netfs(app: &mut App) {
    let app_ptr = app as *mut App;
    let mut dirty = false;
    if let Some(res) = app.net_mounts_result.lock().ok().and_then(|mut g| g.take()) {
        app.net_mounts_cache = res.unwrap_or_default();
        dirty = true;
    }
    if let Some(res) = app.net_hosts_result.lock().ok().and_then(|mut g| g.take()) {
        unsafe { gtk_widget_set_sensitive(app.net_scan_btn, 1) };
        app.net_hosts_cache = res.unwrap_or_default();
        dirty = true;
    }
    if dirty {
        rebuild_net_unified_ui(app_ptr);
    }
    if let Some(res) = app.net_shares_result.lock().ok().and_then(|mut g| g.take()) {
        unsafe { gtk_widget_set_sensitive(app.net_browse_btn, 1) };
        match res {
            Ok(sr) => {
                if sr.shares.is_empty() {
                    set_net_status(app, &format!("{} · No visible shares", sr.dialect), "sh-text-muted-sm");
                } else {
                    set_net_status(
                        app,
                        &format!(
                            "{} · {} {}",
                            sr.dialect,
                            sr.shares.len(),
                            if sr.shares.len() == 1 { "share" } else { "shares" }
                        ),
                        "sh-text-success",
                    );
                }
                rebuild_net_shares_ui(app_ptr, &sr);
            }
            Err(e) => {
                clear_box(app.net_shares_box);
                unsafe { gtk_widget_set_visible(app.net_shares_wrap, 0) };
                set_net_status(app, &e, "sh-text-danger");
            }
        }
    }
    if let Some(res) = app.net_action_result.lock().ok().and_then(|mut g| g.take()) {
        app.net_busy.store(false, Ordering::Release);
        unsafe { gtk_widget_set_sensitive(app.net_mount_btn, 1) };
        match res {
            Ok(msg) => {
                set_net_status(app, &msg, "sh-text-success");
                if app.net_modal_open && msg.starts_with("Mounted ") {
                    close_net_modal(app);
                }
            }
            Err(e) => set_net_status(app, &e, "sh-text-danger"),
        }
    }
}

// ---------------- Sound Logic ----------------

fn stop_mic(app: &mut App) {
    if let Some(flag) = app.mic_stop.take() {
        flag.store(true, Ordering::Release);
    }
    app.mic_level_milli.store(0, Ordering::Release);
    if let Ok(mut s) = app.mic_status.lock() {
        s.clear();
    }
    set_icon_btn_label(app.mic_test_btn, "Test Microphone");
    remove_class(app.mic_test_btn, "destructive-action");
}

fn start_mic(app: &mut App) {
    let Some((card, dev)) = app.capture_target else {
        set_status(app, "No microphone capture device detected");
        return;
    };
    stop_mic(app);
    let stop = Arc::new(AtomicBool::new(false));
    app.mic_stop = Some(stop.clone());
    if let Ok(mut s) = app.mic_status.lock() {
        *s = format!("Opening hw:{card},{dev}...");
    }
    set_icon_btn_label(app.mic_test_btn, "Stop Test");
    add_class(app.mic_test_btn, "destructive-action");
    audio::spawn_mic_monitor(
        card,
        dev,
        stop,
        app.mic_hear.clone(),
        app.mic_gain_packed.clone(),
        app.mic_level_milli.clone(),
        app.mic_status.clone(),
    );
}

fn refresh_sound(app: &mut App) {
    app.cards = audio::parse_cards();
    let (outs, ins) = audio::parse_pcm_devices(&app.cards);
    app.outputs = outs;
    app.inputs = ins;
    app.mix_card = app.cards.iter().find(|c| c.driver == "FerriteMix").map(|c| c.number);

    let (is_auto, target) = audio::read_mix_target();
    app.target_is_auto = is_auto;
    app.target = target;
    app.capture_target = audio::read_asound_capture_target()
        .filter(|&(c, d)| app.inputs.iter().any(|i| i.card == c && i.device == d))
        .or_else(|| app.inputs.first().map(|i| (i.card, i.device)));
    app.vol = audio::read_volume_state(app.mix_card);
    app.mic_vol = audio::read_mic_volume_state(app.mix_card, app.capture_target.map(|(c, _)| c));
    app.mic_gain_packed.store(
        audio::pack_mic_gain(app.mic_vol.pct, app.mic_vol.muted, app.mic_vol.via_proc),
        Ordering::Release,
    );

    // Rebuild output dropdown only when devices/target change
    let mut out_sig = format!("a={is_auto}:{target:?}|");
    for o in &app.outputs {
        out_sig.push_str(&format!("{}:{}:{}|", o.spec(), o.card_name, o.pcm_name));
    }
    if out_sig != app.last_out_sig {
        app.last_out_sig = out_sig;
        app.updating_ui = true;
        unsafe { gtk_combo_box_text_remove_all(app.out_combo) };
        let auto_txt = match app.target {
            Some((tc, td)) => app
                .outputs
                .iter()
                .find(|o| o.card == tc && o.device == td)
                .map(|o| format!("Auto — {}", o.card_name))
                .unwrap_or_else(|| format!("Auto (hw:{tc},{td})")),
            None => "Auto (Best Available)".into(),
        };
        combo_append(app.out_combo, "auto", &auto_txt);
        for o in &app.outputs {
            combo_append(app.out_combo, &o.spec(), &o.display_label());
        }
        if app.target_is_auto {
            set_combo_id(app.out_combo, "auto");
        } else if let Some((tc, td)) = app.target {
            set_combo_id(app.out_combo, &format!("{tc},{td}"));
        }
        app.updating_ui = false;
    }

    // Rebuild input & yapyap mic dropdowns when devices change
    let mut in_sig = format!("c={:?}|", app.capture_target);
    for i in &app.inputs {
        in_sig.push_str(&format!("{}:{}:{}|", i.spec(), i.card_name, i.pcm_name));
    }
    if in_sig != app.last_in_sig {
        app.last_in_sig = in_sig;
        app.updating_ui = true;
        unsafe {
            gtk_combo_box_text_remove_all(app.in_combo);
            gtk_combo_box_text_remove_all(app.yy_mic_combo);
        }
        combo_append(app.yy_mic_combo, "", "System default");
        for i in &app.inputs {
            let short = format!("{} [hw:{}]", i.card_name, i.spec());
            combo_append(app.in_combo, &i.spec(), &short);
            combo_append(app.yy_mic_combo, &format!("hw:{}", i.spec()), &short);
        }
        if let Some((cc, cd)) = app.capture_target {
            set_combo_id(app.in_combo, &format!("{cc},{cd}"));
        } else {
            combo_append(app.in_combo, "none", "No microphones detected");
            set_combo_id(app.in_combo, "none");
        }
        set_combo_id(app.yy_mic_combo, &app.yy_cfg.capture_target);
        app.updating_ui = false;
    }

    // Sync volume controls
    app.updating_ui = true;
    unsafe {
        gtk_widget_set_sensitive(app.vol_scale, if app.vol.available { 1 } else { 0 });
        gtk_widget_set_sensitive(app.mute_btn, if app.vol.available { 1 } else { 0 });
        gtk_range_set_value(app.vol_scale, app.vol.pct as f64);
        let icon_name = if app.vol.muted || app.vol.pct == 0 {
            "ferrite-sound-muted-symbolic"
        } else {
            "ferrite-sound-symbolic"
        };
        gtk_button_set_image(app.mute_btn, make_icon(icon_name, 16));
    }
    if app.vol.muted {
        add_class(app.mute_btn, "muted");
    } else {
        remove_class(app.mute_btn, "muted");
    }
    let vtxt = if app.vol.muted {
        "Muted".into()
    } else {
        format!("{}%", app.vol.pct)
    };
    set_label(app.vol_val_lbl, &vtxt);

    // Sync microphone volume controls
    let has_mic = !app.inputs.is_empty() && app.mic_vol.available;
    unsafe {
        gtk_widget_set_sensitive(app.mic_vol_scale, if has_mic { 1 } else { 0 });
        gtk_widget_set_sensitive(app.mic_mute_btn, if has_mic { 1 } else { 0 });
        gtk_range_set_value(app.mic_vol_scale, app.mic_vol.pct as f64);
        let mic_icon = if app.mic_vol.muted || app.mic_vol.pct == 0 {
            "ferrite-mic-muted-symbolic"
        } else {
            "ferrite-mic-symbolic"
        };
        gtk_button_set_image(app.mic_mute_btn, make_icon(mic_icon, 16));
    }
    if app.mic_vol.muted {
        add_class(app.mic_mute_btn, "muted");
    } else {
        remove_class(app.mic_mute_btn, "muted");
    }
    let mvtxt = if app.mic_vol.muted {
        "Muted".into()
    } else {
        format!("{}%", app.mic_vol.pct)
    };
    set_label(app.mic_vol_val_lbl, &mvtxt);
    app.updating_ui = false;
}

fn poll_single_instance(app: &mut App) {
    let mut requested: Vec<String> = Vec::new();
    if let Some(ref listener) = app.ipc_listener {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
            let mut buf = String::new();
            let _ = stream.read_to_string(&mut buf);
            requested.push(buf.trim().to_string());
        }
    }
    if !requested.is_empty() {
        for req in requested {
            if !req.is_empty() && req != "present" {
                select_page(app, &req);
            }
        }
        unsafe { gtk_window_present(app.window) };
    }
}

fn start_ddc_probe(app: &mut App) {
    if app.ddc_probing.swap(true, Ordering::AcqRel) {
        return;
    }
    set_label(app.ddc_status_lbl, "Scanning DDC/CI buses...");
    unsafe { gtk_widget_set_sensitive(app.ddc_rescan_btn, 0) };
    let res_slot = app.ddc_probe_result.clone();
    thread::spawn(move || {
        let mon = ddc::probe_primary_monitor();
        if let Ok(mut g) = res_slot.lock() {
            *g = Some(mon);
        }
    });
}

fn apply_ddc_monitor_ui(app: &mut App, mon: Option<DdcMonitor>) {
    app.ddc_mon = mon.clone();
    app.updating_ui = true;
    unsafe {
        if let Some(ref m) = mon {
            set_label(app.ddc_status_lbl, &format!("Connected ({} · {})", m.bus_path, m.bus_name));
            if let Some(v) = m.brightness {
                gtk_widget_set_visible(app.ddc_bright_row, 1);
                gtk_range_set_range(app.ddc_bright_scale, 0.0, (v.max.max(1)) as f64);
                gtk_range_set_value(app.ddc_bright_scale, v.current as f64);
                set_label(app.ddc_bright_lbl, &format!("{}%", (v.current as u32 * 100) / (v.max.max(1) as u32)));
            } else {
                gtk_widget_set_visible(app.ddc_bright_row, 0);
            }
            if let Some(v) = m.contrast {
                gtk_widget_set_visible(app.ddc_contrast_row, 1);
                gtk_range_set_range(app.ddc_contrast_scale, 0.0, (v.max.max(1)) as f64);
                gtk_range_set_value(app.ddc_contrast_scale, v.current as f64);
                set_label(app.ddc_contrast_lbl, &format!("{}%", (v.current as u32 * 100) / (v.max.max(1) as u32)));
            } else {
                gtk_widget_set_visible(app.ddc_contrast_row, 0);
            }
            if let Some(v) = m.sharpness {
                gtk_widget_set_visible(app.ddc_sharp_row, 1);
                gtk_range_set_range(app.ddc_sharp_scale, 0.0, (v.max.max(1)) as f64);
                gtk_range_set_value(app.ddc_sharp_scale, v.current as f64);
                set_label(app.ddc_sharp_lbl, &format!("{}", v.current));
            } else {
                gtk_widget_set_visible(app.ddc_sharp_row, 0);
            }
            if let Some(v) = m.volume {
                gtk_widget_set_visible(app.ddc_vol_row, 1);
                gtk_range_set_range(app.ddc_vol_scale, 0.0, (v.max.max(1)) as f64);
                gtk_range_set_value(app.ddc_vol_scale, v.current as f64);
                set_label(app.ddc_vol_lbl, &format!("{}%", (v.current as u32 * 100) / (v.max.max(1) as u32)));
            } else {
                gtk_widget_set_visible(app.ddc_vol_row, 0);
            }
            if let Some(v) = m.color_preset {
                gtk_widget_set_visible(app.ddc_color_row, 1);
                set_combo_id(app.ddc_color_combo, &format!("{}", v.current));
            } else {
                gtk_widget_set_visible(app.ddc_color_row, 0);
            }
            if let Some(v) = m.input_source {
                gtk_widget_set_visible(app.ddc_input_row, 1);
                set_combo_id(app.ddc_input_combo, &format!("{}", v.current));
            } else {
                gtk_widget_set_visible(app.ddc_input_row, 0);
            }
        } else {
            set_label(app.ddc_status_lbl, "No DDC/CI monitor detected (requires /dev/i2c-* & DDC/CI enabled on monitor)");
            gtk_widget_set_visible(app.ddc_bright_row, 0);
            gtk_widget_set_visible(app.ddc_contrast_row, 0);
            gtk_widget_set_visible(app.ddc_sharp_row, 0);
            gtk_widget_set_visible(app.ddc_vol_row, 0);
            gtk_widget_set_visible(app.ddc_color_row, 0);
            gtk_widget_set_visible(app.ddc_input_row, 0);
        }
    }
    app.updating_ui = false;
}

fn poll_ddc_and_time(app: &mut App) {
    // 1. DDC/CI probe completion
    let probed = app.ddc_probe_result.lock().ok().and_then(|mut g| g.take());
    if let Some(mon) = probed {
        app.ddc_probing.store(false, Ordering::Release);
        unsafe { gtk_widget_set_sensitive(app.ddc_rescan_btn, 1) };
        apply_ddc_monitor_ui(app, mon);
    }

    // 2. Debounced DDC/CI VCP writes (flush once slider pauses for 120ms)
    if !app.ddc_pending_writes.is_empty() {
        let now = Instant::now();
        let ready: Vec<(u8, u16)> = app
            .ddc_pending_writes
            .iter()
            .filter(|(_, (_, ts))| now.duration_since(*ts) >= Duration::from_millis(120))
            .map(|(&vcp, &(val, _))| (vcp, val))
            .collect();
        if !ready.is_empty() {
            for (vcp, _) in &ready {
                app.ddc_pending_writes.remove(vcp);
            }
            if let Some(ref m) = app.ddc_mon {
                let bus = m.bus_path.clone();
                thread::spawn(move || {
                    for (vcp, val) in ready {
                        let _ = ddc::set_vcp(&bus, vcp, val);
                    }
                });
            }
        }
    }

    // 3. Async NTP sync completion
    let ntp_done = app.time_ntp_result.lock().ok().and_then(|mut g| g.take());
    if let Some(res) = ntp_done {
        app.time_ntp_busy.store(false, Ordering::Release);
        unsafe { gtk_widget_set_sensitive(app.time_sync_btn, 1) };
        match res {
            Ok(r) => {
                set_label(
                    app.time_sync_lbl,
                    &format!("Synced with {} ({:+.1} ms)", r.server, r.offset_ms),
                );
                refresh_time_clock(app);
            }
            Err(e) => set_label(app.time_sync_lbl, &format!("Sync failed: {e}")),
        }
    }

    // 4. Async GeoIP location detection completion
    let geo_done = app.time_geo_result.lock().ok().and_then(|mut g| g.take());
    if let Some(res) = geo_done {
        app.time_geo_busy.store(false, Ordering::Release);
        unsafe { gtk_widget_set_sensitive(app.time_detect_btn, 1) };
        match res {
            Ok(loc) => {
                app.time_cfg.location_label = loc.label.clone();
                set_label(app.time_loc_lbl, &loc.label);
                let _ = time_ntp::set_timezone(&loc.timezone);
                ensure_timezones_loaded(app);
                app.updating_ui = true;
                set_combo_id(app.time_tz_combo, &loc.timezone);
                app.updating_ui = false;
                let _ = time_ntp::save_config(&app.time_cfg);
                refresh_time_clock(app);
            }
            Err(e) => set_label(app.time_loc_lbl, &e),
        }
    }
}

fn refresh_time_clock(app: &App) {
    let (date_s, time_s, off_s) = time_ntp::format_local_now(app.time_cfg.use_24h);
    let tz = time_ntp::current_timezone();
    set_label(app.time_clock_lbl, &time_s);
    set_label(app.time_date_lbl, &date_s);
    set_label(app.time_tz_sub_lbl, &format!("{tz} ({off_s})"));
}

extern "C" fn on_mic_meter_tick(data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    poll_single_instance(app);
    poll_ddc_and_time(app);
    poll_netfs(app);
    let active = app.mic_stop.as_ref().is_some_and(|f| !f.load(Ordering::Acquire));
    if !active {
        if app.mic_stop.is_some() {
            app.mic_stop = None;
            set_icon_btn_label(app.mic_test_btn, "Test Microphone");
            remove_class(app.mic_test_btn, "destructive-action");
            let st = app.mic_status.lock().map(|g| g.clone()).unwrap_or_default();
            unsafe {
                gtk_progress_bar_set_fraction(app.mic_bar, 0.0);
                gtk_widget_set_visible(app.mic_err_lbl, if st.is_empty() { 0 } else { 1 });
            }
            set_label(app.mic_pct_lbl, "—");
            if !st.is_empty() {
                set_label(app.mic_err_lbl, &st);
            }
        }
        return 1;
    }
    let lvl = app.mic_level_milli.load(Ordering::Acquire).min(1000);
    let pct = (lvl + 5) / 10;
    let st = app.mic_status.lock().map(|g| g.clone()).unwrap_or_default();
    let is_warn = !st.is_empty() && !st.starts_with("Listening") && !st.starts_with("Opening");
    unsafe {
        gtk_progress_bar_set_fraction(app.mic_bar, (lvl as f64) / 1000.0);
        gtk_widget_set_visible(app.mic_err_lbl, if is_warn { 1 } else { 0 });
    }
    set_label(app.mic_pct_lbl, &format!("{pct}%"));
    if is_warn {
        set_label(app.mic_err_lbl, &st);
    }
    1
}

// ---------------- Dictation & System Poll ----------------

fn refresh_yapyap_state(app: &mut App) {
    let st = yapyap::read_live_state();
    if st.recording {
        set_pill(app.yy_state_pill, "Recording", "sh-pill-danger");
    } else if st.transcribing {
        set_pill(app.yy_state_pill, "Transcribing", "sh-pill-warn");
    } else if st.running {
        let pid_s = st.pid.map(|p| format!("Running · PID {p}")).unwrap_or_else(|| "Running".into());
        set_pill(app.yy_state_pill, &pid_s, "sh-pill-success");
    } else {
        set_pill(app.yy_state_pill, "Stopped", "sh-pill-neutral");
    }
    app.updating_ui = true;
    unsafe { gtk_switch_set_active(app.yy_daemon_sw, if st.running { 1 } else { 0 }) };
    app.updating_ui = false;
    if !st.last_error.is_empty() {
        set_label(app.yy_last_lbl, &st.last_error);
    } else if !st.last_text.is_empty() {
        set_label(app.yy_last_lbl, &format!("\"{}\"", st.last_text));
    } else if st.running {
        set_label(app.yy_last_lbl, "Hold hotkey chord to dictate");
    } else {
        set_label(app.yy_last_lbl, "Inactive");
    }

    // Consume async server test result if finished
    if let Ok(mut guard) = app.yy_test_result.lock() {
        if let Some((ok, msg)) = guard.take() {
            app.yy_testing.store(false, Ordering::Release);
            unsafe {
                gtk_widget_set_sensitive(app.yy_test_btn, 1);
            }
            set_icon_btn_label(app.yy_test_btn, "Test Connection");
            set_label(app.yy_test_lbl, &msg);
            remove_class(app.yy_test_lbl, "sh-text-muted-sm");
            remove_class(app.yy_test_lbl, "sh-text-success");
            remove_class(app.yy_test_lbl, "sh-text-danger");
            add_class(app.yy_test_lbl, if ok { "sh-text-success" } else { "sh-text-danger" });
            let status_s = if ok { msg } else { format!("YapYap test: {msg}") };
            set_status(app, &status_s);
        }
    }

    // Poll local Whisper download progress
    let mut dl_finished: Option<Result<String, String>> = None;
    if let Ok(mut prog) = app.yy_dl_prog.lock() {
        if prog.active {
            unsafe {
                gtk_widget_set_visible(app.yy_local_dl_bar, 1);
                gtk_progress_bar_set_fraction(app.yy_local_dl_bar, prog.fraction.clamp(0.0, 1.0));
                gtk_widget_set_sensitive(app.yy_local_dl_btn, 0);
                gtk_widget_set_sensitive(app.yy_local_model_combo, 0);
            }
            set_label(app.yy_local_status_lbl, &prog.message);
            remove_class(app.yy_local_status_lbl, "sh-text-success");
            remove_class(app.yy_local_status_lbl, "sh-text-danger");
            add_class(app.yy_local_status_lbl, "sh-text-muted-sm");
        } else if let Some(res) = prog.done.take() {
            dl_finished = Some(res);
        }
    }
    if let Some(res) = dl_finished {
        unsafe {
            gtk_widget_set_visible(app.yy_local_dl_bar, 0);
            gtk_widget_set_sensitive(app.yy_local_dl_btn, 1);
            gtk_widget_set_sensitive(app.yy_local_model_combo, 1);
        }
        rebuild_local_model_combo(app);
        refresh_local_whisper_ui(app);
        match res {
            Ok(msg) => set_status(app, &msg),
            Err(err) => {
                set_label(app.yy_local_status_lbl, &err);
                remove_class(app.yy_local_status_lbl, "sh-text-success");
                remove_class(app.yy_local_status_lbl, "sh-text-muted-sm");
                add_class(app.yy_local_status_lbl, "sh-text-danger");
                set_status(app, &format!("Download failed: {err}"));
            }
        }
    }
}

fn rebuild_local_model_combo(app: &mut App) {
    app.updating_ui = true;
    unsafe { gtk_combo_box_text_remove_all(app.yy_local_model_combo) };
    for m in yapyap::WHISPER_MODELS {
        let lbl = if yapyap::is_model_installed(m.id) {
            format!("{} · Installed", m.label)
        } else {
            m.label.to_string()
        };
        combo_append(app.yy_local_model_combo, m.id, &lbl);
    }
    set_combo_id(app.yy_local_model_combo, &app.yy_cfg.local_model);
    app.updating_ui = false;
}

fn refresh_local_whisper_ui(app: &App) {
    let local = app.yy_cfg.local_server_enabled;
    unsafe {
        gtk_widget_set_visible(app.yy_remote_box, if local { 0 } else { 1 });
        gtk_widget_set_visible(app.yy_local_box, if local { 1 } else { 0 });
    }
    if local {
        remove_class(app.yy_seg_remote, "seg-active");
        add_class(app.yy_seg_local, "seg-active");
    } else {
        add_class(app.yy_seg_remote, "seg-active");
        remove_class(app.yy_seg_local, "seg-active");
    }
    let dl_active = app.yy_dl_prog.lock().is_ok_and(|g| g.active);
    if !dl_active {
        let (ready, msg) = yapyap::local_status(&app.yy_cfg.local_model);
        set_label(app.yy_local_status_lbl, &msg);
        remove_class(app.yy_local_status_lbl, "sh-text-success");
        remove_class(app.yy_local_status_lbl, "sh-text-danger");
        remove_class(app.yy_local_status_lbl, "sh-text-muted-sm");
        add_class(app.yy_local_status_lbl, if ready { "sh-text-success" } else { "sh-text-muted-sm" });
        set_icon_btn_label(app.yy_local_dl_btn, if ready { "Re-verify" } else { "Download" });
        unsafe { gtk_widget_set_visible(app.yy_local_dl_btn, if ready { 0 } else { 1 }) };
    }
}

fn set_bar_tone(bar: *mut c_void, frac: f64, warn: f64, danger: f64, default_info: bool) {
    for c in ["bar-info", "bar-warn", "bar-danger"] {
        remove_class(bar, c);
    }
    if frac >= danger {
        add_class(bar, "bar-danger");
    } else if frac >= warn {
        add_class(bar, "bar-warn");
    } else if default_info {
        add_class(bar, "bar-info");
    }
    unsafe { gtk_progress_bar_set_fraction(bar, frac.clamp(0.0, 1.0)) };
}

fn make_bento_card(icon: &str, title: &str) -> (*mut c_void, *mut c_void, *mut c_void, *mut c_void) {
    unsafe {
        let card = gtk_box_new(GTK_ORIENTATION_VERTICAL, 4);
        add_class(card, "sh-bento-card");
        attach_squircle(card, SquircleKind::Card);
        gtk_widget_set_hexpand(card, 1);

        let top = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        let ico = make_icon(icon, 14);
        add_class(ico, "sh-nav-icon");
        let lbl = make_label(title, "sh-bento-label");
        gtk_box_pack_start(top, ico, 0, 0, 0);
        gtk_box_pack_start(top, lbl, 1, 1, 0);
        gtk_box_pack_start(card, top, 0, 0, 0);

        let val = make_label("—", "sh-bento-metric");
        gtk_box_pack_start(card, val, 0, 0, 0);

        let bar = gtk_progress_bar_new();
        add_class(bar, "sh-bento-bar");
        gtk_progress_bar_set_show_text(bar, 0);
        gtk_widget_set_margin_top(bar, 4);
        gtk_widget_set_margin_bottom(bar, 4);
        gtk_box_pack_start(card, bar, 0, 0, 0);

        let sub = make_label("", "sh-bento-sub");
        gtk_box_pack_start(card, sub, 0, 0, 0);

        (card, val, sub, bar)
    }
}

fn refresh_sensors(app: &mut App) {
    let snap = system::read_sensors(&mut app.rapl);
    set_label(app.sys_os_lbl, &snap.os_name);
    set_label(app.sys_kernel_lbl, &snap.kernel_ver);
    let cpu_s = if snap.cpu_model.is_empty() {
        format!("{} logical CPUs", snap.cpu_cores)
    } else {
        format!("{} ({} CPUs)", snap.cpu_model, snap.cpu_cores)
    };
    set_label(app.sys_cpu_lbl, &cpu_s);
    set_label(app.sys_uptime_lbl, &snap.uptime_str);

    // Card 1: CPU Thermal
    if let Some(pkg) = snap.pkg_temp_c {
        set_label(app.bento_temp_val, &format!("{pkg:.1}°C"));
        let peak_s = snap
            .max_core_temp_c
            .map(|c| format!("Peak core {c:.1}°C · TjMax 100°C"))
            .unwrap_or_else(|| "Intel coretemp MSR".into());
        set_label(app.bento_temp_sub, &peak_s);
        set_bar_tone(app.bento_temp_bar, pkg / 100.0, 0.72, 0.88, false);
    } else {
        set_label(app.bento_temp_val, "—");
        set_label(app.bento_temp_sub, "No coretemp sensor");
        set_bar_tone(app.bento_temp_bar, 0.0, 0.72, 0.88, false);
    }

    // Card 2: Power & Clock
    match (snap.cpu_watts, snap.cpu_freq_mhz) {
        (Some(w), Some(mhz)) => {
            set_label(app.bento_pwr_val, &format!("{w:.1} W"));
            set_label(app.bento_pwr_sub, &format!("Clock {:.2} GHz ({mhz} MHz)", mhz as f64 / 1000.0));
            set_bar_tone(app.bento_pwr_bar, w / 220.0, 0.65, 0.85, true);
        }
        (None, Some(mhz)) => {
            set_label(app.bento_pwr_val, &format!("{:.2} GHz", mhz as f64 / 1000.0));
            set_label(app.bento_pwr_sub, &format!("{mhz} MHz · Live CPU clock"));
            set_bar_tone(app.bento_pwr_bar, mhz as f64 / 5400.0, 0.85, 0.96, true);
        }
        (Some(w), None) => {
            set_label(app.bento_pwr_val, &format!("{w:.1} W"));
            set_label(app.bento_pwr_sub, "Intel RAPL package power");
            set_bar_tone(app.bento_pwr_bar, w / 220.0, 0.65, 0.85, true);
        }
        (None, None) => {
            set_label(app.bento_pwr_val, "—");
            set_label(app.bento_pwr_sub, "RAPL & cpufreq");
            set_bar_tone(app.bento_pwr_bar, 0.0, 0.8, 0.95, true);
        }
    }

    // Card 3: Memory
    if snap.mem_total_gb > 0.0 {
        let frac = snap.mem_used_gb / snap.mem_total_gb;
        set_label(app.bento_mem_val, &format!("{:.1} GiB", snap.mem_used_gb));
        set_label(
            app.bento_mem_sub,
            &format!("{:.0}% of {:.1} GiB total", frac * 100.0, snap.mem_total_gb),
        );
        set_bar_tone(app.bento_mem_bar, frac, 0.78, 0.92, true);
    }

    // Card 4: NVMe Thermal
    if let Some((first_name, first_t)) = snap.nvme_temps.first() {
        set_label(app.bento_nvme_val, &format!("{first_t:.1}°C"));
        let rest = if snap.nvme_temps.len() > 1 {
            snap.nvme_temps
                .iter()
                .map(|(n, t)| format!("{n} {t:.0}°C"))
                .collect::<Vec<_>>()
                .join(" · ")
        } else {
            format!("{first_name} SMART composite")
        };
        set_label(app.bento_nvme_sub, &rest);
        set_bar_tone(app.bento_nvme_bar, *first_t / 85.0, 0.75, 0.90, false);
    } else {
        set_label(app.bento_nvme_val, "—");
        set_label(app.bento_nvme_sub, "No NVMe SMART hwmon");
        set_bar_tone(app.bento_nvme_bar, 0.0, 0.75, 0.90, false);
    }

    // Card 5: Fans, Board Temps & Voltages (Super-I/O NCT6687D)
    clear_box(app.bento_board_box);
    let has_board = !snap.fans.is_empty() || !snap.board_temps.is_empty() || !snap.voltages.is_empty();
    unsafe { gtk_widget_set_visible(app.bento_board_card, if has_board { 1 } else { 0 }) };
    if has_board {
        unsafe {
            for (name, rpm) in &snap.fans {
                let r = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                add_class(r, "sh-bento-kv-row");
                gtk_box_pack_start(r, make_label(name, "sh-bento-label"), 1, 1, 0);
                gtk_box_pack_end(r, make_label(&format!("{rpm} RPM"), "sh-value-mono"), 0, 0, 0);
                gtk_box_pack_start(app.bento_board_box, r, 0, 0, 0);
            }
            for (name, temp) in snap.board_temps.iter().take(4) {
                let r = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                add_class(r, "sh-bento-kv-row");
                gtk_box_pack_start(r, make_label(name, "sh-bento-label"), 1, 1, 0);
                gtk_box_pack_end(r, make_label(&format!("{temp:.1}°C"), "sh-value-mono"), 0, 0, 0);
                gtk_box_pack_start(app.bento_board_box, r, 0, 0, 0);
            }
            for (name, v) in snap.voltages.iter().take(3) {
                let r = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                add_class(r, "sh-bento-kv-row");
                gtk_box_pack_start(r, make_label(name, "sh-bento-label"), 1, 1, 0);
                gtk_box_pack_end(r, make_label(&format!("{v:.3} V"), "sh-value-mono"), 0, 0, 0);
                gtk_box_pack_start(app.bento_board_box, r, 0, 0, 0);
            }
            gtk_widget_show_all(app.bento_board_box);
        }
    }
}

extern "C" fn on_slow_poll(data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    // Only poll telemetry for the active page so hidden tabs don't churn /sys/class/hwmon or GTK widgets.
    match app.active_page {
        "sound" => refresh_sound(app),
        "dictation" => refresh_yapyap_state(app),
        "sensors" => refresh_sensors(app),
        "time" => refresh_time_clock(app),
        _ => {}
    }
    1
}

// ---------------- Signal Callbacks ----------------

extern "C" fn on_nav_selected(_lb: *mut c_void, row: *mut c_void, data: *mut c_void) {
    if row.is_null() {
        return;
    }
    let app = unsafe { &mut *(data as *mut App) };
    if let Some(page) = app.nav_entries.iter().find(|e| e.row == row).map(|e| e.page) {
        let id_c = cstr(page.id);
        unsafe { gtk_stack_set_visible_child_name(app.stack, id_c.as_ptr()) };
        set_label(app.pane_title, page.title);
        update_footer_cta(app, page.id);
    }
}

extern "C" fn on_search_changed(entry: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    let q = get_entry_text(entry).trim().to_ascii_lowercase();
    let has_text = !q.is_empty();
    unsafe {
        gtk_widget_set_visible(app.search_keycap, if has_text { 0 } else { 1 });
        gtk_widget_set_visible(app.search_clear_btn, if has_text { 1 } else { 0 });
    }
    let mut first_match: Option<*mut c_void> = None;
    let mut visible_sections: Vec<&'static str> = Vec::new();
    for ne in &app.nav_entries {
        let visible = !has_text
            || ne.page.title.to_ascii_lowercase().contains(&q)
            || ne.page.section.to_ascii_lowercase().contains(&q)
            || ne.page.keywords.contains(&q);
        unsafe { gtk_widget_set_visible(ne.row, if visible { 1 } else { 0 }) };
        if visible {
            if !visible_sections.contains(&ne.page.section) {
                visible_sections.push(ne.page.section);
            }
            if first_match.is_none() {
                first_match = Some(ne.row);
            }
        }
    }
    for sec in &app.nav_sections {
        let vis = !has_text || visible_sections.contains(&sec.name);
        unsafe { gtk_widget_set_visible(sec.row, if vis { 1 } else { 0 }) };
    }
    if has_text {
        if let Some(r) = first_match {
            unsafe { gtk_list_box_select_row(app.nav_list, r) };
        }
    }
}

extern "C" fn on_search_clear_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    set_entry_text(app.search_entry, "");
    unsafe { gtk_widget_grab_focus(app.search_entry) };
}

extern "C" fn on_vol_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui || !app.vol.available {
        return;
    }
    let pct = unsafe { gtk_range_get_value(range) }.round().clamp(0.0, 100.0) as u32;
    app.vol.pct = pct;
    if app.vol.muted && pct > 0 {
        app.vol.muted = false;
        remove_class(app.mute_btn, "muted");
    }
    unsafe {
        let icon_name = if app.vol.muted || pct == 0 {
            "ferrite-sound-muted-symbolic"
        } else {
            "ferrite-sound-symbolic"
        };
        gtk_button_set_image(app.mute_btn, make_icon(icon_name, 16));
    }
    set_label(app.vol_val_lbl, &format!("{pct}%"));
    audio::apply_volume(app.vol, app.mix_card, pct, app.vol.muted);
}

extern "C" fn on_mute_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui || !app.vol.available {
        return;
    }
    app.vol.muted = !app.vol.muted;
    if app.vol.muted {
        add_class(app.mute_btn, "muted");
    } else {
        remove_class(app.mute_btn, "muted");
    }
    unsafe {
        let icon_name = if app.vol.muted || app.vol.pct == 0 {
            "ferrite-sound-muted-symbolic"
        } else {
            "ferrite-sound-symbolic"
        };
        gtk_button_set_image(app.mute_btn, make_icon(icon_name, 16));
    }
    let vtxt = if app.vol.muted { "Muted".into() } else { format!("{}%", app.vol.pct) };
    set_label(app.vol_val_lbl, &vtxt);
    audio::apply_volume(app.vol, app.mix_card, app.vol.pct, app.vol.muted);
}

extern "C" fn on_mic_vol_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui || !app.mic_vol.available {
        return;
    }
    let pct = unsafe { gtk_range_get_value(range) }.round().clamp(0.0, 100.0) as u32;
    app.mic_vol.pct = pct;
    if app.mic_vol.muted && pct > 0 {
        app.mic_vol.muted = false;
        remove_class(app.mic_mute_btn, "muted");
    }
    unsafe {
        let icon_name = if app.mic_vol.muted || pct == 0 {
            "ferrite-mic-muted-symbolic"
        } else {
            "ferrite-mic-symbolic"
        };
        gtk_button_set_image(app.mic_mute_btn, make_icon(icon_name, 16));
    }
    set_label(app.mic_vol_val_lbl, &format!("{pct}%"));
    app.mic_gain_packed.store(
        audio::pack_mic_gain(pct, app.mic_vol.muted, app.mic_vol.via_proc),
        Ordering::Release,
    );
    audio::apply_mic_volume(
        app.mic_vol,
        app.mix_card,
        app.capture_target.map(|(c, _)| c),
        pct,
        app.mic_vol.muted,
    );
}

extern "C" fn on_mic_mute_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui || !app.mic_vol.available {
        return;
    }
    app.mic_vol.muted = !app.mic_vol.muted;
    if app.mic_vol.muted {
        add_class(app.mic_mute_btn, "muted");
    } else {
        remove_class(app.mic_mute_btn, "muted");
    }
    unsafe {
        let icon_name = if app.mic_vol.muted || app.mic_vol.pct == 0 {
            "ferrite-mic-muted-symbolic"
        } else {
            "ferrite-mic-symbolic"
        };
        gtk_button_set_image(app.mic_mute_btn, make_icon(icon_name, 16));
    }
    let vtxt = if app.mic_vol.muted { "Muted".into() } else { format!("{}%", app.mic_vol.pct) };
    set_label(app.mic_vol_val_lbl, &vtxt);
    app.mic_gain_packed.store(
        audio::pack_mic_gain(app.mic_vol.pct, app.mic_vol.muted, app.mic_vol.via_proc),
        Ordering::Release,
    );
    audio::apply_mic_volume(
        app.mic_vol,
        app.mix_card,
        app.capture_target.map(|(c, _)| c),
        app.mic_vol.pct,
        app.mic_vol.muted,
    );
}

extern "C" fn on_output_changed(cb: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui {
        return;
    }
    if let Some(spec) = get_combo_id(cb) {
        if audio::set_mix_target(&spec) {
            set_status(app, &format!("Switched playback output to {spec}"));
        } else {
            set_status(app, &format!("Selected output {spec} (FerriteMix active on Ferrite OS)"));
        }
    }
}

extern "C" fn on_input_changed(cb: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui {
        return;
    }
    if let Some(spec) = get_combo_id(cb) {
        if let Some((cs, ds)) = spec.split_once(',') {
            if let (Ok(c), Ok(d)) = (cs.parse::<u32>(), ds.parse::<u32>()) {
                app.capture_target = Some((c, d));
                audio::write_asound_capture_target(c, d, &app.cards);
                set_status(app, &format!("Default microphone set to hw:{c},{d}"));
                if app.mic_stop.is_some() {
                    start_mic(app);
                }
            }
        }
    }
}

extern "C" fn on_chime_done(data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    app.playing_chime.store(false, Ordering::Release);
    unsafe { gtk_widget_set_sensitive(app.chime_btn, 1) };
    set_icon_btn_label(app.chime_btn, "Play L/R Chime");
    0
}

extern "C" fn on_chime_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.playing_chime.swap(true, Ordering::AcqRel) {
        return;
    }
    unsafe { gtk_widget_set_sensitive(app.chime_btn, 0) };
    set_icon_btn_label(app.chime_btn, "Playing…");
    let addr = data as usize;
    audio::play_test_chime(move || unsafe {
        g_idle_add(on_chime_done, addr as *mut c_void);
    });
}

extern "C" fn on_mic_test_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.mic_stop.as_ref().is_some_and(|f| !f.load(Ordering::Acquire)) {
        stop_mic(app);
    } else {
        start_mic(app);
    }
}

extern "C" fn on_mic_hear_toggled(sw: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    let on = unsafe { gtk_switch_get_active(sw) } != 0;
    app.mic_hear.store(on, Ordering::Release);
}

// ---------------- Dictation Callbacks ----------------

fn collect_yapyap_from_ui(app: &mut App) {
    let url = get_entry_text(app.yy_url_entry).trim().to_string();
    if !url.is_empty() {
        app.yy_cfg.server_url = url.trim_end_matches('/').to_string();
    }
    app.yy_cfg.server_token = get_entry_text(app.yy_token_entry).trim().to_string();
    app.yy_cfg.autostart = unsafe { gtk_switch_get_active(app.yy_autostart_sw) } != 0;
    app.yy_cfg.ducking_enabled = unsafe { gtk_switch_get_active(app.yy_duck_sw) } != 0;
    app.yy_cfg.ducking_volume =
        (unsafe { gtk_range_get_value(app.yy_duck_scale) } / 100.0).clamp(0.0, 1.0);
    if let Some(model) = get_combo_id(app.yy_local_model_combo) {
        if !model.is_empty() {
            app.yy_cfg.local_model = model;
        }
    }
    if let Some(mic) = get_combo_id(app.yy_mic_combo) {
        app.yy_cfg.capture_target = mic;
    }
    if let Some(mode) = get_combo_id(app.yy_mode_combo) {
        app.yy_cfg.output_mode = mode;
    }
}

extern "C" fn on_yy_mode_remote_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    app.yy_cfg.local_server_enabled = false;
    refresh_local_whisper_ui(app);
}

extern "C" fn on_yy_mode_local_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    app.yy_cfg.local_server_enabled = true;
    refresh_local_whisper_ui(app);
}

extern "C" fn on_yy_local_model_changed(cb: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui {
        return;
    }
    if let Some(id) = get_combo_id(cb) {
        if !id.is_empty() {
            app.yy_cfg.local_model = id;
            refresh_local_whisper_ui(app);
        }
    }
}

extern "C" fn on_yy_local_download_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    {
        let Ok(mut prog) = app.yy_dl_prog.lock() else { return };
        if prog.active {
            return;
        }
        prog.active = true;
        prog.fraction = 0.02;
        prog.message = "Starting download…".into();
        prog.done = None;
    }
    unsafe {
        gtk_widget_set_visible(app.yy_local_dl_bar, 1);
        gtk_progress_bar_set_fraction(app.yy_local_dl_bar, 0.02);
        gtk_widget_set_sensitive(app.yy_local_dl_btn, 0);
        gtk_widget_set_sensitive(app.yy_local_model_combo, 0);
    }
    set_label(app.yy_local_status_lbl, "Starting download…");
    let model_id = app.yy_cfg.local_model.clone();
    let prog_arc = app.yy_dl_prog.clone();
    thread::spawn(move || {
        yapyap::download_local_assets(&model_id, prog_arc);
    });
}

extern "C" fn on_yy_chord_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.yy_chord_recording {
        app.yy_chord_recording = false;
        app.yy_chord_held.clear();
        app.yy_chord_captured.clear();
        remove_class(app.yy_chord_btn, "recording");
        set_icon_btn_label(app.yy_chord_btn, &yapyap::format_chord_human(&app.yy_cfg.hotkey_chord));
    } else {
        app.yy_chord_recording = true;
        app.yy_chord_held.clear();
        app.yy_chord_captured.clear();
        add_class(app.yy_chord_btn, "recording");
        set_icon_btn_label(app.yy_chord_btn, "Press keys… (Esc to cancel)");
        set_status(app, "Hold your desired hotkey chord, then release");
    }
}

extern "C" fn on_yy_duck_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    let pct = unsafe { gtk_range_get_value(range) }.round().clamp(0.0, 100.0) as u32;
    set_label(app.yy_duck_val_lbl, &format!("{pct}%"));
}

extern "C" fn on_yy_token_icon_press(entry: *mut c_void, pos: c_int, _ev: *mut c_void, _data: *mut c_void) {
    if pos != GTK_ENTRY_ICON_SECONDARY {
        return;
    }
    unsafe {
        let vis = gtk_entry_get_visibility(entry) != 0;
        gtk_entry_set_visibility(entry, if vis { 0 } else { 1 });
        let icon = cstr(if vis { "ferrite-eye-symbolic" } else { "ferrite-eye-off-symbolic" });
        gtk_entry_set_icon_from_icon_name(entry, GTK_ENTRY_ICON_SECONDARY, icon.as_ptr());
        let tip = cstr(if vis { "Show token" } else { "Hide token" });
        gtk_entry_set_icon_tooltip_text(entry, GTK_ENTRY_ICON_SECONDARY, tip.as_ptr());
    }
}

extern "C" fn on_yy_test_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.yy_testing.swap(true, Ordering::AcqRel) {
        return;
    }
    collect_yapyap_from_ui(app);
    let url = app.yy_cfg.server_url.clone();
    let tok = app.yy_cfg.server_token.clone();
    let res_slot = app.yy_test_result.clone();
    unsafe {
        gtk_widget_set_sensitive(app.yy_test_btn, 0);
    }
    remove_class(app.yy_test_lbl, "sh-text-success");
    remove_class(app.yy_test_lbl, "sh-text-danger");
    add_class(app.yy_test_lbl, "sh-text-muted-sm");
    set_icon_btn_label(app.yy_test_btn, "Testing…");
    set_label(app.yy_test_lbl, "Connecting…");
    thread::spawn(move || {
        let outcome = match yapyap::test_server_connection(&url, &tok) {
            Ok(m) => (true, m),
            Err(e) => (false, e),
        };
        if let Ok(mut g) = res_slot.lock() {
            *g = Some(outcome);
        }
    });
}

fn save_current_yapyap(app: &mut App) {
    collect_yapyap_from_ui(app);
    if yapyap::save_config(&app.yy_cfg).is_ok() && yapyap::daemon_pid().is_some() {
        // Run restart off the GTK main thread so stopping whisperd/yapyap never freezes Settings.
        thread::spawn(|| {
            let _ = yapyap::run_ctl(&["restart"]);
        });
    }
}

extern "C" fn on_yy_daemon_toggled(sw: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui {
        return;
    }
    let want_on = unsafe { gtk_switch_get_active(sw) } != 0;
    if yapyap::daemon_pid().is_some() == want_on {
        return;
    }
    if want_on {
        collect_yapyap_from_ui(app);
        let _ = yapyap::save_config(&app.yy_cfg);
        thread::spawn(|| {
            let _ = yapyap::run_ctl(&["start"]);
        });
    } else {
        thread::spawn(|| {
            let _ = yapyap::run_ctl(&["stop"]);
        });
    }
}

// ---------------- Keyboard & Mouse Callbacks ----------------

fn collect_input_from_ui(app: &mut App) {
    app.inp.xkb_layout = get_combo_id(app.kb_layout_combo).unwrap_or_else(|| "us".into());
    app.inp.xkb_variant = get_combo_id(app.kb_variant_combo).unwrap_or_default();
    app.inp.caps_option = get_combo_id(app.kb_caps_combo).unwrap_or_default();
    app.inp.swap_lalt_lwin = unsafe { gtk_switch_get_active(app.kb_swap_win_sw) } != 0;
    app.inp.swap_lalt_lctl = unsafe { gtk_switch_get_active(app.kb_swap_ctl_sw) } != 0;
    app.inp.repeat_rate = unsafe { (*app.kb_rate_step).value() };
    app.inp.repeat_delay = unsafe { (*app.kb_delay_step).value() };
    app.inp.numlock = unsafe { gtk_switch_get_active(app.kb_numlock_sw) } != 0;

    app.inp.accel_profile = get_combo_id(app.ms_accel_combo).unwrap_or_else(|| "flat".into());
    app.inp.pointer_speed = unsafe { gtk_range_get_value(app.ms_speed_scale) };
    app.inp.scroll_factor = unsafe { gtk_range_get_value(app.ms_scroll_scale) };
    app.inp.natural_scroll = unsafe { gtk_switch_get_active(app.ms_natural_sw) } != 0;
    app.inp.left_handed = unsafe { gtk_switch_get_active(app.ms_left_sw) } != 0;
    app.inp.middle_emulation = unsafe { gtk_switch_get_active(app.ms_middle_sw) } != 0;
    app.inp.double_click_time = unsafe { (*app.ms_dblclick_step).value() };
}

fn save_current_input(app: &mut App) {
    collect_input_from_ui(app);
    match input::apply_settings(&app.inp) {
        Ok(msg) => set_status(app, &msg),
        Err(e) => set_status(app, &format!("Input apply error: {e}")),
    }
}

extern "C" fn on_ms_speed_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    let v = unsafe { gtk_range_get_value(range) };
    set_label(app.ms_speed_lbl, &format!("{:+.2}", v));
}

extern "C" fn on_ms_scroll_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    let v = unsafe { gtk_range_get_value(range) };
    set_label(app.ms_scroll_lbl, &format!("{:.1}×", v));
}

// ---------------- Display & DDC/CI Callbacks ----------------

fn save_current_display(app: &mut App) {
    let mode = get_combo_id(app.disp_mode_combo);
    let scale = get_combo_id(app.disp_scale_combo).unwrap_or_else(|| "1.3333334".into());
    match system::apply_display_scale(&app.disp.output_name, mode.as_deref(), &scale) {
        Ok(msg) => set_status(app, &msg),
        Err(e) => set_status(app, &e),
    }
}

extern "C" fn on_ddc_rescan_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    start_ddc_probe(app);
}

extern "C" fn on_ddc_bright_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    let val = unsafe { gtk_range_get_value(range) }.round().max(0.0) as u16;
    let max = app.ddc_mon.as_ref().and_then(|m| m.brightness).map(|v| v.max.max(1)).unwrap_or(100);
    set_label(app.ddc_bright_lbl, &format!("{}%", (val as u32 * 100) / (max as u32)));
    if let Some(ref m) = app.ddc_mon {
        ddc::write_state_cache(&m.bus_path, &m.bus_name, val, max);
    }
    app.ddc_pending_writes.insert(ddc::VCP_BRIGHTNESS, (val, Instant::now()));
}

extern "C" fn on_ddc_contrast_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    let val = unsafe { gtk_range_get_value(range) }.round().max(0.0) as u16;
    let max = app.ddc_mon.as_ref().and_then(|m| m.contrast).map(|v| v.max.max(1)).unwrap_or(100);
    set_label(app.ddc_contrast_lbl, &format!("{}%", (val as u32 * 100) / (max as u32)));
    app.ddc_pending_writes.insert(ddc::VCP_CONTRAST, (val, Instant::now()));
}

extern "C" fn on_ddc_sharp_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    let val = unsafe { gtk_range_get_value(range) }.round().max(0.0) as u16;
    set_label(app.ddc_sharp_lbl, &format!("{val}"));
    app.ddc_pending_writes.insert(ddc::VCP_SHARPNESS, (val, Instant::now()));
}

extern "C" fn on_ddc_vol_changed(range: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    let val = unsafe { gtk_range_get_value(range) }.round().max(0.0) as u16;
    let max = app.ddc_mon.as_ref().and_then(|m| m.volume).map(|v| v.max.max(1)).unwrap_or(100);
    set_label(app.ddc_vol_lbl, &format!("{}%", (val as u32 * 100) / (max as u32)));
    app.ddc_pending_writes.insert(ddc::VCP_AUDIO_VOLUME, (val, Instant::now()));
}

extern "C" fn on_ddc_color_changed(combo: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    if let Some(id) = get_combo_id(combo) {
        if let Ok(val) = id.parse::<u16>() {
            app.ddc_pending_writes.insert(ddc::VCP_COLOR_PRESET, (val, Instant::now()));
        }
    }
}

extern "C" fn on_ddc_input_changed(combo: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    if let Some(id) = get_combo_id(combo) {
        if let Ok(val) = id.parse::<u16>() {
            app.ddc_pending_writes.insert(ddc::VCP_INPUT_SOURCE, (val, Instant::now()));
        }
    }
}

// ---------------- Font Smoothing Callbacks ----------------

fn sync_font_widgets(app: &mut App) {
    app.updating_ui = true;
    unsafe {
        gtk_switch_set_active(app.font_aa_sw, if app.font_cfg.antialias { 1 } else { 0 });
        gtk_switch_set_active(app.font_hint_sw, if app.font_cfg.hinting { 1 } else { 0 });
        gtk_switch_set_active(app.font_autohint_sw, if app.font_cfg.autohint { 1 } else { 0 });
        gtk_switch_set_active(app.font_bitmap_sw, if app.font_cfg.embeddedbitmap { 1 } else { 0 });
    }
    set_combo_id(app.font_hintstyle_combo, &app.font_cfg.hintstyle);
    set_combo_id(app.font_rgba_combo, &app.font_cfg.rgba);
    set_combo_id(app.font_lcd_combo, &app.font_cfg.lcdfilter);
    set_combo_id(app.font_interp_combo, &format!("{}", app.font_cfg.ft_interpreter));
    set_combo_id(app.font_preset_combo, fonts::detect_preset(&app.font_cfg));
    app.updating_ui = false;
}

extern "C" fn on_font_preset_changed(combo: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    let Some(id) = get_combo_id(combo) else { return };
    if id == "custom" { return }
    app.font_cfg = fonts::preset_config(&id);
    sync_font_widgets(app);
}

fn save_current_fonts(app: &mut App) {
    app.font_cfg.antialias = unsafe { gtk_switch_get_active(app.font_aa_sw) } != 0;
    app.font_cfg.hinting = unsafe { gtk_switch_get_active(app.font_hint_sw) } != 0;
    app.font_cfg.autohint = unsafe { gtk_switch_get_active(app.font_autohint_sw) } != 0;
    app.font_cfg.embeddedbitmap = unsafe { gtk_switch_get_active(app.font_bitmap_sw) } != 0;
    if let Some(v) = get_combo_id(app.font_hintstyle_combo) { app.font_cfg.hintstyle = v; }
    if let Some(v) = get_combo_id(app.font_rgba_combo) { app.font_cfg.rgba = v; }
    if let Some(v) = get_combo_id(app.font_lcd_combo) { app.font_cfg.lcdfilter = v; }
    if let Some(v) = get_combo_id(app.font_interp_combo) {
        if let Ok(n) = v.parse::<u32>() { app.font_cfg.ft_interpreter = n; }
    }
    app.updating_ui = true;
    set_combo_id(app.font_preset_combo, fonts::detect_preset(&app.font_cfg));
    app.updating_ui = false;
    match fonts::apply_config(&app.font_cfg) {
        Ok(_) => set_label(app.font_note_lbl, "Saved fontconfig, GTK & FreeType settings (new apps pick up changes immediately)"),
        Err(e) => set_label(app.font_note_lbl, &format!("Save failed: {e}")),
    }
}

// ---------------- Time, Date, Location & NTP Callbacks ----------------

fn trigger_ntp_sync(app: &mut App) {
    if app.time_ntp_busy.swap(true, Ordering::AcqRel) {
        return;
    }
    let srv = get_entry_text(app.time_ntp_entry).trim().to_string();
    let srv = if srv.is_empty() { "pool.ntp.org".into() } else { srv };
    app.time_cfg.ntp_server = srv.clone();
    set_label(app.time_sync_lbl, &format!("Syncing with {srv}..."));
    unsafe { gtk_widget_set_sensitive(app.time_sync_btn, 0) };
    let slot = app.time_ntp_result.clone();
    thread::spawn(move || {
        let res = time_ntp::sync_ntp(&srv);
        if let Ok(mut g) = slot.lock() {
            *g = Some(res);
        }
    });
}

fn trigger_geo_detect(app: &mut App) {
    if app.time_geo_busy.swap(true, Ordering::AcqRel) {
        return;
    }
    set_label(app.time_loc_lbl, "Detecting location...");
    unsafe { gtk_widget_set_sensitive(app.time_detect_btn, 0) };
    let slot = app.time_geo_result.clone();
    thread::spawn(move || {
        let res = time_ntp::detect_location();
        if let Ok(mut g) = slot.lock() {
            *g = Some(res);
        }
    });
}

fn update_manual_time_sensitivity(app: &App) {
    let manual = !app.time_cfg.ntp_enabled;
    unsafe {
        gtk_widget_set_sensitive(app.time_manual_date_entry, if manual { 1 } else { 0 });
        gtk_widget_set_sensitive(app.time_manual_time_entry, if manual { 1 } else { 0 });
        gtk_widget_set_sensitive(app.time_manual_btn, if manual { 1 } else { 0 });
    }
}

extern "C" fn on_time_sync_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    trigger_ntp_sync(app);
}

extern "C" fn on_time_detect_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    trigger_geo_detect(app);
}

extern "C" fn on_time_tz_changed(combo: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    if let Some(tz) = get_combo_id(combo) {
        if time_ntp::set_timezone(&tz).is_ok() {
            refresh_time_clock(app);
        }
    }
}

extern "C" fn on_time_24h_toggled(sw: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    app.time_cfg.use_24h = unsafe { gtk_switch_get_active(sw) } != 0;
    let _ = time_ntp::save_config(&app.time_cfg);
    refresh_time_clock(app);
}

extern "C" fn on_time_ntp_toggled(sw: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    app.time_cfg.ntp_enabled = unsafe { gtk_switch_get_active(sw) } != 0;
    update_manual_time_sensitivity(app);
    let _ = time_ntp::save_config(&app.time_cfg);
    if app.time_cfg.ntp_enabled {
        trigger_ntp_sync(app);
    }
}

extern "C" fn on_time_auto_tz_toggled(sw: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    if app.updating_ui { return }
    app.time_cfg.auto_tz = unsafe { gtk_switch_get_active(sw) } != 0;
    let _ = time_ntp::save_config(&app.time_cfg);
    if app.time_cfg.auto_tz {
        trigger_geo_detect(app);
    }
}

extern "C" fn on_time_manual_apply_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    let d = get_entry_text(app.time_manual_date_entry);
    let t = get_entry_text(app.time_manual_time_entry);
    match time_ntp::set_manual_local_datetime(&d, &t) {
        Ok(()) => {
            set_label(app.time_sync_lbl, "Manual date & time applied");
            refresh_time_clock(app);
        }
        Err(e) => set_label(app.time_sync_lbl, &e),
    }
}

fn save_current_time(app: &mut App) {
    app.time_cfg.ntp_enabled = unsafe { gtk_switch_get_active(app.time_ntp_sw) } != 0;
    app.time_cfg.auto_tz = unsafe { gtk_switch_get_active(app.time_auto_tz_sw) } != 0;
    app.time_cfg.use_24h = unsafe { gtk_switch_get_active(app.time_24h_sw) } != 0;
    let srv = get_entry_text(app.time_ntp_entry).trim().to_string();
    if !srv.is_empty() {
        app.time_cfg.ntp_server = srv;
    }
    if let Some(tz) = get_combo_id(app.time_tz_combo) {
        let _ = time_ntp::set_timezone(&tz);
    }
    let _ = time_ntp::save_config(&app.time_cfg);
    update_manual_time_sensitivity(app);
    refresh_time_clock(app);
    if app.time_cfg.ntp_enabled {
        trigger_ntp_sync(app);
    }
}

extern "C" fn on_footer_save_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    match app.active_page {
        "dictation" => save_current_yapyap(app),
        "keyboard" | "mouse" => save_current_input(app),
        "fonts" => save_current_fonts(app),
        "display" => save_current_display(app),
        "time" => save_current_time(app),
        _ => {}
    }
}

// ---------------- Lifecycle & Shortcuts ----------------

fn event_to_window_coords(
    w: *mut c_void,
    ev_win: *mut c_void,
    mut x: f64,
    mut y: f64,
) -> Option<(f64, f64)> {
    let top_win = unsafe { gtk_widget_get_window(w) };
    if top_win.is_null() {
        return None;
    }
    let mut cur = if ev_win.is_null() { top_win } else { ev_win };
    for _ in 0..32 {
        if cur == top_win {
            return Some((x, y));
        }
        let mut px = 0.0;
        let mut py = 0.0;
        unsafe {
            gdk_window_coords_to_parent(cur, x, y, &mut px, &mut py);
            cur = gdk_window_get_parent(cur);
        }
        if cur.is_null() {
            return None;
        }
        x = px;
        y = py;
    }
    None
}

fn window_resize_edge(w: *mut c_void, ev_win: *mut c_void, x: f64, y: f64) -> Option<c_int> {
    let (wx, wy) = event_to_window_coords(w, ev_win, x, y)?;
    let aw = unsafe { gtk_widget_get_allocated_width(w) } as f64;
    let ah = unsafe { gtk_widget_get_allocated_height(w) } as f64;
    let pad = WINDOW_SHADOW_PAD as f64;
    let outer = (pad - 12.0).max(0.0);
    let inner = pad + 5.0;
    let corner = pad + 16.0;

    if wx < outer || wx > aw - outer || wy < outer || wy > ah - outer {
        return None;
    }
    let on_left = wx < inner;
    let on_right = wx > aw - inner;
    let on_top = wy < inner;
    let on_bottom = wy > ah - inner;
    if !on_left && !on_right && !on_top && !on_bottom {
        return None;
    }
    let left = on_left || wx < corner;
    let right = on_right || wx > aw - corner;
    let top = on_top || wy < corner;
    let bottom = on_bottom || wy > ah - corner;
    match (top, bottom, left, right) {
        (true, _, true, _) => Some(0),  // NORTH_WEST
        (true, _, _, true) => Some(2),  // NORTH_EAST
        (true, _, _, _) => Some(1),     // NORTH
        (_, true, true, _) => Some(5),  // SOUTH_WEST
        (_, true, _, true) => Some(7),  // SOUTH_EAST
        (_, true, _, _) => Some(6),     // SOUTH
        (_, _, true, _) => Some(3),     // WEST
        (_, _, _, true) => Some(4),     // EAST
        _ => None,
    }
}

fn resize_cursor_name(edge: Option<c_int>) -> Option<&'static str> {
    match edge {
        Some(0) => Some("nw-resize"),
        Some(1) => Some("n-resize"),
        Some(2) => Some("ne-resize"),
        Some(3) => Some("w-resize"),
        Some(4) => Some("e-resize"),
        Some(5) => Some("sw-resize"),
        Some(6) => Some("s-resize"),
        Some(7) => Some("se-resize"),
        _ => None,
    }
}

fn update_resize_cursor(app: &mut App, edge: Option<c_int>) {
    if app.hover_resize_edge != edge {
        app.hover_resize_edge = edge;
        set_window_cursor_name(app.window, resize_cursor_name(edge));
    }
}

extern "C" fn on_window_drag_press(_w: *mut c_void, ev: *mut GdkEventButton, data: *mut c_void) -> c_int {
    let app = unsafe { &*(data as *const App) };
    let e = unsafe { &*ev };
    if e.typ == GDK_BUTTON_PRESS && e.button == 1 {
        if window_resize_edge(app.window, e.window, e.x, e.y).is_some() {
            return 0;
        }
        unsafe {
            gtk_window_begin_move_drag(
                app.window,
                e.button as c_int,
                e.x_root.round() as c_int,
                e.y_root.round() as c_int,
                e.time,
            );
        }
        return 1;
    }
    0
}

extern "C" fn on_window_edge_press(w: *mut c_void, ev: *mut GdkEventButton, _data: *mut c_void) -> c_int {
    let e = unsafe { &*ev };
    if e.typ != GDK_BUTTON_PRESS || e.button != 1 {
        return 0;
    }
    if let Some(ed) = window_resize_edge(w, e.window, e.x, e.y) {
        unsafe {
            gtk_window_begin_resize_drag(
                w,
                ed,
                e.button as c_int,
                e.x_root.round() as c_int,
                e.y_root.round() as c_int,
                e.time,
            );
        }
        return 1;
    }
    0
}

extern "C" fn on_window_edge_motion(w: *mut c_void, ev: *mut GdkEventMotion, data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    let e = unsafe { &*ev };
    let edge = window_resize_edge(w, e.window, e.x, e.y);
    update_resize_cursor(app, edge);
    0
}

extern "C" fn on_window_edge_enter(w: *mut c_void, ev: *mut GdkEventCrossing, data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    let e = unsafe { &*ev };
    let edge = window_resize_edge(w, e.window, e.x, e.y);
    update_resize_cursor(app, edge);
    0
}

extern "C" fn on_window_edge_leave(w: *mut c_void, ev: *mut GdkEventCrossing, data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    let e = unsafe { &*ev };
    if e.detail == GDK_NOTIFY_INFERIOR {
        let edge = window_resize_edge(w, e.window, e.x, e.y);
        update_resize_cursor(app, edge);
    } else {
        update_resize_cursor(app, None);
    }
    0
}

extern "C" fn on_close_clicked(_btn: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    stop_mic(app);
    unsafe { gtk_widget_destroy(app.window) };
}

extern "C" fn on_destroy(_w: *mut c_void, data: *mut c_void) {
    let app = unsafe { &mut *(data as *mut App) };
    stop_mic(app);
    app.ipc_listener = None;
    if !app.ipc_sock_path.is_empty() {
        let _ = std::fs::remove_file(&app.ipc_sock_path);
    }
    unsafe { gtk_main_quit() };
}

extern "C" fn on_key_press(w: *mut c_void, ev: *mut GdkEventKey, data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    let e = unsafe { &*ev };
    if app.yy_chord_recording {
        if e.keyval == GDK_KEY_ESCAPE {
            app.yy_chord_recording = false;
            app.yy_chord_held.clear();
            app.yy_chord_captured.clear();
            remove_class(app.yy_chord_btn, "recording");
            set_icon_btn_label(app.yy_chord_btn, &yapyap::format_chord_human(&app.yy_cfg.hotkey_chord));
            set_status(app, "Hotkey recording cancelled");
            return 1;
        }
        if let Some(kname) = yapyap::evdev_key_from_xkb_keycode(e.hardware_keycode) {
            let ks = kname.to_string();
            if !app.yy_chord_held.contains(&ks) {
                app.yy_chord_held.push(ks.clone());
            }
            if !app.yy_chord_captured.contains(&ks) {
                app.yy_chord_captured.push(ks);
            }
            set_icon_btn_label(app.yy_chord_btn, &yapyap::format_chord_human(&app.yy_chord_captured));
        }
        return 1;
    }
    if (e.state & GDK_CONTROL_MASK) != 0 && (e.keyval == GDK_KEY_Q || e.keyval == GDK_KEY_W) {
        stop_mic(app);
        unsafe { gtk_widget_destroy(w) };
        return 1;
    }
    if ((e.state & GDK_CONTROL_MASK) != 0 && e.keyval == GDK_KEY_F)
        || (e.keyval == GDK_KEY_SLASH && unsafe { gtk_widget_has_focus(app.search_entry) } == 0)
    {
        unsafe { gtk_widget_grab_focus(app.search_entry) };
        return 1;
    }
    if e.keyval == GDK_KEY_ESCAPE {
        if app.net_modal_open {
            close_net_modal(app);
            return 1;
        }
        let txt = get_entry_text(app.search_entry);
        if !txt.is_empty() {
            set_entry_text(app.search_entry, "");
            return 1;
        }
        stop_mic(app);
        unsafe { gtk_widget_destroy(w) };
        return 1;
    }
    0
}

extern "C" fn on_key_release(_w: *mut c_void, ev: *mut GdkEventKey, data: *mut c_void) -> c_int {
    let app = unsafe { &mut *(data as *mut App) };
    if !app.yy_chord_recording {
        return 0;
    }
    let e = unsafe { &*ev };
    if let Some(kname) = yapyap::evdev_key_from_xkb_keycode(e.hardware_keycode) {
        app.yy_chord_held.retain(|k| k != kname);
    }
    if app.yy_chord_held.is_empty() && !app.yy_chord_captured.is_empty() {
        app.yy_cfg.hotkey_chord = app.yy_chord_captured.clone();
        app.yy_chord_recording = false;
        app.yy_chord_captured.clear();
        remove_class(app.yy_chord_btn, "recording");
        let pretty = yapyap::format_chord_human(&app.yy_cfg.hotkey_chord);
        set_icon_btn_label(app.yy_chord_btn, &pretty);
        set_status(app, &format!("Hotkey set to {pretty} — click Save & Apply"));
    }
    1
}

// ---------------- Page Builders ----------------

fn wrap_scroll(body: *mut c_void) -> *mut c_void {
    unsafe {
        let sw = gtk_scrolled_window_new(ptr::null_mut(), ptr::null_mut());
        gtk_scrolled_window_set_policy(sw, GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
        gtk_container_add(sw, body);
        sw
    }
}

fn make_page_box() -> *mut c_void {
    unsafe {
        let b = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(b, "sh-pane-body");
        b
    }
}

fn single_instance_socket_path() -> String {
    if let Ok(rt) = env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return format!("{rt}/ferrite-settings.sock");
        }
    }
    "/tmp/ferrite-settings.sock".into()
}

fn main() {
    // Arch's gdk-pixbuf2 delegates PNG/SVG decoding to libglycin; disable its Linux-namespace
    // bubblewrap sandbox cleanly on Ferrite OS (which does not use mount/user namespaces).
    if env::var_os("GLYCIN_DISABLE_SANDBOX").is_none() {
        unsafe { env::set_var("GLYCIN_DISABLE_SANDBOX", "1") };
    }
    let mut initial_page = String::from(PAGES[0].id);
    let mut explicit_page = false;
    let mut set_time_arg: Option<String> = None;
    let mut ntp_sync_mode = false;
    let mut ntp_server_arg: Option<String> = None;
    let mut popover_arg: Option<String> = None;
    let mut menu_arg: Option<String> = None;
    let mut popover_mode = popover::PopoverMode::Click;
    let mut anchor_right: i32 = 160;
    let mut launcher_mode = false;
    let mut wallpaper_picker_mode = false;
    let mut file_picker_mode = false;
    let mut fp_mode = picker::PickerMode::OpenFile;
    let mut fp_title = String::from("Open File");
    let mut fp_accept = String::new();
    let mut fp_dir: Option<std::path::PathBuf> = None;
    let mut fp_default_name = String::new();
    let mut fp_filter_exts: Vec<String> = Vec::new();
    let mut fp_filter_label = String::from("Filtered");
    let mut toggle_icon_theme_mode = false;
    let mut ddc_probe_mode = false;
    let mut ddc_bump_arg: Option<i32> = None;

    let mut args = env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--page" || a == "-p" {
            if let Some(p) = args.next() {
                initial_page = p.to_ascii_lowercase();
                explicit_page = true;
            }
        } else if a == "--popover" {
            popover_arg = args.next();
        } else if a == "--menu" {
            menu_arg = args.next();
        } else if a == "--hover" {
            popover_mode = popover::PopoverMode::Hover;
        } else if a == "--hud" {
            popover_mode = popover::PopoverMode::Hud;
        } else if a == "--anchor-right" {
            if let Some(v) = args.next().and_then(|s| s.parse::<i32>().ok()) {
                anchor_right = v;
            }
        } else if a == "--launcher" {
            launcher_mode = true;
        } else if a == "--wallpaper-picker" {
            wallpaper_picker_mode = true;
        } else if a == "--file-picker" {
            file_picker_mode = true;
        } else if a == "--mode" {
            if let Some(m) = args.next() {
                fp_mode = match m.as_str() {
                    "save" => picker::PickerMode::SaveFile,
                    "folder" | "dir" | "directory" => picker::PickerMode::SelectFolder,
                    _ => picker::PickerMode::OpenFile,
                };
            }
        } else if a == "--title" {
            if let Some(t) = args.next() {
                fp_title = t;
            }
        } else if a == "--accept" {
            if let Some(l) = args.next() {
                fp_accept = l;
            }
        } else if a == "--dir" {
            if let Some(d) = args.next() {
                if !d.is_empty() {
                    fp_dir = Some(std::path::PathBuf::from(d));
                }
            }
        } else if a == "--name" {
            if let Some(n) = args.next() {
                fp_default_name = n;
            }
        } else if a == "--filter-exts" {
            if let Some(exts) = args.next() {
                fp_filter_exts = exts
                    .split(',')
                    .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        } else if a == "--filter-label" {
            if let Some(l) = args.next() {
                fp_filter_label = l;
            }
        } else if a == "--toggle-icon-theme" {
            toggle_icon_theme_mode = true;
        } else if a == "--ddc-probe" {
            ddc_probe_mode = true;
        } else if a == "--ddc-bump" {
            if let Some(v) = args.next().and_then(|s| s.parse::<i32>().ok()) {
                ddc_bump_arg = Some(v);
            }
        } else if a == "--set-time" {
            set_time_arg = args.next();
        } else if a == "--ntp-sync" {
            ntp_sync_mode = true;
            if let Some(next) = args.next() {
                if !next.starts_with('-') {
                    ntp_server_arg = Some(next);
                }
            }
        }
    }

    // Headless DDC/CI probe/bump helpers for ferrite-bar
    if ddc_probe_mode {
        let _ = ddc::probe_primary_monitor();
        return;
    }
    if let Some(delta) = ddc_bump_arg {
        if let Err(e) = ddc::bump_brightness(delta) {
            eprintln!("ferrite-settings --ddc-bump: {e}");
            std::process::exit(1);
        }
        return;
    }

    if launcher_mode {
        launcher::run_launcher();
        return;
    }
    if wallpaper_picker_mode {
        launcher::run_wallpaper_picker();
        return;
    }
    if file_picker_mode {
        let accept_label = if fp_accept.is_empty() {
            match fp_mode {
                picker::PickerMode::OpenFile => "Open".into(),
                picker::PickerMode::SaveFile => "Save".into(),
                picker::PickerMode::SelectFolder => "Select Folder".into(),
            }
        } else {
            fp_accept
        };
        let chosen = picker::run_file_picker(picker::PickerOptions {
            mode: fp_mode,
            title: fp_title,
            accept_label,
            start_dir: fp_dir,
            default_name: fp_default_name,
            filter_exts: fp_filter_exts,
            filter_label: fp_filter_label,
            show_image_preview: true,
        });
        if let Some(p) = chosen {
            println!("{}", p.to_string_lossy());
            return;
        }
        std::process::exit(1);
    }
    if toggle_icon_theme_mode {
        launcher::toggle_icon_theme();
        return;
    }

    // Quick tray callout popover or right-click callout context menu
    if let Some(kind) = menu_arg {
        popover::run_popover(&kind, true, anchor_right, popover::PopoverMode::Click);
        return;
    }
    if let Some(kind) = popover_arg {
        popover::run_popover(&kind, false, anchor_right, popover_mode);
        return;
    }

    // Headless helper mode for sudo-elevated clock updates
    if let Some(spec) = set_time_arg {
        let Some((s_str, ns_str)) = spec.split_once(':') else {
            std::process::exit(2);
        };
        let (Ok(sec), Ok(nsec)) = (s_str.parse::<u64>(), ns_str.parse::<u32>()) else {
            std::process::exit(2);
        };
        if let Err(e) = time_ntp::apply_system_time(sec, nsec) {
            eprintln!("ferrite-settings --set-time: {e}");
            std::process::exit(1);
        }
        return;
    }

    // Headless NTP (+ optional initial auto-timezone) sync mode for boot/autostart
    if ntp_sync_mode {
        let mut cfg = time_ntp::load_config();
        let srv = ntp_server_arg.unwrap_or_else(|| cfg.ntp_server.clone());
        if cfg.auto_tz && !std::path::Path::new("/etc/localtime").exists() {
            if let Ok(loc) = time_ntp::detect_location() {
                let _ = time_ntp::set_timezone(&loc.timezone);
                cfg.location_label = loc.label;
                let _ = time_ntp::save_config(&cfg);
            }
        }
        if cfg.ntp_enabled {
            match time_ntp::sync_ntp(&srv) {
                Ok(r) => println!("NTP synced with {} (offset {:+.1} ms)", r.server, r.offset_ms),
                Err(e) => {
                    eprintln!("NTP sync failed: {e}");
                    std::process::exit(1);
                }
            }
        }
        return;
    }

    // Single-instance enforcement: if already running, raise it (and switch page) then exit.
    let ipc_sock_path = single_instance_socket_path();
    if let Ok(mut stream) = UnixStream::connect(&ipc_sock_path) {
        let msg = if explicit_page { initial_page.as_str() } else { "present" };
        let _ = stream.write_all(msg.as_bytes());
        return;
    }
    let _ = std::fs::remove_file(&ipc_sock_path);
    let ipc_listener = UnixListener::bind(&ipc_sock_path).ok().map(|l| {
        let _ = l.set_nonblocking(true);
        l
    });

    audio::silence_alsa_stderr();

    unsafe {
        let prg = cstr("ferrite-settings");
        let app_name = cstr("Ferrite Settings");
        g_set_prgname(prg.as_ptr());
        g_set_application_name(app_name.as_ptr());

        let mut argc: c_int = 0;
        let mut argv: *mut *mut c_char = ptr::null_mut();
        gtk_init(&mut argc, &mut argv);
        init_ferrite_icon_paths();

        // Load Ferrite-Dark base theme + layout CSS
        let full_css = format!("{THEME_CSS}\n{APP_CSS}");
        let prov = gtk_css_provider_new();
        let css_c = cstr(&full_css);
        gtk_css_provider_load_from_data(prov, css_c.as_ptr(), -1, ptr::null_mut());
        gtk_style_context_add_provider_for_screen(
            gdk_screen_get_default(),
            prov,
            GTK_STYLE_PROVIDER_PRIORITY_USER,
        );
        g_object_unref(prov);

        let window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
        add_class(window, "ferrite-settings");
        gtk_widget_add_events(
            window,
            GDK_BUTTON_PRESS_MASK
                | GDK_POINTER_MOTION_MASK
                | GDK_ENTER_NOTIFY_MASK
                | GDK_LEAVE_NOTIFY_MASK,
        );
        let title_c = cstr("Settings");
        gtk_window_set_title(window, title_c.as_ptr());
        let icon_c = cstr("ferrite-os");
        gtk_window_set_icon_name(window, icon_c.as_ptr());
        gtk_window_set_default_size(
            window,
            1062 + WINDOW_SHADOW_PAD * 2,
            827 + WINDOW_SHADOW_PAD * 2,
        );
        gtk_window_set_resizable(window, 1);

        // Borderless clean split-pane squircle layout wrapped in GtkOverlay for in-window modal sheets
        let root_overlay = gtk_overlay_new();
        let root_h = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        gtk_container_add(root_overlay, root_h);
        gtk_container_add(window, root_overlay);

        // ---- Left 240px Navigation Rail ----
        let rail = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(rail, "sh-rail");
        gtk_widget_set_size_request(rail, 240, -1);
        gtk_box_pack_start(root_h, rail, 0, 0, 0);

        // Search box with `/` badge
        let search_wrap = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
        add_class(search_wrap, "sh-search-wrap");
        gtk_widget_set_margin_top(search_wrap, 18);
        gtk_widget_set_margin_bottom(search_wrap, 12);
        gtk_widget_set_margin_start(search_wrap, 14);
        gtk_widget_set_margin_end(search_wrap, 14);
        attach_squircle(search_wrap, SquircleKind::Search);
        let search_ico = make_icon("ferrite-search-symbolic", 15);
        add_class(search_ico, "sh-nav-icon");
        let search_entry = gtk_entry_new();
        let ph_c = cstr("Search settings...");
        gtk_entry_set_placeholder_text(search_entry, ph_c.as_ptr());
        let search_keycap = make_label("/", "sh-keycap");
        gtk_label_set_xalign(search_keycap, 0.5);
        gtk_widget_set_halign(search_keycap, GTK_ALIGN_CENTER);
        gtk_widget_set_valign(search_keycap, GTK_ALIGN_CENTER);
        let search_clear_btn = make_icon_button("ferrite-clear-symbolic", "", Some("flat"));
        add_class(search_clear_btn, "sh-search-clear");
        gtk_widget_set_valign(search_clear_btn, GTK_ALIGN_CENTER);
        let clr_tip = cstr("Clear search");
        gtk_widget_set_tooltip_text(search_clear_btn, clr_tip.as_ptr());
        gtk_widget_show_all(search_clear_btn);
        gtk_widget_set_no_show_all(search_clear_btn, 1);
        gtk_widget_set_visible(search_clear_btn, 0);
        gtk_box_pack_start(search_wrap, search_ico, 0, 0, 0);
        gtk_box_pack_start(search_wrap, search_entry, 1, 1, 0);
        gtk_box_pack_end(search_wrap, search_clear_btn, 0, 0, 0);
        gtk_box_pack_end(search_wrap, search_keycap, 0, 0, 0);
        gtk_box_pack_start(rail, search_wrap, 0, 0, 0);

        let nav_list = gtk_list_box_new();
        add_class(nav_list, "sh-nav-list");
        gtk_list_box_set_selection_mode(nav_list, GTK_SELECTION_SINGLE);

        let mut nav_entries: Vec<NavEntry> = Vec::new();
        let mut nav_sections: Vec<NavSection> = Vec::new();
        let mut last_section = "";
        for &page in PAGES {
            if page.section != last_section {
                let is_first = last_section.is_empty();
                last_section = page.section;
                let sec_row = gtk_list_box_row_new();
                add_class(sec_row, "sh-nav-sec-row");
                gtk_widget_set_sensitive(sec_row, 0);
                let sec_lbl = make_label(page.section, "sh-nav-section");
                if is_first {
                    add_class(sec_lbl, "sh-nav-section-first");
                }
                gtk_container_add(sec_row, sec_lbl);
                gtk_container_add(nav_list, sec_row);
                nav_sections.push(NavSection { name: page.section, row: sec_row });
            }
            let row = gtk_list_box_row_new();
            add_class(row, "sh-nav-row");
            gtk_widget_set_margin_top(row, 1);
            gtk_widget_set_margin_bottom(row, 1);
            attach_squircle(row, SquircleKind::NavRow);
            let hb = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
            add_class(hb, "sh-nav-item");
            let ico = make_icon(page.icon, 16);
            add_class(ico, "sh-nav-icon");
            let lbl = make_label(page.title, "sh-nav-label");
            gtk_box_pack_start(hb, ico, 0, 0, 0);
            gtk_box_pack_start(hb, lbl, 1, 1, 0);
            gtk_container_add(row, hb);
            gtk_container_add(nav_list, row);
            nav_entries.push(NavEntry { page, row });
        }
        let nav_scroll = wrap_scroll(nav_list);
        add_class(nav_scroll, "sh-nav-scroll");
        gtk_box_pack_start(rail, nav_scroll, 1, 1, 0);

        // Rail bottom Ferrite identity footer (exact 56px height matching right action footer, draggable)
        let rail_foot_ebox = gtk_event_box_new();
        gtk_event_box_set_visible_window(rail_foot_ebox, 0);
        gtk_widget_add_events(rail_foot_ebox, GDK_BUTTON_PRESS_MASK);
        let rail_foot = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        add_class(rail_foot, "sh-rail-footer");
        gtk_widget_set_size_request(rail_foot, -1, 56);
        let foot_ico = make_icon("ferrite-logo-symbolic", 18);
        add_class(foot_ico, "sh-nav-icon");
        gtk_widget_set_valign(foot_ico, GTK_ALIGN_CENTER);
        let foot_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 1);
        gtk_widget_set_valign(foot_col, GTK_ALIGN_CENTER);
        gtk_box_pack_start(foot_col, make_label("Ferrite OS", "sh-brand-title"), 0, 0, 0);
        gtk_box_pack_start(foot_col, make_label("System Settings", "sh-brand-sub"), 0, 0, 0);
        gtk_box_pack_start(rail_foot, foot_ico, 0, 0, 0);
        gtk_box_pack_start(rail_foot, foot_col, 1, 1, 0);
        gtk_container_add(rail_foot_ebox, rail_foot);
        gtk_box_pack_end(rail, rail_foot_ebox, 0, 0, 0);

        // ---- Right Content Pane ----
        let right_v = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(right_v, "sh-right-pane");
        gtk_box_pack_start(root_h, right_v, 1, 1, 0);

        // Top Pane Header (entire header is draggable to move the window)
        let hdr_ebox = gtk_event_box_new();
        gtk_event_box_set_visible_window(hdr_ebox, 0);
        gtk_widget_add_events(hdr_ebox, GDK_BUTTON_PRESS_MASK);
        let hdr = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
        add_class(hdr, "sh-pane-header");
        let pane_title = make_label(PAGES[0].title, "sh-pane-title");
        gtk_widget_set_valign(pane_title, GTK_ALIGN_CENTER);
        let close_btn = make_icon_button("ferrite-close-symbolic", "", Some("flat"));
        add_class(close_btn, "sh-close-btn");
        gtk_widget_set_valign(close_btn, GTK_ALIGN_CENTER);
        gtk_box_pack_start(hdr, pane_title, 1, 1, 0);
        gtk_box_pack_end(hdr, close_btn, 0, 0, 0);
        gtk_container_add(hdr_ebox, hdr);
        gtk_box_pack_start(right_v, hdr_ebox, 0, 0, 0);

        // Stack of pages
        let stack = gtk_stack_new();
        gtk_stack_set_transition_type(stack, GTK_STACK_TRANSITION_CROSSFADE);
        gtk_stack_set_transition_duration(stack, 140);
        gtk_box_pack_start(right_v, stack, 1, 1, 0);

        // ================= PAGE 1: SOUND =================
        let sound_body = make_page_box();

        let grp_out = make_group("Output");
        let out_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(out_combo, 280, -1);
        gtk_box_pack_start(
            grp_out,
            make_row("Output device", "", out_combo),
            0, 0, 0,
        );

        let vol_ctrl = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let mute_btn = make_icon_button("ferrite-sound-symbolic", "", Some("flat"));
        add_class(mute_btn, "sh-mute-btn");
        let mute_tip = cstr("Toggle mute");
        gtk_widget_set_tooltip_text(mute_btn, mute_tip.as_ptr());
        let vol_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
        gtk_scale_set_draw_value(vol_scale, 0);
        gtk_widget_set_size_request(vol_scale, 195, -1);
        let vol_val_lbl = make_label("100%", "sh-value-mono");
        gtk_widget_set_size_request(vol_val_lbl, 46, -1);
        gtk_label_set_xalign(vol_val_lbl, 1.0);
        gtk_box_pack_start(vol_ctrl, mute_btn, 0, 0, 0);
        gtk_box_pack_start(vol_ctrl, vol_scale, 1, 1, 0);
        gtk_box_pack_start(vol_ctrl, vol_val_lbl, 0, 0, 0);
        gtk_box_pack_start(
            grp_out,
            make_row("Master volume", "", vol_ctrl),
            0, 0, 0,
        );

        let chime_btn = make_icon_button("ferrite-play-symbolic", "Play L/R Chime", None);
        attach_squircle(chime_btn, SquircleKind::Button);
        gtk_box_pack_start(
            grp_out,
            make_row("Channel test", "", chime_btn),
            0, 0, 0,
        );
        gtk_box_pack_start(sound_body, grp_out, 0, 0, 0);

        let grp_in = make_group("Microphone");
        let in_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(in_combo, 280, -1);
        gtk_box_pack_start(
            grp_in,
            make_row("Input device", "", in_combo),
            0, 0, 0,
        );

        let mic_vol_ctrl = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let mic_mute_btn = make_icon_button("ferrite-mic-symbolic", "", Some("flat"));
        add_class(mic_mute_btn, "sh-mute-btn");
        let mic_mute_tip = cstr("Toggle microphone mute");
        gtk_widget_set_tooltip_text(mic_mute_btn, mic_mute_tip.as_ptr());
        let mic_vol_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
        gtk_scale_set_draw_value(mic_vol_scale, 0);
        gtk_widget_set_size_request(mic_vol_scale, 195, -1);
        let mic_vol_val_lbl = make_label("100%", "sh-value-mono");
        gtk_widget_set_size_request(mic_vol_val_lbl, 46, -1);
        gtk_label_set_xalign(mic_vol_val_lbl, 1.0);
        gtk_box_pack_start(mic_vol_ctrl, mic_mute_btn, 0, 0, 0);
        gtk_box_pack_start(mic_vol_ctrl, mic_vol_scale, 1, 1, 0);
        gtk_box_pack_start(mic_vol_ctrl, mic_vol_val_lbl, 0, 0, 0);
        gtk_box_pack_start(
            grp_in,
            make_row("Microphone volume", "", mic_vol_ctrl),
            0, 0, 0,
        );

        let mic_hear_switch = gtk_switch_new();
        gtk_box_pack_start(
            grp_in,
            make_row("Hear microphone", "Play mic through speakers during test", mic_hear_switch),
            0, 0, 0,
        );

        let mic_test_btn = make_icon_button("ferrite-mic-symbolic", "Test Microphone", None);
        attach_squircle(mic_test_btn, SquircleKind::Button);
        gtk_box_pack_start(
            grp_in,
            make_row("Input monitor", "", mic_test_btn),
            0, 0, 0,
        );

        let meter_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
        add_class(meter_row, "sh-meter-inline");
        let mic_bar = gtk_progress_bar_new();
        gtk_progress_bar_set_show_text(mic_bar, 0);
        gtk_widget_set_valign(mic_bar, GTK_ALIGN_CENTER);
        let mic_pct_lbl = make_label("—", "sh-value-mono");
        gtk_widget_set_size_request(mic_pct_lbl, 38, -1);
        gtk_label_set_xalign(mic_pct_lbl, 1.0);
        gtk_box_pack_start(meter_row, mic_bar, 1, 1, 0);
        gtk_box_pack_end(meter_row, mic_pct_lbl, 0, 0, 0);
        gtk_box_pack_start(grp_in, meter_row, 0, 0, 0);

        let mic_err_lbl = make_label("", "sh-row-subtitle");
        gtk_widget_set_no_show_all(mic_err_lbl, 1);
        gtk_widget_set_visible(mic_err_lbl, 0);
        gtk_widget_set_margin_top(mic_err_lbl, 6);
        gtk_box_pack_start(grp_in, mic_err_lbl, 0, 0, 0);
        gtk_box_pack_start(sound_body, grp_in, 0, 0, 0);

        let p_sound = cstr("sound");
        gtk_stack_add_named(stack, wrap_scroll(sound_body), p_sound.as_ptr());

        // ================= PAGE 2: DICTATION (YAPYAP) =================
        let yy_cfg = yapyap::load_config();
        let dict_body = make_page_box();

        let grp_yy_svc = make_group("Service");
        let yy_daemon_sw = gtk_switch_new();
        gtk_box_pack_start(
            grp_yy_svc,
            make_row("YapYap dictation", "Push-to-talk voice dictation", yy_daemon_sw),
            0, 0, 0,
        );

        let yy_autostart_sw = gtk_switch_new();
        gtk_switch_set_active(yy_autostart_sw, if yy_cfg.autostart { 1 } else { 0 });
        gtk_box_pack_start(
            grp_yy_svc,
            make_row("Start at login", "", yy_autostart_sw),
            0, 0, 0,
        );

        let yy_state_pill = make_pill("Stopped", "sh-pill-neutral");
        let yy_last_lbl = make_label("Checking daemon status…", "sh-row-subtitle");
        gtk_label_set_line_wrap(yy_last_lbl, 1);
        let yy_last_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        add_class(yy_last_box, "sh-meter-box");
        gtk_box_pack_start(yy_last_box, yy_state_pill, 0, 0, 0);
        gtk_box_pack_start(yy_last_box, yy_last_lbl, 1, 1, 0);
        gtk_box_pack_start(grp_yy_svc, yy_last_box, 0, 0, 0);
        gtk_box_pack_start(dict_body, grp_yy_svc, 0, 0, 0);

        let grp_yy_srv = make_group("Transcription Server");

        // Local vs Remote segmented toggle
        let seg_track = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 3);
        add_class(seg_track, "sh-seg-track");
        attach_squircle(seg_track, SquircleKind::Inset);
        gtk_widget_set_size_request(seg_track, 290, 34);
        let yy_seg_remote = make_icon_button("", "Remote server", Some("sh-seg-btn"));
        let yy_seg_local = make_icon_button("", "Local Whisper", Some("sh-seg-btn"));
        gtk_box_pack_start(seg_track, yy_seg_remote, 1, 1, 0);
        gtk_box_pack_start(seg_track, yy_seg_local, 1, 1, 0);
        gtk_box_pack_start(
            grp_yy_srv,
            make_row("Mode", "", seg_track),
            0, 0, 0,
        );

        // Remote server container
        let yy_remote_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        let yy_url_entry = gtk_entry_new();
        gtk_widget_set_size_request(yy_url_entry, 290, -1);
        set_entry_text(yy_url_entry, &yy_cfg.server_url);
        let url_ph = cstr("http://127.0.0.1:8122");
        gtk_entry_set_placeholder_text(yy_url_entry, url_ph.as_ptr());
        gtk_box_pack_start(
            yy_remote_box,
            make_row("Server URL", "", yy_url_entry),
            0, 0, 0,
        );

        let yy_token_entry = gtk_entry_new();
        gtk_widget_set_size_request(yy_token_entry, 290, -1);
        gtk_entry_set_visibility(yy_token_entry, 0);
        set_entry_text(yy_token_entry, &yy_cfg.server_token);
        let tok_ph = cstr("Optional bearer token");
        gtk_entry_set_placeholder_text(yy_token_entry, tok_ph.as_ptr());
        let eye_ic = cstr("ferrite-eye-symbolic");
        let eye_tip = cstr("Show token");
        gtk_entry_set_icon_from_icon_name(yy_token_entry, GTK_ENTRY_ICON_SECONDARY, eye_ic.as_ptr());
        gtk_entry_set_icon_activatable(yy_token_entry, GTK_ENTRY_ICON_SECONDARY, 1);
        gtk_entry_set_icon_tooltip_text(yy_token_entry, GTK_ENTRY_ICON_SECONDARY, eye_tip.as_ptr());
        gtk_box_pack_start(
            yy_remote_box,
            make_row("API token", "Saved locally (mode 0600)", yy_token_entry),
            0, 0, 0,
        );

        let test_ctrl = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
        let yy_test_btn = make_icon_button("ferrite-network-symbolic", "Test Connection", None);
        attach_squircle(yy_test_btn, SquircleKind::Button);
        gtk_widget_set_halign(yy_test_btn, GTK_ALIGN_END);
        let yy_test_lbl = make_label(" ", "sh-text-muted-sm");
        gtk_label_set_xalign(yy_test_lbl, 1.0);
        gtk_widget_set_halign(yy_test_lbl, GTK_ALIGN_END);
        gtk_box_pack_start(test_ctrl, yy_test_btn, 0, 0, 0);
        gtk_box_pack_start(test_ctrl, yy_test_lbl, 0, 0, 0);
        gtk_box_pack_start(
            yy_remote_box,
            make_row("Connection check", "", test_ctrl),
            0, 0, 0,
        );
        gtk_widget_show_all(yy_remote_box);
        gtk_widget_set_no_show_all(yy_remote_box, 1);
        gtk_box_pack_start(grp_yy_srv, yy_remote_box, 0, 0, 0);

        // Local Whisper container
        let yy_local_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        let yy_local_model_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(yy_local_model_combo, 290, -1);
        gtk_box_pack_start(
            yy_local_box,
            make_row("Whisper model", "", yy_local_model_combo),
            0, 0, 0,
        );

        let dl_ctrl = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
        let yy_local_dl_btn = make_icon_button("ferrite-download-symbolic", "Download", None);
        attach_squircle(yy_local_dl_btn, SquircleKind::Button);
        gtk_widget_set_halign(yy_local_dl_btn, GTK_ALIGN_END);
        gtk_widget_show_all(yy_local_dl_btn);
        gtk_widget_set_no_show_all(yy_local_dl_btn, 1);
        let yy_local_status_lbl = make_label(" ", "sh-text-muted-sm");
        gtk_label_set_xalign(yy_local_status_lbl, 1.0);
        gtk_widget_set_halign(yy_local_status_lbl, GTK_ALIGN_END);
        let yy_local_dl_bar = gtk_progress_bar_new();
        add_class(yy_local_dl_bar, "sh-bento-bar");
        add_class(yy_local_dl_bar, "bar-info");
        gtk_progress_bar_set_show_text(yy_local_dl_bar, 0);
        gtk_widget_set_size_request(yy_local_dl_bar, 290, -1);
        gtk_widget_set_no_show_all(yy_local_dl_bar, 1);
        gtk_widget_set_visible(yy_local_dl_bar, 0);
        gtk_box_pack_start(dl_ctrl, yy_local_dl_btn, 0, 0, 0);
        gtk_box_pack_start(dl_ctrl, yy_local_status_lbl, 0, 0, 0);
        gtk_box_pack_start(dl_ctrl, yy_local_dl_bar, 0, 0, 0);
        gtk_box_pack_start(
            yy_local_box,
            make_row("Runtime & model", "~/.local/share/ferrite/dictation", dl_ctrl),
            0, 0, 0,
        );
        gtk_widget_show_all(yy_local_box);
        gtk_widget_set_no_show_all(yy_local_box, 1);
        gtk_box_pack_start(grp_yy_srv, yy_local_box, 0, 0, 0);
        gtk_box_pack_start(dict_body, grp_yy_srv, 0, 0, 0);

        let grp_yy_beh = make_group("Hotkey & Audio");
        let yy_chord_btn = make_icon_button(
            "ferrite-keyboard-symbolic",
            &yapyap::format_chord_human(&yy_cfg.hotkey_chord),
            Some("sh-chord-btn"),
        );
        attach_squircle(yy_chord_btn, SquircleKind::Chord);
        gtk_widget_set_size_request(yy_chord_btn, 290, -1);
        gtk_box_pack_start(
            grp_yy_beh,
            make_row("Push-to-talk hotkey", "Click, then hold keys to record", yy_chord_btn),
            0, 0, 0,
        );

        let yy_mic_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(yy_mic_combo, 290, -1);
        gtk_box_pack_start(
            grp_yy_beh,
            make_row("Dictation microphone", "", yy_mic_combo),
            0, 0, 0,
        );

        let yy_mode_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(yy_mode_combo, 290, -1);
        combo_append(yy_mode_combo, "type", "Type (Wayland keyboard)");
        combo_append(yy_mode_combo, "stdout", "Print to stdout");
        set_combo_id(yy_mode_combo, &yy_cfg.output_mode);
        gtk_box_pack_start(
            grp_yy_beh,
            make_row("Output mode", "", yy_mode_combo),
            0, 0, 0,
        );

        let yy_duck_sw = gtk_switch_new();
        gtk_switch_set_active(yy_duck_sw, if yy_cfg.ducking_enabled { 1 } else { 0 });
        gtk_box_pack_start(
            grp_yy_beh,
            make_row("Audio ducking", "Lower playback volume while speaking", yy_duck_sw),
            0, 0, 0,
        );

        let duck_ctrl = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let yy_duck_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 5.0);
        gtk_scale_set_draw_value(yy_duck_scale, 0);
        gtk_widget_set_size_request(yy_duck_scale, 160, -1);
        let duck_pct = (yy_cfg.ducking_volume * 100.0).round() as u32;
        gtk_range_set_value(yy_duck_scale, duck_pct as f64);
        let yy_duck_val_lbl = make_label(&format!("{duck_pct}%"), "sh-value-mono");
        gtk_widget_set_size_request(yy_duck_val_lbl, 42, -1);
        gtk_label_set_xalign(yy_duck_val_lbl, 1.0);
        gtk_box_pack_start(duck_ctrl, yy_duck_scale, 1, 1, 0);
        gtk_box_pack_start(duck_ctrl, yy_duck_val_lbl, 0, 0, 0);
        gtk_box_pack_start(
            grp_yy_beh,
            make_row("Ducking level", "", duck_ctrl),
            0, 0, 0,
        );
        gtk_box_pack_start(dict_body, grp_yy_beh, 0, 0, 0);

        let p_dict = cstr("dictation");
        gtk_stack_add_named(stack, wrap_scroll(dict_body), p_dict.as_ptr());

        // ================= PAGE 3: KEYBOARD =================
        let inp = input::load_settings();
        let kb_body = make_page_box();

        let grp_kb_lay = make_group("Layout & Modifiers");
        let kb_layout_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(kb_layout_combo, 260, -1);
        for &(code, label) in input::XKB_LAYOUTS {
            combo_append(kb_layout_combo, code, label);
        }
        if !input::XKB_LAYOUTS.iter().any(|&(c, _)| c == inp.xkb_layout) && !inp.xkb_layout.is_empty() {
            combo_append(kb_layout_combo, &inp.xkb_layout, &inp.xkb_layout);
        }
        set_combo_id(kb_layout_combo, if inp.xkb_layout.is_empty() { "us" } else { &inp.xkb_layout });
        gtk_box_pack_start(
            grp_kb_lay,
            make_row("Keyboard layout", "", kb_layout_combo),
            0, 0, 0,
        );

        let kb_variant_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(kb_variant_combo, 260, -1);
        for &(code, label) in input::XKB_VARIANTS {
            combo_append(kb_variant_combo, code, label);
        }
        if !input::XKB_VARIANTS.iter().any(|&(c, _)| c == inp.xkb_variant) && !inp.xkb_variant.is_empty() {
            combo_append(kb_variant_combo, &inp.xkb_variant, &inp.xkb_variant);
        }
        set_combo_id(kb_variant_combo, &inp.xkb_variant);
        gtk_box_pack_start(
            grp_kb_lay,
            make_row("Layout variant", "", kb_variant_combo),
            0, 0, 0,
        );

        let kb_caps_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(kb_caps_combo, 260, -1);
        for &(code, label) in input::CAPS_OPTIONS {
            combo_append(kb_caps_combo, code, label);
        }
        set_combo_id(kb_caps_combo, &inp.caps_option);
        gtk_box_pack_start(
            grp_kb_lay,
            make_row("Caps Lock behavior", "", kb_caps_combo),
            0, 0, 0,
        );

        let kb_swap_win_sw = gtk_switch_new();
        gtk_switch_set_active(kb_swap_win_sw, if inp.swap_lalt_lwin { 1 } else { 0 });
        gtk_box_pack_start(
            grp_kb_lay,
            make_row("Swap Left Alt and Super", "macOS-style modifier layout", kb_swap_win_sw),
            0, 0, 0,
        );

        let kb_swap_ctl_sw = gtk_switch_new();
        gtk_switch_set_active(kb_swap_ctl_sw, if inp.swap_lalt_lctl { 1 } else { 0 });
        gtk_box_pack_start(
            grp_kb_lay,
            make_row("Swap Left Alt and Control", "", kb_swap_ctl_sw),
            0, 0, 0,
        );
        gtk_box_pack_start(kb_body, grp_kb_lay, 0, 0, 0);

        let grp_kb_rep = make_group("Repeat & Boot State");
        let (kb_rate_w, kb_rate_step) = make_stepper(inp.repeat_rate, 10, 100, 5, "/s");
        gtk_box_pack_start(
            grp_kb_rep,
            make_row("Repeat rate", "", kb_rate_w),
            0, 0, 0,
        );

        let (kb_delay_w, kb_delay_step) = make_stepper(inp.repeat_delay, 100, 1000, 25, "ms");
        gtk_box_pack_start(
            grp_kb_rep,
            make_row("Repeat delay", "", kb_delay_w),
            0, 0, 0,
        );

        let kb_numlock_sw = gtk_switch_new();
        gtk_switch_set_active(kb_numlock_sw, if inp.numlock { 1 } else { 0 });
        gtk_box_pack_start(
            grp_kb_rep,
            make_row("NumLock on login", "", kb_numlock_sw),
            0, 0, 0,
        );
        gtk_box_pack_start(kb_body, grp_kb_rep, 0, 0, 0);

        let p_kb = cstr("keyboard");
        gtk_stack_add_named(stack, wrap_scroll(kb_body), p_kb.as_ptr());

        // ================= PAGE 4: MOUSE =================
        let ms_body = make_page_box();

        let grp_ms_ptr = make_group("Pointer & Acceleration");
        let ms_accel_combo = gtk_combo_box_text_new();
        combo_append(ms_accel_combo, "flat", "Flat (raw 1:1 tracking)");
        combo_append(ms_accel_combo, "adaptive", "Adaptive acceleration");
        set_combo_id(ms_accel_combo, &inp.accel_profile);
        gtk_box_pack_start(
            grp_ms_ptr,
            make_row("Acceleration profile", "", ms_accel_combo),
            0, 0, 0,
        );

        let spd_ctrl = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let ms_speed_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, -1.0, 1.0, 0.05);
        gtk_scale_set_draw_value(ms_speed_scale, 0);
        gtk_widget_set_size_request(ms_speed_scale, 180, -1);
        gtk_range_set_value(ms_speed_scale, inp.pointer_speed);
        let ms_speed_lbl = make_label(&format!("{:+.2}", inp.pointer_speed), "sh-value-mono");
        gtk_widget_set_size_request(ms_speed_lbl, 46, -1);
        gtk_label_set_xalign(ms_speed_lbl, 1.0);
        gtk_box_pack_start(spd_ctrl, ms_speed_scale, 1, 1, 0);
        gtk_box_pack_start(spd_ctrl, ms_speed_lbl, 0, 0, 0);
        gtk_box_pack_start(
            grp_ms_ptr,
            make_row("Pointer speed", "", spd_ctrl),
            0, 0, 0,
        );

        let scr_ctrl = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let ms_scroll_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.2, 4.0, 0.1);
        gtk_scale_set_draw_value(ms_scroll_scale, 0);
        gtk_widget_set_size_request(ms_scroll_scale, 180, -1);
        gtk_range_set_value(ms_scroll_scale, inp.scroll_factor);
        let ms_scroll_lbl = make_label(&format!("{:.1}×", inp.scroll_factor), "sh-value-mono");
        gtk_widget_set_size_request(ms_scroll_lbl, 46, -1);
        gtk_label_set_xalign(ms_scroll_lbl, 1.0);
        gtk_box_pack_start(scr_ctrl, ms_scroll_scale, 1, 1, 0);
        gtk_box_pack_start(scr_ctrl, ms_scroll_lbl, 0, 0, 0);
        gtk_box_pack_start(
            grp_ms_ptr,
            make_row("Scroll wheel speed", "", scr_ctrl),
            0, 0, 0,
        );
        gtk_box_pack_start(ms_body, grp_ms_ptr, 0, 0, 0);

        let grp_ms_btn = make_group("Scrolling & Buttons");
        let ms_natural_sw = gtk_switch_new();
        gtk_switch_set_active(ms_natural_sw, if inp.natural_scroll { 1 } else { 0 });
        gtk_box_pack_start(
            grp_ms_btn,
            make_row("Natural scrolling", "", ms_natural_sw),
            0, 0, 0,
        );

        let ms_left_sw = gtk_switch_new();
        gtk_switch_set_active(ms_left_sw, if inp.left_handed { 1 } else { 0 });
        gtk_box_pack_start(
            grp_ms_btn,
            make_row("Left-handed buttons", "", ms_left_sw),
            0, 0, 0,
        );

        let ms_middle_sw = gtk_switch_new();
        gtk_switch_set_active(ms_middle_sw, if inp.middle_emulation { 1 } else { 0 });
        gtk_box_pack_start(
            grp_ms_btn,
            make_row("Middle-click emulation", "Left + right click together", ms_middle_sw),
            0, 0, 0,
        );

        let (ms_dblclick_w, ms_dblclick_step) = make_stepper(inp.double_click_time, 150, 1200, 25, "ms");
        gtk_box_pack_start(
            grp_ms_btn,
            make_row("Double-click interval", "", ms_dblclick_w),
            0, 0, 0,
        );
        gtk_box_pack_start(ms_body, grp_ms_btn, 0, 0, 0);

        let grp_ms_dev = make_group("Detected Input Devices");
        let ms_devices_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        let devs = input::list_input_devices();
        if devs.is_empty() {
            gtk_box_pack_start(
                ms_devices_box,
                make_label("No readable /dev/input/event* devices (requires input group)", "sh-row-subtitle"),
                0, 0, 4,
            );
        } else {
            for (node, name, kind) in devs {
                let drow = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                add_class(drow, "sh-device-row");
                let icon_name = if kind.contains("Keyboard") {
                    "ferrite-keyboard-symbolic"
                } else {
                    "ferrite-mouse-symbolic"
                };
                let ico = make_icon(icon_name, 14);
                add_class(ico, "sh-nav-icon");
                let nm = make_label(&name, "sh-row-title");
                let meta = make_label(&format!("{kind} · {node}"), "sh-value-muted");
                gtk_box_pack_start(drow, ico, 0, 0, 0);
                gtk_box_pack_start(drow, nm, 1, 1, 0);
                gtk_box_pack_end(drow, meta, 0, 0, 0);
                gtk_box_pack_start(ms_devices_box, drow, 0, 0, 0);
            }
        }
        gtk_box_pack_start(grp_ms_dev, ms_devices_box, 0, 0, 0);
        gtk_box_pack_start(ms_body, grp_ms_dev, 0, 0, 0);

        let p_ms = cstr("mouse");
        gtk_stack_add_named(stack, wrap_scroll(ms_body), p_ms.as_ptr());

        // ================= PAGE 5: SHORTCUTS =================
        let sc_body = make_page_box();
        let add_sc_group = |title: &str, items: &[(&str, &str)]| {
            let g = make_group(title);
            for &(action, keys) in items {
                let kcap = make_label(keys, "sh-shortcut-key");
                gtk_box_pack_start(g, make_row(action, "", kcap), 0, 0, 0);
            }
            gtk_box_pack_start(sc_body, g, 0, 0, 0);
        };
        add_sc_group(
            "Applications",
            &[
                ("App launcher", "Super + Space  /  Super + D"),
                ("Terminal", "Super + Enter"),
                ("Files", "Super + E"),
                ("Settings", "Super + ,"),
                ("Browser (Helium)", "Super + B"),
                ("Antigravity CLI", "Super + A"),
                ("Screenshot", "Super + Shift + S"),
            ],
        );
        add_sc_group(
            "Windows",
            &[
                ("Switch windows", "Alt + Tab"),
                ("Snap left / right", "Super + ← / →"),
                ("Maximize / restore", "Super + ↑ / ↓"),
                ("Fullscreen", "Super + F"),
                ("Close tab / window", "Super + W"),
                ("Close window", "Super + Shift + W"),
                ("Quit application", "Super + Q"),
                ("Drag borderless window", "Alt + Left Drag"),
            ],
        );
        add_sc_group(
            "Desktop",
            &[
                ("Toggle taskbar", "Super + /"),
                ("Reload compositor config", "Super + Shift + C"),
                ("Exit to shell", "Super + Shift + E"),
            ],
        );
        let p_sc = cstr("shortcuts");
        gtk_stack_add_named(stack, wrap_scroll(sc_body), p_sc.as_ptr());

        // ================= PAGE 6: DISPLAY =================
        let disp = system::query_display();
        let disp_body = make_page_box();

        let grp_disp = make_group("Primary Monitor");
        let out_summary = if disp.model.is_empty() {
            disp.output_name.clone()
        } else {
            format!("{} ({})", disp.output_name, disp.model)
        };
        let disp_out_lbl = make_label(&out_summary, "sh-value-mono");
        gtk_box_pack_start(
            grp_disp,
            make_row("Active output", "", disp_out_lbl),
            0, 0, 0,
        );

        let disp_mode_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(disp_mode_combo, 220, -1);
        if disp.modes.is_empty() {
            combo_append(disp_mode_combo, "Auto", "Auto");
            set_combo_id(disp_mode_combo, "Auto");
        } else {
            for (exact_id, label) in &disp.modes {
                combo_append(disp_mode_combo, exact_id, label);
            }
            if !disp.current_mode.is_empty() {
                set_combo_id(disp_mode_combo, &disp.current_mode);
            } else {
                gtk_combo_box_set_active(disp_mode_combo, 0);
            }
        }
        gtk_box_pack_start(
            grp_disp,
            make_row("Resolution & refresh", "", disp_mode_combo),
            0, 0, 0,
        );

        let disp_scale_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(disp_scale_combo, 220, -1);
        for &(val, lbl) in &[
            ("1", "1.00× (Native 1:1)"),
            ("1.25", "1.25×"),
            ("1.3333334", "1.333× (Exact 4/3 HiDPI)"),
            ("1.5", "1.50×"),
            ("2", "2.00× (Retina)"),
        ] {
            combo_append(disp_scale_combo, val, lbl);
        }
        let scale_match = if disp.current_scale.starts_with("1.33") {
            "1.3333334"
        } else if disp.current_scale.starts_with("1.25") {
            "1.25"
        } else if disp.current_scale.starts_with("1.5") {
            "1.5"
        } else if disp.current_scale.starts_with("2") {
            "2"
        } else {
            "1"
        };
        set_combo_id(disp_scale_combo, scale_match);
        gtk_box_pack_start(
            grp_disp,
            make_row("Display scale", "", disp_scale_combo),
            0, 0, 0,
        );
        gtk_box_pack_start(disp_body, grp_disp, 0, 0, 0);

        // ---- DDC/CI Hardware Monitor Controls ----
        let grp_ddc = make_group("Monitor Hardware Controls (DDC/CI)");
        let ddc_hdr_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let ddc_status_lbl = make_label("Scanning DDC/CI buses...", "sh-text-muted-sm");
        let ddc_rescan_btn = make_icon_button("ferrite-display-symbolic", "Rescan", None);
        attach_squircle(ddc_rescan_btn, SquircleKind::Button);
        gtk_box_pack_start(ddc_hdr_box, ddc_status_lbl, 1, 1, 0);
        gtk_box_pack_end(ddc_hdr_box, ddc_rescan_btn, 0, 0, 0);
        gtk_box_pack_start(grp_ddc, make_row("DDC/CI Bus", "", ddc_hdr_box), 0, 0, 0);

        let ddc_bright_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let ddc_bright_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
        gtk_scale_set_draw_value(ddc_bright_scale, 0);
        gtk_widget_set_size_request(ddc_bright_scale, 220, -1);
        let ddc_bright_lbl = make_label("—", "sh-value-mono");
        gtk_widget_set_size_request(ddc_bright_lbl, 44, -1);
        gtk_label_set_xalign(ddc_bright_lbl, 1.0);
        gtk_box_pack_start(ddc_bright_box, ddc_bright_scale, 1, 1, 0);
        gtk_box_pack_start(ddc_bright_box, ddc_bright_lbl, 0, 0, 0);
        let ddc_bright_row = make_row("Brightness", "Hardware backlight luminance (VCP 0x10)", ddc_bright_box);
        gtk_widget_show_all(ddc_bright_row);
        gtk_widget_set_no_show_all(ddc_bright_row, 1);
        gtk_widget_set_visible(ddc_bright_row, 0);
        gtk_box_pack_start(grp_ddc, ddc_bright_row, 0, 0, 0);

        let ddc_contrast_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let ddc_contrast_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
        gtk_scale_set_draw_value(ddc_contrast_scale, 0);
        gtk_widget_set_size_request(ddc_contrast_scale, 220, -1);
        let ddc_contrast_lbl = make_label("—", "sh-value-mono");
        gtk_widget_set_size_request(ddc_contrast_lbl, 44, -1);
        gtk_label_set_xalign(ddc_contrast_lbl, 1.0);
        gtk_box_pack_start(ddc_contrast_box, ddc_contrast_scale, 1, 1, 0);
        gtk_box_pack_start(ddc_contrast_box, ddc_contrast_lbl, 0, 0, 0);
        let ddc_contrast_row = make_row("Contrast", "Panel contrast ratio (VCP 0x12)", ddc_contrast_box);
        gtk_widget_show_all(ddc_contrast_row);
        gtk_widget_set_no_show_all(ddc_contrast_row, 1);
        gtk_widget_set_visible(ddc_contrast_row, 0);
        gtk_box_pack_start(grp_ddc, ddc_contrast_row, 0, 0, 0);

        let ddc_sharp_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let ddc_sharp_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
        gtk_scale_set_draw_value(ddc_sharp_scale, 0);
        gtk_widget_set_size_request(ddc_sharp_scale, 220, -1);
        let ddc_sharp_lbl = make_label("—", "sh-value-mono");
        gtk_widget_set_size_request(ddc_sharp_lbl, 44, -1);
        gtk_label_set_xalign(ddc_sharp_lbl, 1.0);
        gtk_box_pack_start(ddc_sharp_box, ddc_sharp_scale, 1, 1, 0);
        gtk_box_pack_start(ddc_sharp_box, ddc_sharp_lbl, 0, 0, 0);
        let ddc_sharp_row = make_row("Sharpness", "Monitor sharpness filter (VCP 0x87)", ddc_sharp_box);
        gtk_widget_show_all(ddc_sharp_row);
        gtk_widget_set_no_show_all(ddc_sharp_row, 1);
        gtk_widget_set_visible(ddc_sharp_row, 0);
        gtk_box_pack_start(grp_ddc, ddc_sharp_row, 0, 0, 0);

        let ddc_vol_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let ddc_vol_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
        gtk_scale_set_draw_value(ddc_vol_scale, 0);
        gtk_widget_set_size_request(ddc_vol_scale, 220, -1);
        let ddc_vol_lbl = make_label("—", "sh-value-mono");
        gtk_widget_set_size_request(ddc_vol_lbl, 44, -1);
        gtk_label_set_xalign(ddc_vol_lbl, 1.0);
        gtk_box_pack_start(ddc_vol_box, ddc_vol_scale, 1, 1, 0);
        gtk_box_pack_start(ddc_vol_box, ddc_vol_lbl, 0, 0, 0);
        let ddc_vol_row = make_row("Monitor speaker volume", "Built-in display audio (VCP 0x62)", ddc_vol_box);
        gtk_widget_show_all(ddc_vol_row);
        gtk_widget_set_no_show_all(ddc_vol_row, 1);
        gtk_widget_set_visible(ddc_vol_row, 0);
        gtk_box_pack_start(grp_ddc, ddc_vol_row, 0, 0, 0);

        let ddc_color_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(ddc_color_combo, 220, -1);
        for &(val, lbl) in ddc::color_preset_choices() {
            combo_append(ddc_color_combo, &format!("{val}"), lbl);
        }
        let ddc_color_row = make_row("Color preset", "Monitor white-point profile (VCP 0x14)", ddc_color_combo);
        gtk_widget_show_all(ddc_color_row);
        gtk_widget_set_no_show_all(ddc_color_row, 1);
        gtk_widget_set_visible(ddc_color_row, 0);
        gtk_box_pack_start(grp_ddc, ddc_color_row, 0, 0, 0);

        let ddc_input_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(ddc_input_combo, 220, -1);
        for &(val, lbl) in ddc::input_source_choices() {
            combo_append(ddc_input_combo, &format!("{val}"), lbl);
        }
        let ddc_input_row = make_row("Input source", "Active display port (VCP 0x60)", ddc_input_combo);
        gtk_widget_show_all(ddc_input_row);
        gtk_widget_set_no_show_all(ddc_input_row, 1);
        gtk_widget_set_visible(ddc_input_row, 0);
        gtk_box_pack_start(grp_ddc, ddc_input_row, 0, 0, 0);

        gtk_box_pack_start(disp_body, grp_ddc, 0, 0, 0);

        let p_disp = cstr("display");
        gtk_stack_add_named(stack, wrap_scroll(disp_body), p_disp.as_ptr());

        // ================= PAGE: APPEARANCE (Icons & Wallpaper) =================
        let app_icon_mono = launcher::is_mono_icon_theme();
        let appear_body = make_page_box();

        let grp_icons = make_group("Icons");
        let app_icon_seg_track = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 3);
        add_class(app_icon_seg_track, "sh-seg-track");
        attach_squircle(app_icon_seg_track, SquircleKind::Inset);
        gtk_widget_set_size_request(app_icon_seg_track, 224, 34);
        let app_icon_seg_color = make_icon_button("", "Color", Some("sh-seg-btn"));
        let app_icon_seg_mono = make_icon_button("", "Monochrome", Some("sh-seg-btn"));
        gtk_box_pack_start(app_icon_seg_track, app_icon_seg_color, 1, 1, 0);
        gtk_box_pack_start(app_icon_seg_track, app_icon_seg_mono, 1, 1, 0);
        gtk_box_pack_start(
            grp_icons,
            make_row(
                "Icon style",
                "Switch between full-color OKLCH icons and monochrome slate icons",
                app_icon_seg_track,
            ),
            0, 0, 0,
        );

        let preview_well = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 14);
        add_class(preview_well, "sh-icon-preview-well");
        attach_squircle(preview_well, SquircleKind::Inset);
        let preview_cap = make_label("Preview", "sh-icon-preview-cap");
        gtk_widget_set_valign(preview_cap, GTK_ALIGN_CENTER);
        gtk_box_pack_start(preview_well, preview_cap, 1, 1, 0);
        for icon_name in [
            "ferrite-os",
            "folder",
            "preferences-system",
            "ferrite-display",
            "ferrite-shot",
        ] {
            let img = make_icon(icon_name, 28);
            gtk_widget_set_valign(img, GTK_ALIGN_CENTER);
            gtk_box_pack_start(preview_well, img, 0, 0, 0);
        }
        gtk_box_pack_start(grp_icons, preview_well, 0, 0, 0);
        gtk_box_pack_start(appear_body, grp_icons, 0, 0, 0);

        let grp_wall = make_group("Wallpaper");
        let app_wall_btn = make_icon_button("ferrite-wallpaper-symbolic", "Choose Wallpaper…", None);
        attach_squircle(app_wall_btn, SquircleKind::Button);
        gtk_box_pack_start(
            grp_wall,
            make_row(
                "Desktop background",
                "Pick an image file to apply and persist across sessions",
                app_wall_btn,
            ),
            0, 0, 0,
        );
        gtk_box_pack_start(appear_body, grp_wall, 0, 0, 0);

        let p_appear = cstr("appearance");
        gtk_stack_add_named(stack, wrap_scroll(appear_body), p_appear.as_ptr());

        // ================= PAGE: FONTS (Font Smoothing) =================
        let font_cfg = fonts::load_config();
        let font_body = make_page_box();

        let grp_font_pre = make_group("Font Smoothing");
        let font_preset_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(font_preset_combo, 260, -1);
        for &(id, lbl) in &[
            ("crisp", "Ferrite Crisp (Grayscale + Slight)"),
            ("smooth", "Smooth (macOS-like, No Hinting)"),
            ("subpixel", "Subpixel LCD (RGB + Slight)"),
            ("sharp", "Sharp Classic (Full Hinting)"),
            ("custom", "Custom"),
        ] {
            combo_append(font_preset_combo, id, lbl);
        }
        gtk_box_pack_start(
            grp_font_pre,
            make_row("Rendering preset", "Recommended: Ferrite Crisp for HiDPI / OLED panels", font_preset_combo),
            0, 0, 0,
        );

        let font_aa_sw = gtk_switch_new();
        gtk_widget_set_valign(font_aa_sw, GTK_ALIGN_CENTER);
        gtk_box_pack_start(grp_font_pre, make_row("Anti-aliasing", "Smooth curved glyph edges", font_aa_sw), 0, 0, 0);

        let font_hint_sw = gtk_switch_new();
        gtk_widget_set_valign(font_hint_sw, GTK_ALIGN_CENTER);
        gtk_box_pack_start(grp_font_pre, make_row("Hinting", "Align glyph stems to the pixel grid", font_hint_sw), 0, 0, 0);

        let font_hintstyle_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(font_hintstyle_combo, 220, -1);
        for &(id, lbl) in &[
            ("hintnone", "None"),
            ("hintslight", "Slight (Vertical only)"),
            ("hintmedium", "Medium"),
            ("hintfull", "Full"),
        ] {
            combo_append(font_hintstyle_combo, id, lbl);
        }
        gtk_box_pack_start(grp_font_pre, make_row("Hinting strength", "", font_hintstyle_combo), 0, 0, 0);

        let font_rgba_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(font_rgba_combo, 220, -1);
        for &(id, lbl) in &[
            ("none", "Grayscale (No subpixel)"),
            ("rgb", "RGB Horizontal"),
            ("bgr", "BGR Horizontal"),
            ("vrgb", "RGB Vertical"),
            ("vbgr", "BGR Vertical"),
        ] {
            combo_append(font_rgba_combo, id, lbl);
        }
        gtk_box_pack_start(grp_font_pre, make_row("Subpixel rendering", "Use Grayscale on HiDPI / OLED to prevent color fringing", font_rgba_combo), 0, 0, 0);

        let font_lcd_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(font_lcd_combo, 220, -1);
        for &(id, lbl) in &[
            ("lcdnone", "None"),
            ("lcddefault", "Default"),
            ("lcdlight", "Light"),
            ("lcdlegacy", "Legacy"),
        ] {
            combo_append(font_lcd_combo, id, lbl);
        }
        gtk_box_pack_start(grp_font_pre, make_row("LCD filter", "", font_lcd_combo), 0, 0, 0);
        gtk_box_pack_start(font_body, grp_font_pre, 0, 0, 0);

        let grp_font_adv = make_group("FreeType Engine");
        let font_interp_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(font_interp_combo, 220, -1);
        for &(id, lbl) in &[
            ("40", "v40 Modern (Default)"),
            ("38", "v38 Infinality"),
            ("35", "v35 Classic"),
        ] {
            combo_append(font_interp_combo, id, lbl);
        }
        gtk_box_pack_start(grp_font_adv, make_row("TrueType interpreter", "", font_interp_combo), 0, 0, 0);

        let font_autohint_sw = gtk_switch_new();
        gtk_widget_set_valign(font_autohint_sw, GTK_ALIGN_CENTER);
        gtk_box_pack_start(grp_font_adv, make_row("Force auto-hinter", "Ignore embedded TrueType hinting instructions", font_autohint_sw), 0, 0, 0);

        let font_bitmap_sw = gtk_switch_new();
        gtk_widget_set_valign(font_bitmap_sw, GTK_ALIGN_CENTER);
        gtk_box_pack_start(grp_font_adv, make_row("Embedded bitmaps", "Allow legacy bitmap strikes inside vector fonts", font_bitmap_sw), 0, 0, 0);

        let font_note_lbl = make_label("The quick brown fox jumps over the lazy dog — 0123456789", "sh-text-muted-sm");
        gtk_box_pack_start(grp_font_adv, make_row("Preview", "", font_note_lbl), 0, 0, 0);
        gtk_box_pack_start(font_body, grp_font_adv, 0, 0, 0);

        let p_fonts = cstr("fonts");
        gtk_stack_add_named(stack, wrap_scroll(font_body), p_fonts.as_ptr());

        // ================= PAGE: NETWORK DRIVES & DISCOVERY =================
        let net_body = make_page_box();

        // Section 1: Mounted / Saved Shares
        let grp_net_shares = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(grp_net_shares, "sh-group");
        let net_shares_sec_hdr = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        add_class(net_shares_sec_hdr, "sh-sec-hdr");
        let net_shares_ttl = make_label("Shares", "sh-sec-title");
        gtk_widget_set_valign(net_shares_ttl, GTK_ALIGN_CENTER);
        let net_mounts_meta_lbl = make_label("", "sh-sec-meta");
        gtk_widget_set_valign(net_mounts_meta_lbl, GTK_ALIGN_CENTER);
        let net_add_btn = gtk_button_new();
        add_class(net_add_btn, "sh-icon-sq");
        gtk_button_set_image(net_add_btn, make_icon("ferrite-plus-symbolic", 14));
        let add_tip = cstr("Connect to Server");
        gtk_widget_set_tooltip_text(net_add_btn, add_tip.as_ptr());
        attach_squircle(net_add_btn, SquircleKind::Button);
        gtk_box_pack_start(net_shares_sec_hdr, net_shares_ttl, 0, 0, 0);
        gtk_box_pack_start(net_shares_sec_hdr, net_mounts_meta_lbl, 1, 1, 0);
        gtk_box_pack_end(net_shares_sec_hdr, net_add_btn, 0, 0, 0);
        gtk_box_pack_start(grp_net_shares, net_shares_sec_hdr, 0, 0, 0);

        let net_mounts_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(net_mounts_box, "sh-well");
        attach_squircle(net_mounts_box, SquircleKind::Well);
        gtk_box_pack_start(grp_net_shares, net_mounts_box, 0, 0, 0);
        gtk_box_pack_start(net_body, grp_net_shares, 0, 0, 0);

        // Section 2: Discovered LAN Servers
        let grp_net_hosts = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(grp_net_hosts, "sh-group");
        let net_hosts_sec_hdr = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        add_class(net_hosts_sec_hdr, "sh-sec-hdr");
        let net_hosts_ttl = make_label("Discovered Servers", "sh-sec-title");
        gtk_widget_set_valign(net_hosts_ttl, GTK_ALIGN_CENTER);
        let net_disc_meta_lbl = make_label("", "sh-sec-meta");
        gtk_widget_set_valign(net_disc_meta_lbl, GTK_ALIGN_CENTER);
        let net_scan_btn = make_icon_button("view-refresh-symbolic", "Rescan", None);
        add_class(net_scan_btn, "sh-compact-btn");
        attach_squircle(net_scan_btn, SquircleKind::Button);
        gtk_box_pack_start(net_hosts_sec_hdr, net_hosts_ttl, 0, 0, 0);
        gtk_box_pack_start(net_hosts_sec_hdr, net_disc_meta_lbl, 1, 1, 0);
        gtk_box_pack_end(net_hosts_sec_hdr, net_scan_btn, 0, 0, 0);
        gtk_box_pack_start(grp_net_hosts, net_hosts_sec_hdr, 0, 0, 0);

        let net_hosts_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(net_hosts_box, "sh-well");
        attach_squircle(net_hosts_box, SquircleKind::Well);
        gtk_box_pack_start(grp_net_hosts, net_hosts_box, 0, 0, 0);
        gtk_box_pack_start(net_body, grp_net_hosts, 0, 0, 0);

        let p_network = cstr("network");
        gtk_stack_add_named(stack, wrap_scroll(net_body), p_network.as_ptr());

        // ---- In-Window Modal Sheet: Connect to Server (SMB2 / SMB3) ----
        let net_modal_overlay = gtk_event_box_new();
        add_class(net_modal_overlay, "sh-modal-scrim");
        gtk_widget_add_events(net_modal_overlay, GDK_BUTTON_PRESS_MASK);

        let modal_center = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_widget_set_halign(modal_center, GTK_ALIGN_CENTER);
        gtk_widget_set_valign(modal_center, GTK_ALIGN_CENTER);
        gtk_container_add(net_modal_overlay, modal_center);

        let modal_ebox = gtk_event_box_new();
        gtk_widget_add_events(modal_ebox, GDK_BUTTON_PRESS_MASK);
        gtk_box_pack_start(modal_center, modal_ebox, 0, 0, 0);

        let modal_card = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(modal_card, "sh-modal-card");
        attach_squircle(modal_card, SquircleKind::Modal);
        gtk_widget_set_size_request(modal_card, 436, -1);
        gtk_container_add(modal_ebox, modal_card);

        // Modal Header
        let m_hdr = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        add_class(m_hdr, "sh-modal-hdr");
        let m_ttl = make_label("Connect to Server", "sh-modal-title");
        gtk_widget_set_valign(m_ttl, GTK_ALIGN_CENTER);
        let net_modal_close_btn = gtk_button_new();
        add_class(net_modal_close_btn, "sh-close-btn");
        gtk_button_set_image(net_modal_close_btn, make_icon("ferrite-close-symbolic", 14));
        gtk_box_pack_start(m_hdr, m_ttl, 1, 1, 0);
        gtk_box_pack_end(m_hdr, net_modal_close_btn, 0, 0, 0);
        gtk_box_pack_start(modal_card, m_hdr, 0, 0, 0);

        // Modal Body
        let m_body = gtk_box_new(GTK_ORIENTATION_VERTICAL, 12);
        add_class(m_body, "sh-modal-body");

        // Server field + inline Browse Shares button
        let srv_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(srv_col, make_label("Server", "sh-field-lbl"), 0, 0, 0);
        let srv_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        let net_host_entry = gtk_entry_new();
        let nh_ph = cstr("synology.local or 192.168.0.100");
        gtk_entry_set_placeholder_text(net_host_entry, nh_ph.as_ptr());
        let net_browse_btn = make_icon_button("view-refresh-symbolic", "Shares", None);
        add_class(net_browse_btn, "sh-compact-btn");
        attach_squircle(net_browse_btn, SquircleKind::Button);
        gtk_box_pack_start(srv_row, net_host_entry, 1, 1, 0);
        gtk_box_pack_end(srv_row, net_browse_btn, 0, 0, 0);
        gtk_box_pack_start(srv_col, srv_row, 0, 0, 0);
        gtk_box_pack_start(m_body, srv_col, 0, 0, 0);

        // Dynamic clickable discovered shares drawer inside modal
        let net_shares_wrap = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
        add_class(net_shares_wrap, "sh-shares-wrap");
        attach_squircle(net_shares_wrap, SquircleKind::Inset);
        let net_shares_hdr = make_label("Available shares", "sh-shares-hdr");
        let net_shares_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(net_shares_wrap, net_shares_hdr, 0, 0, 0);
        gtk_box_pack_start(net_shares_wrap, net_shares_box, 0, 0, 0);
        gtk_widget_show_all(net_shares_wrap);
        gtk_widget_set_no_show_all(net_shares_wrap, 1);
        gtk_widget_set_visible(net_shares_wrap, 0);
        gtk_box_pack_start(m_body, net_shares_wrap, 0, 0, 0);

        // Share name field
        let shr_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(shr_col, make_label("Share", "sh-field-lbl"), 0, 0, 0);
        let net_share_entry = gtk_entry_new();
        let ns_ph = cstr("Media, Documents, backups…");
        gtk_entry_set_placeholder_text(net_share_entry, ns_ph.as_ptr());
        gtk_box_pack_start(shr_col, net_share_entry, 0, 0, 0);
        gtk_box_pack_start(m_body, shr_col, 0, 0, 0);

        // Authentication segmented control
        let auth_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(auth_col, make_label("Authentication", "sh-field-lbl"), 0, 0, 0);
        let net_seg_track = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 3);
        add_class(net_seg_track, "sh-seg-track");
        attach_squircle(net_seg_track, SquircleKind::Inset);
        gtk_widget_set_size_request(net_seg_track, -1, 34);
        let net_seg_guest = make_icon_button("", "Guest", Some("sh-seg-btn"));
        let net_seg_user = make_icon_button("", "Registered User", Some("sh-seg-btn"));
        gtk_box_pack_start(net_seg_track, net_seg_guest, 1, 1, 0);
        gtk_box_pack_start(net_seg_track, net_seg_user, 1, 1, 0);
        gtk_box_pack_start(auth_col, net_seg_track, 0, 0, 0);
        gtk_box_pack_start(m_body, auth_col, 0, 0, 0);

        // Conditional credentials fields
        let net_creds_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 10);
        let u_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(u_col, make_label("Username", "sh-field-lbl"), 0, 0, 0);
        let net_user_entry = gtk_entry_new();
        let nu_ph = cstr("Username");
        gtk_entry_set_placeholder_text(net_user_entry, nu_ph.as_ptr());
        gtk_box_pack_start(u_col, net_user_entry, 0, 0, 0);
        gtk_box_pack_start(net_creds_box, u_col, 0, 0, 0);

        let p_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(p_col, make_label("Password", "sh-field-lbl"), 0, 0, 0);
        let net_pass_entry = gtk_entry_new();
        gtk_entry_set_visibility(net_pass_entry, 0);
        let np_ph = cstr("Password");
        gtk_entry_set_placeholder_text(net_pass_entry, np_ph.as_ptr());
        let neye_ic = cstr("ferrite-eye-symbolic");
        let neye_tip = cstr("Show password");
        gtk_entry_set_icon_from_icon_name(net_pass_entry, GTK_ENTRY_ICON_SECONDARY, neye_ic.as_ptr());
        gtk_entry_set_icon_activatable(net_pass_entry, GTK_ENTRY_ICON_SECONDARY, 1);
        gtk_entry_set_icon_tooltip_text(net_pass_entry, GTK_ENTRY_ICON_SECONDARY, neye_tip.as_ptr());
        gtk_box_pack_start(p_col, net_pass_entry, 0, 0, 0);
        gtk_box_pack_start(net_creds_box, p_col, 0, 0, 0);
        gtk_widget_show_all(net_creds_box);
        gtk_widget_set_no_show_all(net_creds_box, 1);
        gtk_box_pack_start(m_body, net_creds_box, 0, 0, 0);

        // Auto-mount toggle row
        let auto_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        gtk_widget_set_margin_top(auto_row, 2);
        let auto_lbl = make_label("Remember & auto-mount on login", "sh-row-subtitle");
        gtk_widget_set_valign(auto_lbl, GTK_ALIGN_CENTER);
        let net_auto_sw = gtk_switch_new();
        gtk_switch_set_active(net_auto_sw, 0);
        gtk_widget_set_valign(net_auto_sw, GTK_ALIGN_CENTER);
        gtk_box_pack_start(auto_row, auto_lbl, 1, 1, 0);
        gtk_box_pack_end(auto_row, net_auto_sw, 0, 0, 0);
        gtk_box_pack_start(m_body, auto_row, 0, 0, 0);

        // Fixed-height inline status label (zero reflow)
        let net_status_lbl = make_label(" ", "sh-text-muted-sm");
        gtk_label_set_xalign(net_status_lbl, 0.0);
        gtk_box_pack_start(m_body, net_status_lbl, 0, 0, 0);
        gtk_box_pack_start(modal_card, m_body, 0, 0, 0);

        // Modal Footer
        let m_foot = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        add_class(m_foot, "sh-modal-foot");
        let m_spacer = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        let net_modal_cancel_btn = make_icon_button("", "Cancel", None);
        attach_squircle(net_modal_cancel_btn, SquircleKind::Button);
        let net_mount_btn = make_icon_button("ferrite-check-symbolic", "Connect", Some("suggested-action"));
        attach_squircle(net_mount_btn, SquircleKind::Cta);
        gtk_box_pack_start(m_foot, m_spacer, 1, 1, 0);
        gtk_box_pack_end(m_foot, net_mount_btn, 0, 0, 0);
        gtk_box_pack_end(m_foot, net_modal_cancel_btn, 0, 0, 0);
        gtk_box_pack_start(modal_card, m_foot, 0, 0, 0);

        gtk_widget_show_all(net_modal_overlay);
        gtk_widget_set_no_show_all(net_modal_overlay, 1);
        gtk_widget_set_visible(net_modal_overlay, 0);
        gtk_overlay_add_overlay(root_overlay, net_modal_overlay);

        // ================= PAGE: TIME & DATE + LOCATION + NTP =================
        let time_cfg = time_ntp::load_config();
        let time_body = make_page_box();

        let time_hero = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 16);
        add_class(time_hero, "sh-about-hero");
        gtk_widget_set_margin_bottom(time_hero, 18);
        attach_squircle(time_hero, SquircleKind::Card);
        let time_ico = make_icon("ferrite-clock-symbolic", 36);
        let time_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 3);
        gtk_widget_set_valign(time_col, GTK_ALIGN_CENTER);
        let time_clock_lbl = make_label("--:--:--", "sh-about-name");
        let time_meta_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
        let time_date_lbl = make_label("---- -- --", "sh-about-sub");
        let time_tz_sub_lbl = make_label("UTC", "sh-text-muted-sm");
        gtk_box_pack_start(time_meta_row, time_date_lbl, 0, 0, 0);
        gtk_box_pack_start(time_meta_row, time_tz_sub_lbl, 0, 0, 0);
        gtk_box_pack_start(time_col, time_clock_lbl, 0, 0, 0);
        gtk_box_pack_start(time_col, time_meta_row, 0, 0, 0);
        gtk_box_pack_start(time_hero, time_ico, 0, 0, 0);
        gtk_box_pack_start(time_hero, time_col, 1, 1, 0);
        gtk_box_pack_start(time_body, time_hero, 0, 0, 0);

        let grp_loc = make_group("Location & Timezone");
        let time_auto_tz_sw = gtk_switch_new();
        gtk_widget_set_valign(time_auto_tz_sw, GTK_ALIGN_CENTER);
        gtk_switch_set_active(time_auto_tz_sw, if time_cfg.auto_tz { 1 } else { 0 });
        gtk_box_pack_start(
            grp_loc,
            make_row("Automatic timezone", "Detect region & timezone from network location", time_auto_tz_sw),
            0, 0, 0,
        );

        let loc_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let init_loc = if time_cfg.location_label.is_empty() {
            "Not detected yet".to_string()
        } else {
            time_cfg.location_label.clone()
        };
        let time_loc_lbl = make_label(&init_loc, "sh-text-muted-sm");
        let time_detect_btn = make_icon_button("ferrite-network-symbolic", "Detect", None);
        attach_squircle(time_detect_btn, SquircleKind::Button);
        gtk_box_pack_start(loc_box, time_loc_lbl, 1, 1, 0);
        gtk_box_pack_end(loc_box, time_detect_btn, 0, 0, 0);
        gtk_box_pack_start(grp_loc, make_row("Location", "", loc_box), 0, 0, 0);

        let time_tz_combo = gtk_combo_box_text_new();
        gtk_widget_set_size_request(time_tz_combo, 260, -1);
        let cur_tz = time_ntp::current_timezone();
        combo_append(time_tz_combo, &cur_tz, &cur_tz);
        set_combo_id(time_tz_combo, &cur_tz);
        gtk_box_pack_start(grp_loc, make_row("Timezone", "", time_tz_combo), 0, 0, 0);

        let time_24h_sw = gtk_switch_new();
        gtk_widget_set_valign(time_24h_sw, GTK_ALIGN_CENTER);
        gtk_switch_set_active(time_24h_sw, if time_cfg.use_24h { 1 } else { 0 });
        gtk_box_pack_start(grp_loc, make_row("24-hour clock", "Applies to Settings and taskbar clock", time_24h_sw), 0, 0, 0);
        gtk_box_pack_start(time_body, grp_loc, 0, 0, 0);

        let grp_ntp = make_group("Network Time (NTP)");
        let time_ntp_sw = gtk_switch_new();
        gtk_widget_set_valign(time_ntp_sw, GTK_ALIGN_CENTER);
        gtk_switch_set_active(time_ntp_sw, if time_cfg.ntp_enabled { 1 } else { 0 });
        gtk_box_pack_start(grp_ntp, make_row("Automatic date & time", "Synchronize system & hardware RTC via SNTP", time_ntp_sw), 0, 0, 0);

        let time_ntp_entry = gtk_entry_new();
        gtk_widget_set_size_request(time_ntp_entry, 240, -1);
        set_entry_text(time_ntp_entry, &time_cfg.ntp_server);
        gtk_box_pack_start(grp_ntp, make_row("NTP server", "", time_ntp_entry), 0, 0, 0);

        let ntp_act_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
        let time_sync_lbl = make_label("Ready", "sh-text-muted-sm");
        let time_sync_btn = make_icon_button("ferrite-clock-symbolic", "Sync Now", None);
        attach_squircle(time_sync_btn, SquircleKind::Button);
        gtk_box_pack_start(ntp_act_box, time_sync_lbl, 1, 1, 0);
        gtk_box_pack_end(ntp_act_box, time_sync_btn, 0, 0, 0);
        gtk_box_pack_start(grp_ntp, make_row("Clock sync", "", ntp_act_box), 0, 0, 0);

        let (init_date, init_time, _) = time_ntp::format_local_now(true);
        let manual_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        let time_manual_date_entry = gtk_entry_new();
        gtk_entry_set_width_chars(time_manual_date_entry, 11);
        set_entry_text(time_manual_date_entry, &init_date);
        let time_manual_time_entry = gtk_entry_new();
        gtk_entry_set_width_chars(time_manual_time_entry, 9);
        set_entry_text(time_manual_time_entry, &init_time);
        let time_manual_btn = make_icon_button("ferrite-check-symbolic", "Set", None);
        attach_squircle(time_manual_btn, SquircleKind::Button);
        gtk_box_pack_start(manual_box, time_manual_date_entry, 0, 0, 0);
        gtk_box_pack_start(manual_box, time_manual_time_entry, 0, 0, 0);
        gtk_box_pack_start(manual_box, time_manual_btn, 0, 0, 0);
        gtk_box_pack_start(grp_ntp, make_row("Manual date & time", "Available when Automatic date & time is off", manual_box), 0, 0, 0);
        gtk_box_pack_start(time_body, grp_ntp, 0, 0, 0);

        let p_time = cstr("time");
        gtk_stack_add_named(stack, wrap_scroll(time_body), p_time.as_ptr());

        // ================= PAGE 7: SENSORS =================
        let sens_body = make_page_box();

        let grp_sens = make_group("Hardware Telemetry");
        let bento = gtk_grid_new();
        gtk_grid_set_row_spacing(bento, 12);
        gtk_grid_set_column_spacing(bento, 12);
        gtk_grid_set_column_homogeneous(bento, 1);

        let (c_temp, bento_temp_val, bento_temp_sub, bento_temp_bar) =
            make_bento_card("ferrite-thermometer-symbolic", "CPU Thermal");
        let (c_pwr, bento_pwr_val, bento_pwr_sub, bento_pwr_bar) =
            make_bento_card("ferrite-zap-symbolic", "Power & Clock");
        let (c_mem, bento_mem_val, bento_mem_sub, bento_mem_bar) =
            make_bento_card("ferrite-memory-symbolic", "Memory");
        let (c_nvme, bento_nvme_val, bento_nvme_sub, bento_nvme_bar) =
            make_bento_card("ferrite-nvme-symbolic", "NVMe Storage");

        gtk_grid_attach(bento, c_temp, 0, 0, 1, 1);
        gtk_grid_attach(bento, c_pwr, 1, 0, 1, 1);
        gtk_grid_attach(bento, c_mem, 0, 1, 1, 1);
        gtk_grid_attach(bento, c_nvme, 1, 1, 1, 1);

        let bento_board_card = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
        add_class(bento_board_card, "sh-bento-card");
        attach_squircle(bento_board_card, SquircleKind::Card);
        gtk_widget_set_no_show_all(bento_board_card, 1);
        let b_hdr = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
        let b_ico = make_icon("ferrite-fan-symbolic", 15);
        add_class(b_ico, "sh-nav-icon");
        gtk_box_pack_start(b_hdr, b_ico, 0, 0, 0);
        gtk_box_pack_start(b_hdr, make_label("Fans, Board & Voltages", "sh-bento-label"), 1, 1, 0);
        gtk_box_pack_start(bento_board_card, b_hdr, 0, 0, 0);
        let bento_board_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(bento_board_card, bento_board_box, 0, 0, 0);
        gtk_widget_show_all(b_hdr);
        gtk_grid_attach(bento, bento_board_card, 0, 2, 2, 1);

        gtk_box_pack_start(grp_sens, bento, 0, 0, 0);
        gtk_box_pack_start(sens_body, grp_sens, 0, 0, 0);

        let p_sens = cstr("sensors");
        gtk_stack_add_named(stack, wrap_scroll(sens_body), p_sens.as_ptr());

        // ================= PAGE 8: ABOUT =================
        let about_body = make_page_box();

        let about_hero = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 16);
        add_class(about_hero, "sh-about-hero");
        gtk_widget_set_margin_bottom(about_hero, 18);
        attach_squircle(about_hero, SquircleKind::Card);
        let hero_ico = make_icon("ferrite-os", 48);
        let hero_col = gtk_box_new(GTK_ORIENTATION_VERTICAL, 3);
        gtk_widget_set_valign(hero_col, GTK_ALIGN_CENTER);
        gtk_box_pack_start(hero_col, make_label("Ferrite OS", "sh-about-name"), 0, 0, 0);
        gtk_box_pack_start(hero_col, make_label("Standalone x86_64 Rust kernel & Wayland desktop", "sh-about-sub"), 0, 0, 0);
        gtk_box_pack_start(about_hero, hero_ico, 0, 0, 0);
        gtk_box_pack_start(about_hero, hero_col, 1, 1, 0);
        gtk_box_pack_start(about_body, about_hero, 0, 0, 0);

        let grp_about = make_group("System");
        let sys_os_lbl = make_label("Ferrite OS", "sh-value-mono");
        let sys_kernel_lbl = make_label("—", "sh-value-mono");
        let sys_cpu_lbl = make_label("—", "sh-value-mono");
        let sys_uptime_lbl = make_label("—", "sh-value-mono");
        gtk_box_pack_start(grp_about, make_row("Operating system", "", sys_os_lbl), 0, 0, 0);
        gtk_box_pack_start(grp_about, make_row("Kernel", "", sys_kernel_lbl), 0, 0, 0);
        gtk_box_pack_start(grp_about, make_row("Processor", "", sys_cpu_lbl), 0, 0, 0);
        gtk_box_pack_start(grp_about, make_row("Uptime", "", sys_uptime_lbl), 0, 0, 0);
        gtk_box_pack_start(about_body, grp_about, 0, 0, 0);

        let p_about = cstr("about");
        gtk_stack_add_named(stack, wrap_scroll(about_body), p_about.as_ptr());

        // Docked full-bleed footer bar: exact 56px height matching sidebar footer, only shown on editable pages
        let footer_bar = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
        add_class(footer_bar, "sh-status-bar");
        gtk_widget_set_size_request(footer_bar, -1, 56);
        let footer_spacer = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        let save_btn = make_icon_button("ferrite-save-symbolic", "Save & Apply", Some("suggested-action"));
        attach_squircle(save_btn, SquircleKind::Cta);
        gtk_widget_set_valign(save_btn, GTK_ALIGN_CENTER);
        gtk_box_pack_start(footer_bar, footer_spacer, 1, 1, 0);
        gtk_box_pack_end(footer_bar, save_btn, 0, 0, 0);
        gtk_widget_show_all(footer_bar);
        gtk_widget_set_no_show_all(footer_bar, 1);
        gtk_widget_set_visible(footer_bar, 0);
        gtk_box_pack_end(right_v, footer_bar, 0, 0, 0);
        attach_window_squircle(window, root_overlay, rail, footer_bar);

        // Allocate state
        let app_ptr = Box::into_raw(Box::new(App {
            window,
            hover_resize_edge: None,
            search_entry,
            search_keycap,
            search_clear_btn,
            nav_list,
            nav_entries,
            nav_sections,
            stack,
            pane_title,
            footer_bar,
            active_page: PAGES[0].id,
            ipc_listener,
            ipc_sock_path,
            updating_ui: false,

            vol_scale,
            vol_val_lbl,
            mute_btn,
            mic_vol_scale,
            mic_vol_val_lbl,
            mic_mute_btn,
            out_combo,
            in_combo,
            chime_btn,
            mic_test_btn,
            mic_bar,
            mic_pct_lbl,
            mic_err_lbl,
            cards: Vec::new(),
            outputs: Vec::new(),
            inputs: Vec::new(),
            mix_card: None,
            vol: VolumeState { available: false, via_proc: false, pct: 100, muted: false },
            mic_vol: VolumeState { available: false, via_proc: false, pct: 100, muted: false },
            mic_gain_packed: Arc::new(AtomicU32::new(audio::pack_mic_gain(100, false, false))),
            target_is_auto: true,
            target: None,
            capture_target: None,
            last_out_sig: String::new(),
            last_in_sig: String::new(),
            playing_chime: Arc::new(AtomicBool::new(false)),
            mic_stop: None,
            mic_hear: Arc::new(AtomicBool::new(false)),
            mic_level_milli: Arc::new(AtomicU32::new(0)),
            mic_status: Arc::new(Mutex::new(String::new())),

            yy_cfg,
            yy_state_pill,
            yy_daemon_sw,
            yy_autostart_sw,
            yy_url_entry,
            yy_token_entry,
            yy_test_btn,
            yy_test_lbl,
            yy_seg_remote,
            yy_seg_local,
            yy_remote_box,
            yy_local_box,
            yy_local_model_combo,
            yy_local_status_lbl,
            yy_local_dl_btn,
            yy_local_dl_bar,
            yy_dl_prog: Arc::new(Mutex::new(DownloadProgress::default())),
            yy_chord_btn,
            yy_chord_recording: false,
            yy_chord_held: Vec::new(),
            yy_chord_captured: Vec::new(),
            yy_mic_combo,
            yy_mode_combo,
            yy_duck_sw,
            yy_duck_scale,
            yy_duck_val_lbl,
            yy_last_lbl,
            yy_testing: Arc::new(AtomicBool::new(false)),
            yy_test_result: Arc::new(Mutex::new(None)),

            inp,
            kb_layout_combo,
            kb_variant_combo,
            kb_caps_combo,
            kb_swap_win_sw,
            kb_swap_ctl_sw,
            kb_rate_step,
            kb_delay_step,
            kb_numlock_sw,

            ms_accel_combo,
            ms_speed_scale,
            ms_speed_lbl,
            ms_scroll_scale,
            ms_scroll_lbl,
            ms_natural_sw,
            ms_left_sw,
            ms_middle_sw,
            ms_dblclick_step,

            disp,
            disp_mode_combo,
            disp_scale_combo,
            ddc_mon: None,
            ddc_status_lbl,
            ddc_rescan_btn,
            ddc_bright_row,
            ddc_bright_scale,
            ddc_bright_lbl,
            ddc_contrast_row,
            ddc_contrast_scale,
            ddc_contrast_lbl,
            ddc_sharp_row,
            ddc_sharp_scale,
            ddc_sharp_lbl,
            ddc_vol_row,
            ddc_vol_scale,
            ddc_vol_lbl,
            ddc_color_row,
            ddc_color_combo,
            ddc_input_row,
            ddc_input_combo,
            ddc_probing: Arc::new(AtomicBool::new(false)),
            ddc_probe_result: Arc::new(Mutex::new(None)),
            ddc_pending_writes: HashMap::new(),

            app_icon_seg_color,
            app_icon_seg_mono,
            app_icon_mono,

            font_cfg,
            font_preset_combo,
            font_aa_sw,
            font_hint_sw,
            font_hintstyle_combo,
            font_rgba_combo,
            font_lcd_combo,
            font_interp_combo,
            font_autohint_sw,
            font_bitmap_sw,
            font_note_lbl,

            time_cfg,
            time_clock_lbl,
            time_date_lbl,
            time_tz_sub_lbl,
            time_auto_tz_sw,
            time_loc_lbl,
            time_detect_btn,
            time_tz_combo,
            time_tz_loaded: false,
            time_24h_sw,
            time_ntp_sw,
            time_ntp_entry,
            time_sync_btn,
            time_sync_lbl,
            time_manual_date_entry,
            time_manual_time_entry,
            time_manual_btn,
            time_ntp_busy: Arc::new(AtomicBool::new(false)),
            time_ntp_result: Arc::new(Mutex::new(None)),
            time_geo_busy: Arc::new(AtomicBool::new(false)),
            time_geo_result: Arc::new(Mutex::new(None)),

            net_mounts_box,
            net_mounts_meta_lbl,
            net_hosts_box,
            net_disc_meta_lbl,
            net_scan_btn,
            net_modal_overlay,
            net_shares_wrap,
            net_shares_hdr,
            net_shares_box,
            net_host_entry,
            net_share_entry,
            net_seg_guest,
            net_seg_user,
            net_creds_box,
            net_user_entry,
            net_pass_entry,
            net_pass_visible: false,
            net_guest_mode: true,
            net_auto_sw,
            net_browse_btn,
            net_mount_btn,
            net_status_lbl,
            net_busy: Arc::new(AtomicBool::new(false)),
            net_mounts_cache: Vec::new(),
            net_hosts_cache: Vec::new(),
            net_mounts_result: Arc::new(Mutex::new(None)),
            net_hosts_result: Arc::new(Mutex::new(None)),
            net_shares_result: Arc::new(Mutex::new(None)),
            net_action_result: Arc::new(Mutex::new(None)),
            net_loaded_once: false,
            net_modal_open: false,

            rapl: RaplTracker::new(),
            sys_os_lbl,
            sys_kernel_lbl,
            sys_cpu_lbl,
            sys_uptime_lbl,
            bento_temp_val,
            bento_temp_sub,
            bento_temp_bar,
            bento_pwr_val,
            bento_pwr_sub,
            bento_pwr_bar,
            bento_mem_val,
            bento_mem_sub,
            bento_mem_bar,
            bento_nvme_val,
            bento_nvme_sub,
            bento_nvme_bar,
            bento_board_card,
            bento_board_box,
        }));
        let app_void = app_ptr as *mut c_void;

        // Wire signals
        connect(window, "destroy", on_destroy as *const c_void, app_void);
        connect(window, "button-press-event", on_window_edge_press as *const c_void, app_void);
        connect(window, "motion-notify-event", on_window_edge_motion as *const c_void, app_void);
        connect(window, "enter-notify-event", on_window_edge_enter as *const c_void, app_void);
        connect(window, "leave-notify-event", on_window_edge_leave as *const c_void, app_void);
        connect(hdr_ebox, "button-press-event", on_window_drag_press as *const c_void, app_void);
        connect(rail_foot_ebox, "button-press-event", on_window_drag_press as *const c_void, app_void);
        connect(window, "key-press-event", on_key_press as *const c_void, app_void);
        connect(window, "key-release-event", on_key_release as *const c_void, app_void);
        connect(close_btn, "clicked", on_close_clicked as *const c_void, app_void);
        connect(nav_list, "row-selected", on_nav_selected as *const c_void, app_void);
        connect(search_entry, "changed", on_search_changed as *const c_void, app_void);
        connect(search_clear_btn, "clicked", on_search_clear_clicked as *const c_void, app_void);

        connect(vol_scale, "value-changed", on_vol_changed as *const c_void, app_void);
        connect(mute_btn, "clicked", on_mute_clicked as *const c_void, app_void);
        connect(mic_vol_scale, "value-changed", on_mic_vol_changed as *const c_void, app_void);
        connect(mic_mute_btn, "clicked", on_mic_mute_clicked as *const c_void, app_void);
        connect(out_combo, "changed", on_output_changed as *const c_void, app_void);
        connect(in_combo, "changed", on_input_changed as *const c_void, app_void);
        connect(chime_btn, "clicked", on_chime_clicked as *const c_void, app_void);
        connect(mic_test_btn, "clicked", on_mic_test_clicked as *const c_void, app_void);
        connect(mic_hear_switch, "notify::active", on_mic_hear_toggled as *const c_void, app_void);

        connect(yy_chord_btn, "clicked", on_yy_chord_clicked as *const c_void, app_void);
        connect(yy_duck_scale, "value-changed", on_yy_duck_changed as *const c_void, app_void);
        connect(yy_token_entry, "icon-press", on_yy_token_icon_press as *const c_void, app_void);
        connect(yy_test_btn, "clicked", on_yy_test_clicked as *const c_void, app_void);
        connect(yy_seg_remote, "clicked", on_yy_mode_remote_clicked as *const c_void, app_void);
        connect(yy_seg_local, "clicked", on_yy_mode_local_clicked as *const c_void, app_void);
        connect(yy_local_model_combo, "changed", on_yy_local_model_changed as *const c_void, app_void);
        connect(yy_local_dl_btn, "clicked", on_yy_local_download_clicked as *const c_void, app_void);
        connect(yy_daemon_sw, "notify::active", on_yy_daemon_toggled as *const c_void, app_void);

        connect(ms_speed_scale, "value-changed", on_ms_speed_changed as *const c_void, app_void);
        connect(ms_scroll_scale, "value-changed", on_ms_scroll_changed as *const c_void, app_void);
        connect(ddc_rescan_btn, "clicked", on_ddc_rescan_clicked as *const c_void, app_void);
        connect(ddc_bright_scale, "value-changed", on_ddc_bright_changed as *const c_void, app_void);
        connect(ddc_contrast_scale, "value-changed", on_ddc_contrast_changed as *const c_void, app_void);
        connect(ddc_sharp_scale, "value-changed", on_ddc_sharp_changed as *const c_void, app_void);
        connect(ddc_vol_scale, "value-changed", on_ddc_vol_changed as *const c_void, app_void);
        connect(ddc_color_combo, "changed", on_ddc_color_changed as *const c_void, app_void);
        connect(ddc_input_combo, "changed", on_ddc_input_changed as *const c_void, app_void);

        connect(app_icon_seg_color, "clicked", on_app_icon_color_clicked as *const c_void, app_void);
        connect(app_icon_seg_mono, "clicked", on_app_icon_mono_clicked as *const c_void, app_void);
        connect(app_wall_btn, "clicked", on_app_wallpaper_clicked as *const c_void, app_void);

        connect(font_preset_combo, "changed", on_font_preset_changed as *const c_void, app_void);

        connect(time_auto_tz_sw, "notify::active", on_time_auto_tz_toggled as *const c_void, app_void);
        connect(time_detect_btn, "clicked", on_time_detect_clicked as *const c_void, app_void);
        connect(time_tz_combo, "changed", on_time_tz_changed as *const c_void, app_void);
        connect(time_24h_sw, "notify::active", on_time_24h_toggled as *const c_void, app_void);
        connect(time_ntp_sw, "notify::active", on_time_ntp_toggled as *const c_void, app_void);
        connect(time_sync_btn, "clicked", on_time_sync_clicked as *const c_void, app_void);
        connect(time_manual_btn, "clicked", on_time_manual_apply_clicked as *const c_void, app_void);

        connect(net_add_btn, "clicked", on_net_open_modal_clicked as *const c_void, app_void);
        connect(net_scan_btn, "clicked", on_net_scan_clicked as *const c_void, app_void);
        connect(net_modal_close_btn, "clicked", on_net_close_modal_clicked as *const c_void, app_void);
        connect(net_modal_cancel_btn, "clicked", on_net_close_modal_clicked as *const c_void, app_void);
        connect(net_modal_overlay, "button-press-event", on_net_scrim_press as *const c_void, app_void);
        connect(modal_ebox, "button-press-event", on_net_modal_card_press as *const c_void, app_void);
        connect(net_seg_guest, "clicked", on_net_guest_clicked as *const c_void, app_void);
        connect(net_seg_user, "clicked", on_net_user_clicked as *const c_void, app_void);
        connect(net_pass_entry, "icon-press", on_net_pass_eye_press as *const c_void, app_void);
        connect(net_browse_btn, "clicked", on_net_browse_clicked as *const c_void, app_void);
        connect(net_mount_btn, "clicked", on_net_mount_clicked as *const c_void, app_void);

        connect(save_btn, "clicked", on_footer_save_clicked as *const c_void, app_void);

        let app_ref = &mut *app_ptr;
        rebuild_local_model_combo(app_ref);
        refresh_local_whisper_ui(app_ref);
        sync_appearance_icon_mode(app_ref);
        sync_font_widgets(app_ref);
        sync_net_auth_mode(app_ref);
        update_manual_time_sensitivity(app_ref);

        g_timeout_add(1000, on_slow_poll, app_void);
        g_timeout_add(60, on_mic_meter_tick, app_void);

        gtk_widget_show_all(window);
        select_page(app_ref, &initial_page);
        gtk_main();

        drop(Box::from_raw(app_ptr));
    }
}
