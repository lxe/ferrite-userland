//! Sleek, native Ferrite-Dark layer-shell quick-control popovers for `ferrite-bar`.
//!
//! Invoked via `ferrite-settings --popover <sound|brightness|network|dictation> [--anchor-right <px>]`.
//! Anchored bottom-right directly above `ferrite-bar` via `gtk-layer-shell`, rendered with the
//! exact same OKLCH hue-268 Obsidian palette, Cairo quartic squircle chrome, soft drop shadow,
//! and `Ferrite-Icons` symbolic SVGs as `ferrite-settings`.

use crate::audio::{self, CardInfo, PcmDevice, VolumeState};
use crate::ddc::{self, DdcMonitor};
use crate::gtk::*;
use crate::network::{self, NetworkInfo};
use crate::yapyap;
use std::env;
use std::ffi::{c_char, c_int, c_void};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const THEME_CSS: &str = include_str!("../../../theme/gtk-3.0/gtk.css");

const POPOVER_CSS: &str = r#"
window.ferrite-popover,
window.ferrite-popover.background {
  background-color: transparent;
  background-image: none;
}

.fp-card {
  padding: 16px 18px 14px 18px;
  background-color: transparent;
}

.fp-header {
  padding-bottom: 12px;
  border-bottom: 1px solid rgba(255, 255, 255, 0.065);
}

.fp-title {
  color: #eef0f5;
  font-size: 14px;
  font-weight: 600;
}

.fp-link-btn {
  padding: 4px 8px;
  min-height: 24px;
  border-radius: 6px;
  border: none;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #8e929c;
  font-size: 12px;
  font-weight: 500;
}

.fp-link-btn:hover {
  color: #eef0f5;
  background-color: rgba(255, 255, 255, 0.07);
}

.fp-row {
  padding: 10px 0;
  border-top: 1px solid rgba(255, 255, 255, 0.055);
}

.fp-row-first {
  padding: 12px 0 10px 0;
}

.fp-lbl {
  color: #c6c9d0;
  font-size: 12.5px;
  font-weight: 500;
}

.fp-sub {
  color: #7c808c;
  font-size: 11.5px;
}

.fp-val {
  color: #eef0f5;
  font-size: 12.5px;
  font-weight: 500;
}

.fp-mono {
  color: #d7dae2;
  font-family: "IosevkaTerm Nerd Font", "JetBrains Mono", monospace;
  font-size: 12px;
}

.fp-icon-btn {
  min-width: 30px;
  min-height: 30px;
  padding: 0;
  border-radius: 8px;
  border: none;
  background-color: rgba(255, 255, 255, 0.05);
  background-image: none;
  box-shadow: none;
  color: #d7dae2;
}

.fp-icon-btn:hover {
  background-color: rgba(255, 255, 255, 0.11);
  color: #eef0f5;
}

.fp-keycap {
  padding: 2px 8px 3px 8px;
  border-radius: 6px;
  background-color: #101218;
  border: 1px solid rgba(255, 255, 255, 0.09);
  color: #c6c9d0;
  font-size: 11.5px;
  font-weight: 500;
}

.fp-pill {
  padding: 2px 8px 3px 8px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
}

.fp-pill-ok {
  background-color: rgba(52, 211, 153, 0.14);
  color: #34d399;
}

.fp-pill-rec {
  background-color: rgba(251, 113, 133, 0.18);
  color: #fb7185;
}

.fp-pill-warn {
  background-color: rgba(251, 191, 36, 0.16);
  color: #fbbf24;
}

.fp-pill-muted {
  background-color: rgba(255, 255, 255, 0.06);
  color: #8e929c;
}
"#;

const SHADOW_PAD: f64 = 16.0;
const CARD_RADIUS: f64 = 12.0;

fn popover_socket_path() -> String {
    if let Ok(rt) = env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return format!("{rt}/ferrite-popover.sock");
        }
    }
    "/tmp/ferrite-popover.sock".into()
}

struct PopoverState {
    kind: String,
    window: *mut c_void,
    ipc_listener: Option<UnixListener>,
    opened_at: Instant,
    combo_open_guard: bool,
    suppress_signals: bool,

    // Sound state
    vol_state: VolumeState,
    mix_card: Option<u32>,
    cards: Vec<CardInfo>,
    outputs: Vec<PcmDevice>,
    vol_scale: *mut c_void,
    vol_val_lbl: *mut c_void,
    mute_btn: *mut c_void,
    out_combo: *mut c_void,

    // Brightness state
    ddc_bus: String,
    ddc_name: String,
    ddc_bright_max: u16,
    ddc_contrast_max: u16,
    ddc_bright_scale: *mut c_void,
    ddc_bright_lbl: *mut c_void,
    ddc_contrast_row: *mut c_void,
    ddc_contrast_scale: *mut c_void,
    ddc_contrast_lbl: *mut c_void,
    ddc_status_lbl: *mut c_void,
    ddc_rescan_btn: *mut c_void,
    ddc_probe_busy: Arc<AtomicBool>,
    ddc_probe_result: Arc<Mutex<Option<Option<DdcMonitor>>>>,
    ddc_pending_bright: Arc<Mutex<Option<(String, String, u16, u16)>>>,
    ddc_pending_contrast: Arc<Mutex<Option<(String, u16)>>>,
    ddc_writer_running: Arc<AtomicBool>,

    // Network state
    net_pill: *mut c_void,
    net_iface_lbl: *mut c_void,
    net_ip_lbl: *mut c_void,
    net_gw_lbl: *mut c_void,
    net_dns_lbl: *mut c_void,
    net_rate_lbl: *mut c_void,
    last_net: Option<(Instant, u64, u64)>,

    // Dictation state
    yy_pill: *mut c_void,
    yy_switch: *mut c_void,
    yy_mic_lbl: *mut c_void,
    yy_toggling: Arc<AtomicBool>,
}

fn spawn_settings_page(page: &str) {
    let exe = env::current_exe().unwrap_or_else(|_| "ferrite-settings".into());
    let _ = Command::new(exe)
        .args(["--page", page])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

extern "C" fn on_popover_draw(w: *mut c_void, cr: *mut c_void, _data: *mut c_void) -> c_int {
    unsafe {
        let aw = gtk_widget_get_allocated_width(w) as f64;
        let ah = gtk_widget_get_allocated_height(w) as f64;
        if aw < 20.0 || ah < 20.0 {
            return 0;
        }
        // Clear full surface to transparent
        cairo_save(cr);
        cairo_set_operator(cr, 1); // CAIRO_OPERATOR_SOURCE
        cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, 0.0);
        cairo_paint(cr);
        cairo_set_operator(cr, 2); // CAIRO_OPERATOR_OVER

        let x = SHADOW_PAD;
        let y = SHADOW_PAD;
        let cw = (aw - 2.0 * SHADOW_PAD).max(16.0);
        let ch = (ah - 2.0 * SHADOW_PAD).max(16.0);

        // Soft multi-layer elevation shadow (matches Ferrite-Dark popover elevation)
        for i in (1..=6).rev() {
            let spread = (i as f64) * 2.2;
            let dy = (i as f64) * 0.9;
            let alpha = 0.045 * (7.0 - i as f64) / 6.0;
            squircle_path(
                cr,
                x - spread * 0.5,
                y + dy - spread * 0.35,
                cw + spread,
                ch + spread,
                CARD_RADIUS + spread * 0.4,
            );
            cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, alpha);
            cairo_fill(cr);
        }

        // Card fill: #15171d @ 98%
        squircle_path(cr, x + 0.5, y + 0.5, cw - 1.0, ch - 1.0, CARD_RADIUS);
        cairo_set_source_rgba(cr, 0.082, 0.090, 0.114, 0.985);
        cairo_fill_preserve(cr);

        // Crisp 1px specular hairline border
        cairo_set_line_width(cr, 1.0);
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.11);
        cairo_stroke(cr);

        cairo_restore(cr);
    }
    0
}

extern "C" fn on_popover_destroy(_w: *mut c_void, _data: *mut c_void) {
    unsafe { gtk_main_quit() };
}

extern "C" fn on_popover_key(_w: *mut c_void, ev: *mut GdkEventKey, _data: *mut c_void) -> c_int {
    unsafe {
        if !ev.is_null() && (*ev).keyval == GDK_KEY_ESCAPE {
            gtk_main_quit();
            return 1;
        }
    }
    0
}

extern "C" fn on_popover_focus_out(_w: *mut c_void, _ev: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    // Brief grace period right after mapping & ignore focus-out while a dropdown menu is open
    if st.opened_at.elapsed() < Duration::from_millis(260) || st.combo_open_guard {
        return 0;
    }
    unsafe { gtk_main_quit() };
    0
}

extern "C" fn on_open_settings_sound(_b: *mut c_void, _d: *mut c_void) {
    spawn_settings_page("sound");
    unsafe { gtk_main_quit() };
}

extern "C" fn on_open_settings_display(_b: *mut c_void, _d: *mut c_void) {
    spawn_settings_page("display");
    unsafe { gtk_main_quit() };
}

extern "C" fn on_open_settings_dictation(_b: *mut c_void, _d: *mut c_void) {
    spawn_settings_page("dictation");
    unsafe { gtk_main_quit() };
}

// ---- Sound Callbacks ----

fn update_sound_mute_icon(st: &PopoverState) {
    let icon_name = if st.vol_state.muted || st.vol_state.pct == 0 {
        "ferrite-sound-muted-symbolic"
    } else {
        "ferrite-sound-symbolic"
    };
    unsafe {
        let img = make_icon(icon_name, 16);
        gtk_button_set_image(st.mute_btn, img);
    }
}

extern "C" fn on_pop_vol_changed(scale: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.suppress_signals {
        return;
    }
    let val = unsafe { gtk_range_get_value(scale) }.round().clamp(0.0, 100.0) as u32;
    let muted = val == 0;
    audio::apply_volume(st.vol_state, st.mix_card, val, muted);
    st.vol_state.pct = val;
    st.vol_state.muted = muted;
    set_label(st.vol_val_lbl, &format!("{val}%"));
    update_sound_mute_icon(st);
}

extern "C" fn on_pop_mute_clicked(_btn: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    let new_muted = !st.vol_state.muted;
    let target_pct = if !new_muted && st.vol_state.pct == 0 {
        50
    } else {
        st.vol_state.pct
    };
    audio::apply_volume(st.vol_state, st.mix_card, target_pct, new_muted);
    st.vol_state.pct = target_pct;
    st.vol_state.muted = new_muted;
    st.suppress_signals = true;
    unsafe {
        gtk_range_set_value(st.vol_scale, target_pct as f64);
    }
    st.suppress_signals = false;
    let lbl_txt = if new_muted {
        String::from("Muted")
    } else {
        format!("{target_pct}%")
    };
    set_label(st.vol_val_lbl, &lbl_txt);
    update_sound_mute_icon(st);
}

extern "C" fn on_pop_out_changed(combo: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.suppress_signals {
        return;
    }
    if let Some(spec) = get_combo_id(combo) {
        let _ = audio::set_mix_target(&spec);
    }
}

extern "C" fn on_combo_popup_shown(combo: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    let _ = combo;
    st.combo_open_guard = true;
}

extern "C" fn on_combo_popdown(combo: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    let _ = combo;
    st.combo_open_guard = false;
    0
}

// ---- Brightness (DDC/CI) Callbacks ----

fn ensure_ddc_writer_thread(st: &PopoverState) {
    if st.ddc_writer_running.swap(true, Ordering::AcqRel) {
        return;
    }
    let pend_b = st.ddc_pending_bright.clone();
    let pend_c = st.ddc_pending_contrast.clone();
    let running = st.ddc_writer_running.clone();
    thread::spawn(move || {
        loop {
            let mut did_work = false;
            let b_job = pend_b.lock().ok().and_then(|mut g| g.take());
            if let Some((bus, name, val, max)) = b_job {
                did_work = true;
                if ddc::set_vcp(&bus, ddc::VCP_BRIGHTNESS, val).is_ok() {
                    ddc::write_state_cache(&bus, &name, val, max);
                }
            }
            let c_job = pend_c.lock().ok().and_then(|mut g| g.take());
            if let Some((bus, val)) = c_job {
                did_work = true;
                let _ = ddc::set_vcp(&bus, ddc::VCP_CONTRAST, val);
            }
            if !did_work {
                // Re-check once after tiny settle window
                thread::sleep(Duration::from_millis(30));
                let more = pend_b.lock().map(|g| g.is_some()).unwrap_or(false)
                    || pend_c.lock().map(|g| g.is_some()).unwrap_or(false);
                if !more {
                    running.store(false, Ordering::Release);
                    break;
                }
            }
        }
    });
}

fn start_popover_ddc_probe(st: &mut PopoverState) {
    if st.ddc_probe_busy.swap(true, Ordering::AcqRel) {
        return;
    }
    let busy = st.ddc_probe_busy.clone();
    let res = st.ddc_probe_result.clone();
    thread::spawn(move || {
        let mon = ddc::probe_primary_monitor();
        if let Ok(mut g) = res.lock() {
            *g = Some(mon);
        }
        busy.store(false, Ordering::Release);
    });
}

extern "C" fn on_pop_bright_changed(scale: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.suppress_signals || st.ddc_bus.is_empty() {
        return;
    }
    let pct = unsafe { gtk_range_get_value(scale) }.round().clamp(0.0, 100.0) as u32;
    let max = st.ddc_bright_max.max(1);
    let raw = ((pct * max as u32 + 50) / 100).min(max as u32) as u16;
    set_label(st.ddc_bright_lbl, &format!("{pct}%"));
    ddc::write_state_cache(&st.ddc_bus, &st.ddc_name, raw, max);
    if let Ok(mut g) = st.ddc_pending_bright.lock() {
        *g = Some((st.ddc_bus.clone(), st.ddc_name.clone(), raw, max));
    }
    ensure_ddc_writer_thread(st);
}

extern "C" fn on_pop_contrast_changed(scale: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.suppress_signals || st.ddc_bus.is_empty() {
        return;
    }
    let pct = unsafe { gtk_range_get_value(scale) }.round().clamp(0.0, 100.0) as u32;
    let max = st.ddc_contrast_max.max(1);
    let raw = ((pct * max as u32 + 50) / 100).min(max as u32) as u16;
    set_label(st.ddc_contrast_lbl, &format!("{pct}%"));
    if let Ok(mut g) = st.ddc_pending_contrast.lock() {
        *g = Some((st.ddc_bus.clone(), raw));
    }
    ensure_ddc_writer_thread(st);
}

extern "C" fn on_pop_ddc_rescan(_btn: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    set_label(st.ddc_status_lbl, "Scanning /dev/i2c…");
    start_popover_ddc_probe(st);
}

// ---- Dictation Callbacks ----

fn set_pill_variant(w: *mut c_void, text: &str, variant: &str) {
    set_label(w, text);
    for cls in ["fp-pill-ok", "fp-pill-rec", "fp-pill-warn", "fp-pill-muted"] {
        remove_class(w, cls);
    }
    add_class(w, variant);
}

fn refresh_dictation_popover(st: &mut PopoverState) {
    if st.yy_pill.is_null() {
        return;
    }
    let live = yapyap::read_live_state();
    if live.recording {
        set_pill_variant(st.yy_pill, "Recording", "fp-pill-rec");
    } else if live.transcribing {
        set_pill_variant(st.yy_pill, "Transcribing", "fp-pill-warn");
    } else if live.running {
        set_pill_variant(st.yy_pill, "Ready", "fp-pill-ok");
    } else {
        set_pill_variant(st.yy_pill, "Stopped", "fp-pill-muted");
    }
    if !st.yy_toggling.load(Ordering::Acquire) {
        st.suppress_signals = true;
        unsafe {
            gtk_switch_set_active(st.yy_switch, if live.running { 1 } else { 0 });
        }
        st.suppress_signals = false;
    }
}

extern "C" fn on_pop_yy_toggled(sw: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.suppress_signals {
        return;
    }
    let want_on = unsafe { gtk_switch_get_active(sw) } != 0;
    st.yy_toggling.store(true, Ordering::Release);
    set_pill_variant(
        st.yy_pill,
        if want_on { "Starting…" } else { "Stopping…" },
        "fp-pill-warn",
    );
    let flag = st.yy_toggling.clone();
    thread::spawn(move || {
        let _ = yapyap::run_ctl(&[if want_on { "start" } else { "stop" }]);
        flag.store(false, Ordering::Release);
    });
}

// ---- Network Refresh ----

fn refresh_network_popover(st: &mut PopoverState) {
    if st.net_pill.is_null() {
        return;
    }
    let info: NetworkInfo = network::read_primary_network();
    if info.connected {
        set_pill_variant(st.net_pill, "Connected", "fp-pill-ok");
    } else {
        set_pill_variant(st.net_pill, "Offline", "fp-pill-rec");
    }
    let iface_str = match info.speed_mbps {
        Some(sp) if sp >= 1000 && sp % 1000 == 0 => format!("{} · {} Gb/s", info.iface, sp / 1000),
        Some(sp) => format!("{} · {} Mb/s", info.iface, sp),
        None => format!("{} · {}", info.iface, info.operstate),
    };
    set_label(st.net_iface_lbl, &iface_str);
    set_label(
        st.net_ip_lbl,
        if info.ipv4.is_empty() { "—" } else { &info.ipv4 },
    );
    set_label(
        st.net_gw_lbl,
        if info.gateway.is_empty() { "—" } else { &info.gateway },
    );
    let dns_s = if info.dns.is_empty() {
        "—".into()
    } else {
        info.dns.iter().take(2).cloned().collect::<Vec<_>>().join(", ")
    };
    set_label(st.net_dns_lbl, &dns_s);

    let now = Instant::now();
    if let Some((prev_t, prev_rx, prev_tx)) = st.last_net {
        let dt = now.duration_since(prev_t).as_secs_f64().max(0.1);
        let drx = info.rx_bytes.saturating_sub(prev_rx) as f64 / dt;
        let dtx = info.tx_bytes.saturating_sub(prev_tx) as f64 / dt;
        set_label(
            st.net_rate_lbl,
            &format!("↓ {}   ↑ {}", network::format_rate(drx), network::format_rate(dtx)),
        );
    } else {
        set_label(st.net_rate_lbl, "↓ 0 B/s   ↑ 0 B/s");
    }
    st.last_net = Some((now, info.rx_bytes, info.tx_bytes));
}

// ---- Periodic Poll (IPC + async DDC probe + live status) ----

extern "C" fn on_popover_tick(data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };

    // 1. Check IPC socket for toggle/replace commands
    if let Some(ref listener) = st.ipc_listener {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(80)));
            let mut buf = [0u8; 64];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).trim().to_string();
            let same = req == st.kind;
            let _ = stream.write_all(if same { b"same" } else { b"diff" });
            let _ = stream.flush();
            unsafe { gtk_main_quit() };
            return 0;
        }
    }

    // 2. Apply completed async DDC probe
    if let Some(mon_opt) = st.ddc_probe_result.lock().ok().and_then(|mut g| g.take()) {
        if let Some(mon) = mon_opt {
            st.ddc_bus = mon.bus_path.clone();
            st.ddc_name = mon.bus_name.clone();
            if let Some(b) = mon.brightness {
                st.ddc_bright_max = b.max.max(1);
                let pct = ((b.current as u32 * 100 + st.ddc_bright_max as u32 / 2)
                    / st.ddc_bright_max as u32)
                    .min(100);
                st.suppress_signals = true;
                unsafe {
                    gtk_widget_set_sensitive(st.ddc_bright_scale, 1);
                    gtk_range_set_value(st.ddc_bright_scale, pct as f64);
                }
                st.suppress_signals = false;
                set_label(st.ddc_bright_lbl, &format!("{pct}%"));
                set_label(st.ddc_status_lbl, &format!("DDC/CI · {}", mon.bus_name));
            }
            if let Some(c) = mon.contrast {
                st.ddc_contrast_max = c.max.max(1);
                let pct = ((c.current as u32 * 100 + st.ddc_contrast_max as u32 / 2)
                    / st.ddc_contrast_max as u32)
                    .min(100);
                st.suppress_signals = true;
                unsafe {
                    gtk_range_set_value(st.ddc_contrast_scale, pct as f64);
                    gtk_widget_show_all(st.ddc_contrast_row);
                }
                st.suppress_signals = false;
                set_label(st.ddc_contrast_lbl, &format!("{pct}%"));
            }
        } else if st.ddc_bus.is_empty() {
            unsafe { gtk_widget_set_sensitive(st.ddc_bright_scale, 0) };
            set_label(st.ddc_bright_lbl, "—");
            set_label(st.ddc_status_lbl, "No DDC/CI monitor on /dev/i2c");
        }
    }

    1
}

extern "C" fn on_popover_slow_tick(data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.kind == "network" {
        refresh_network_popover(st);
    } else if st.kind == "dictation" {
        refresh_dictation_popover(st);
    }
    1
}

fn make_link_btn(text: &str) -> *mut c_void {
    let c = cstr(text);
    unsafe {
        let b = gtk_button_new_with_label(c.as_ptr());
        add_class(b, "fp-link-btn");
        b
    }
}

fn make_kv_row(key: &str, val_widget: *mut c_void, first: bool) -> *mut c_void {
    unsafe {
        let row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
        add_class(row, if first { "fp-row-first" } else { "fp-row" });
        let k = make_label(key, "fp-sub");
        gtk_widget_set_valign(k, GTK_ALIGN_CENTER);
        gtk_box_pack_start(row, k, 0, 0, 0);
        gtk_widget_set_valign(val_widget, GTK_ALIGN_CENTER);
        gtk_box_pack_end(row, val_widget, 0, 0, 0);
        row
    }
}

fn make_header(icon_name: &str, title: &str, right_widget: *mut c_void) -> *mut c_void {
    unsafe {
        let hdr = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 9);
        add_class(hdr, "fp-header");
        let ico = make_icon(icon_name, 16);
        add_class(ico, "sh-nav-icon");
        let ttl = make_label(title, "fp-title");
        gtk_widget_set_valign(ico, GTK_ALIGN_CENTER);
        gtk_widget_set_valign(ttl, GTK_ALIGN_CENTER);
        gtk_box_pack_start(hdr, ico, 0, 0, 0);
        gtk_box_pack_start(hdr, ttl, 1, 1, 0);
        if !right_widget.is_null() {
            gtk_widget_set_valign(right_widget, GTK_ALIGN_CENTER);
            gtk_box_pack_end(hdr, right_widget, 0, 0, 0);
        }
        hdr
    }
}

pub fn run_popover(kind_raw: &str, anchor_right: i32) {
    let kind = match kind_raw.to_ascii_lowercase().as_str() {
        "sound" | "volume" | "audio" => "sound",
        "brightness" | "display" | "ddc" => "brightness",
        "network" | "net" => "network",
        "dictation" | "mic" | "microphone" | "yapyap" => "dictation",
        _ => "sound",
    };

    // Single-instance toggle: if a popover is already open, tell it our kind.
    // If it was the same kind, it closes and we exit (clean toggle off!).
    // If it was a different kind, it closes and we wait briefly then open ours.
    let sock_path = popover_socket_path();
    if let Ok(mut stream) = UnixStream::connect(&sock_path) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = stream.write_all(kind.as_bytes());
        let _ = stream.flush();
        let mut resp = [0u8; 16];
        let n = stream.read(&mut resp).unwrap_or(0);
        let reply = String::from_utf8_lossy(&resp[..n]);
        if reply.trim() == "same" {
            return;
        }
        drop(stream);
        thread::sleep(Duration::from_millis(55));
    }
    let _ = std::fs::remove_file(&sock_path);
    let ipc_listener = UnixListener::bind(&sock_path).ok().map(|l| {
        let _ = l.set_nonblocking(true);
        l
    });

    audio::silence_alsa_stderr();

    unsafe {
        let prg = cstr("ferrite-popover");
        let app_name = cstr("Ferrite Quick Controls");
        g_set_prgname(prg.as_ptr());
        g_set_application_name(app_name.as_ptr());

        let mut argc: c_int = 0;
        let mut argv: *mut *mut c_char = ptr::null_mut();
        gtk_init(&mut argc, &mut argv);
        init_ferrite_icon_paths();

        let full_css = format!("{THEME_CSS}\n{POPOVER_CSS}");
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
        add_class(window, "ferrite-popover");
        gtk_window_set_decorated(window, 0);
        gtk_window_set_resizable(window, 0);
        gtk_widget_set_app_paintable(window, 1);
        let screen = gdk_screen_get_default();
        if !screen.is_null() {
            let vis = gdk_screen_get_rgba_visual(screen);
            if !vis.is_null() {
                gtk_widget_set_visual(window, vis);
            }
        }

        // Anchor bottom-right directly above ferrite-bar via zwlr_layer_shell_v1
        if gtk_layer_is_supported() != 0 {
            gtk_layer_init_for_window(window);
            gtk_layer_set_layer(window, GTK_LAYER_SHELL_LAYER_OVERLAY);
            let ns = cstr("ferrite-popover");
            gtk_layer_set_namespace(window, ns.as_ptr());
            gtk_layer_set_exclusive_zone(window, 0);
            gtk_layer_set_anchor(window, GTK_LAYER_SHELL_EDGE_BOTTOM, 1);
            gtk_layer_set_anchor(window, GTK_LAYER_SHELL_EDGE_RIGHT, 1);
            // Offset accounts for SHADOW_PAD so visible card sits ~6px above ferrite-bar
            gtk_layer_set_margin(window, GTK_LAYER_SHELL_EDGE_BOTTOM, 0);
            let right_m = (anchor_right - 160).clamp(2, 640);
            gtk_layer_set_margin(window, GTK_LAYER_SHELL_EDGE_RIGHT, right_m);
            gtk_layer_set_keyboard_mode(window, GTK_LAYER_SHELL_KEYBOARD_MODE_ON_DEMAND);
        }

        let outer = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_widget_set_margin_top(outer, SHADOW_PAD as c_int);
        gtk_widget_set_margin_bottom(outer, SHADOW_PAD as c_int);
        gtk_widget_set_margin_start(outer, SHADOW_PAD as c_int);
        gtk_widget_set_margin_end(outer, SHADOW_PAD as c_int);
        gtk_widget_set_size_request(outer, 332, -1);

        let card = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        add_class(card, "fp-card");
        gtk_box_pack_start(outer, card, 1, 1, 0);
        gtk_container_add(window, outer);

        let mut st = Box::new(PopoverState {
            kind: kind.into(),
            window,
            ipc_listener,
            opened_at: Instant::now(),
            combo_open_guard: false,
            suppress_signals: false,

            vol_state: VolumeState {
                pct: 100,
                muted: false,
                via_proc: false,
                available: false,
            },
            mix_card: None,
            cards: Vec::new(),
            outputs: Vec::new(),
            vol_scale: ptr::null_mut(),
            vol_val_lbl: ptr::null_mut(),
            mute_btn: ptr::null_mut(),
            out_combo: ptr::null_mut(),

            ddc_bus: String::new(),
            ddc_name: String::new(),
            ddc_bright_max: 100,
            ddc_contrast_max: 100,
            ddc_bright_scale: ptr::null_mut(),
            ddc_bright_lbl: ptr::null_mut(),
            ddc_contrast_row: ptr::null_mut(),
            ddc_contrast_scale: ptr::null_mut(),
            ddc_contrast_lbl: ptr::null_mut(),
            ddc_status_lbl: ptr::null_mut(),
            ddc_rescan_btn: ptr::null_mut(),
            ddc_probe_busy: Arc::new(AtomicBool::new(false)),
            ddc_probe_result: Arc::new(Mutex::new(None)),
            ddc_pending_bright: Arc::new(Mutex::new(None)),
            ddc_pending_contrast: Arc::new(Mutex::new(None)),
            ddc_writer_running: Arc::new(AtomicBool::new(false)),

            net_pill: ptr::null_mut(),
            net_iface_lbl: ptr::null_mut(),
            net_ip_lbl: ptr::null_mut(),
            net_gw_lbl: ptr::null_mut(),
            net_dns_lbl: ptr::null_mut(),
            net_rate_lbl: ptr::null_mut(),
            last_net: None,

            yy_pill: ptr::null_mut(),
            yy_switch: ptr::null_mut(),
            yy_mic_lbl: ptr::null_mut(),
            yy_toggling: Arc::new(AtomicBool::new(false)),
        });

        match kind {
            "sound" => {
                let link = make_link_btn("Settings ›");
                gtk_box_pack_start(
                    card,
                    make_header("ferrite-sound-symbolic", "Sound", link),
                    0,
                    0,
                    0,
                );

                let cards = audio::parse_cards();
                let (outputs, inputs) = audio::parse_pcm_devices(&cards);
                let (_has_mix, target) = audio::read_mix_target();
                let mix_card = target.map(|(c, _)| c).or_else(|| outputs.first().map(|p| p.card));
                let vol = audio::read_volume_state(mix_card);

                st.cards = cards;
                st.outputs = outputs.clone();
                st.mix_card = mix_card;
                st.vol_state = vol;

                // Master volume slider row
                let vrow = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                add_class(vrow, "fp-row-first");
                let mute_btn = gtk_button_new();
                add_class(mute_btn, "fp-icon-btn");
                st.mute_btn = mute_btn;
                update_sound_mute_icon(&st);

                let vol_scale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
                gtk_scale_set_draw_value(vol_scale, 0);
                gtk_range_set_value(vol_scale, vol.pct as f64);
                gtk_widget_set_hexpand(vol_scale, 1);

                let vol_txt = if vol.muted {
                    String::from("Muted")
                } else {
                    format!("{}%", vol.pct)
                };
                let vol_lbl = make_label(&vol_txt, "fp-mono");
                gtk_widget_set_size_request(vol_lbl, 42, -1);
                gtk_label_set_xalign(vol_lbl, 1.0);

                gtk_box_pack_start(vrow, mute_btn, 0, 0, 0);
                gtk_box_pack_start(vrow, vol_scale, 1, 1, 0);
                gtk_box_pack_end(vrow, vol_lbl, 0, 0, 0);
                gtk_box_pack_start(card, vrow, 0, 0, 0);

                st.vol_scale = vol_scale;
                st.vol_val_lbl = vol_lbl;

                // Output device selector
                let out_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 6);
                add_class(out_box, "fp-row");
                gtk_box_pack_start(out_box, make_label("Output Device", "fp-sub"), 0, 0, 0);
                let combo = gtk_combo_box_text_new();
                if outputs.is_empty() {
                    combo_append(combo, "none", "No playback device");
                    gtk_widget_set_sensitive(combo, 0);
                } else {
                    for p in &outputs {
                        combo_append(combo, &p.spec(), &p.display_label());
                    }
                    let sel = target
                        .map(|(c, d)| format!("{c},{d}"))
                        .unwrap_or_else(|| outputs[0].spec());
                    set_combo_id(combo, &sel);
                }
                gtk_box_pack_start(out_box, combo, 0, 0, 0);
                gtk_box_pack_start(card, out_box, 0, 0, 0);
                st.out_combo = combo;

                // Input summary
                let mic_name = inputs
                    .first()
                    .map(|p| p.card_name.clone())
                    .unwrap_or_else(|| "None detected".into());
                let mic_lbl = make_label(&mic_name, "fp-val");
                gtk_box_pack_start(card, make_kv_row("Microphone", mic_lbl, false), 0, 0, 0);

                let st_ptr = Box::into_raw(st);
                let st_void = st_ptr as *mut c_void;
                connect(link, "clicked", on_open_settings_sound as *const c_void, st_void);
                connect(vol_scale, "value-changed", on_pop_vol_changed as *const c_void, st_void);
                connect(mute_btn, "clicked", on_pop_mute_clicked as *const c_void, st_void);
                connect(combo, "changed", on_pop_out_changed as *const c_void, st_void);
                connect(combo, "notify::popup-shown", on_combo_popup_shown as *const c_void, st_void);
                connect(combo, "popdown", on_combo_popdown as *const c_void, st_void);
                run_popover_loop(st_ptr);
            }
            "brightness" => {
                let link = make_link_btn("Settings ›");
                gtk_box_pack_start(
                    card,
                    make_header("ferrite-brightness-symbolic", "Display Brightness", link),
                    0,
                    0,
                    0,
                );

                let cached = ddc::read_state_cache();
                let (init_pct, init_status) = if let Some((bus, name, cur, max)) = cached {
                    st.ddc_bus = bus;
                    st.ddc_name = name.clone();
                    st.ddc_bright_max = max.max(1);
                    let pct = ((cur as u32 * 100 + st.ddc_bright_max as u32 / 2)
                        / st.ddc_bright_max as u32)
                        .min(100);
                    (Some(pct), format!("DDC/CI · {name}"))
                } else {
                    (None, "Probing monitor over /dev/i2c…".into())
                };

                // Brightness slider
                let brow = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                add_class(brow, "fp-row-first");
                let bico = make_icon("ferrite-brightness-symbolic", 15);
                add_class(bico, "sh-nav-icon");
                let bscale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
                gtk_scale_set_draw_value(bscale, 0);
                gtk_widget_set_hexpand(bscale, 1);
                if let Some(p) = init_pct {
                    gtk_range_set_value(bscale, p as f64);
                } else {
                    gtk_widget_set_sensitive(bscale, 0);
                }
                let blbl = make_label(
                    &init_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "—".into()),
                    "fp-mono",
                );
                gtk_widget_set_size_request(blbl, 42, -1);
                gtk_label_set_xalign(blbl, 1.0);
                gtk_box_pack_start(brow, bico, 0, 0, 0);
                gtk_box_pack_start(brow, bscale, 1, 1, 0);
                gtk_box_pack_end(brow, blbl, 0, 0, 0);
                gtk_box_pack_start(card, brow, 0, 0, 0);

                // Contrast slider (hidden until probe confirms VCP 0x12)
                let crow = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                add_class(crow, "fp-row");
                gtk_widget_set_no_show_all(crow, 1);
                let clbl_k = make_label("Contrast", "fp-sub");
                let cscale = gtk_scale_new_with_range(GTK_ORIENTATION_HORIZONTAL, 0.0, 100.0, 1.0);
                gtk_scale_set_draw_value(cscale, 0);
                gtk_widget_set_hexpand(cscale, 1);
                let clbl = make_label("—", "fp-mono");
                gtk_widget_set_size_request(clbl, 42, -1);
                gtk_label_set_xalign(clbl, 1.0);
                gtk_box_pack_start(crow, clbl_k, 0, 0, 0);
                gtk_box_pack_start(crow, cscale, 1, 1, 0);
                gtk_box_pack_end(crow, clbl, 0, 0, 0);
                gtk_box_pack_start(card, crow, 0, 0, 0);

                // Footer status + Rescan button
                let frow = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 10);
                add_class(frow, "fp-row");
                let status_lbl = make_label(&init_status, "fp-sub");
                let rescan_btn = make_link_btn("Rescan");
                gtk_box_pack_start(frow, status_lbl, 1, 1, 0);
                gtk_box_pack_end(frow, rescan_btn, 0, 0, 0);
                gtk_box_pack_start(card, frow, 0, 0, 0);

                st.ddc_bright_scale = bscale;
                st.ddc_bright_lbl = blbl;
                st.ddc_contrast_row = crow;
                st.ddc_contrast_scale = cscale;
                st.ddc_contrast_lbl = clbl;
                st.ddc_status_lbl = status_lbl;
                st.ddc_rescan_btn = rescan_btn;

                start_popover_ddc_probe(&mut st);

                let st_ptr = Box::into_raw(st);
                let st_void = st_ptr as *mut c_void;
                connect(link, "clicked", on_open_settings_display as *const c_void, st_void);
                connect(bscale, "value-changed", on_pop_bright_changed as *const c_void, st_void);
                connect(cscale, "value-changed", on_pop_contrast_changed as *const c_void, st_void);
                connect(rescan_btn, "clicked", on_pop_ddc_rescan as *const c_void, st_void);
                run_popover_loop(st_ptr);
            }
            "network" => {
                let pill = make_label("Checking", "fp-pill");
                add_class(pill, "fp-pill-muted");
                gtk_box_pack_start(
                    card,
                    make_header("ferrite-network-symbolic", "Network", pill),
                    0,
                    0,
                    0,
                );

                let iface_lbl = make_label("—", "fp-val");
                let ip_lbl = make_label("—", "fp-mono");
                let gw_lbl = make_label("—", "fp-mono");
                let dns_lbl = make_label("—", "fp-mono");
                let rate_lbl = make_label("—", "fp-mono");

                gtk_box_pack_start(card, make_kv_row("Interface", iface_lbl, true), 0, 0, 0);
                gtk_box_pack_start(card, make_kv_row("IPv4", ip_lbl, false), 0, 0, 0);
                gtk_box_pack_start(card, make_kv_row("Gateway", gw_lbl, false), 0, 0, 0);
                gtk_box_pack_start(card, make_kv_row("DNS", dns_lbl, false), 0, 0, 0);
                gtk_box_pack_start(card, make_kv_row("Traffic", rate_lbl, false), 0, 0, 0);

                st.net_pill = pill;
                st.net_iface_lbl = iface_lbl;
                st.net_ip_lbl = ip_lbl;
                st.net_gw_lbl = gw_lbl;
                st.net_dns_lbl = dns_lbl;
                st.net_rate_lbl = rate_lbl;

                refresh_network_popover(&mut st);

                let st_ptr = Box::into_raw(st);
                run_popover_loop(st_ptr);
            }
            _ => {
                // "dictation"
                let hdr_right = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
                let pill = make_label("Stopped", "fp-pill");
                add_class(pill, "fp-pill-muted");
                gtk_widget_set_valign(pill, GTK_ALIGN_CENTER);
                let link = make_link_btn("Settings ›");
                gtk_widget_set_valign(link, GTK_ALIGN_CENTER);
                gtk_box_pack_start(hdr_right, pill, 0, 0, 0);
                gtk_box_pack_start(hdr_right, link, 0, 0, 0);
                gtk_box_pack_start(
                    card,
                    make_header("ferrite-mic-symbolic", "YapYap Dictation", hdr_right),
                    0,
                    0,
                    0,
                );

                let cfg = yapyap::load_config();
                let live = yapyap::read_live_state();

                // Toggle row
                let sw = gtk_switch_new();
                gtk_switch_set_active(sw, if live.running { 1 } else { 0 });
                let sw_row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
                add_class(sw_row, "fp-row-first");
                let sw_lbl = make_label("Voice Dictation", "fp-lbl");
                gtk_box_pack_start(sw_row, sw_lbl, 1, 1, 0);
                gtk_box_pack_end(sw_row, sw, 0, 0, 0);
                gtk_box_pack_start(card, sw_row, 0, 0, 0);

                // Hotkey row
                let chord = yapyap::format_chord_human(&cfg.hotkey_chord);
                let cap = make_label(&chord, "fp-keycap");
                gtk_box_pack_start(card, make_kv_row("Push-to-talk", cap, false), 0, 0, 0);

                // Engine mode row
                let mode_str = if cfg.local_server_enabled {
                    format!("Local · {}", cfg.local_model)
                } else {
                    let host = cfg
                        .server_url
                        .trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .split('/')
                        .next()
                        .unwrap_or("Remote");
                    format!("Remote · {host}")
                };
                let mode_lbl = make_label(&mode_str, "fp-val");
                gtk_box_pack_start(card, make_kv_row("Backend", mode_lbl, false), 0, 0, 0);

                // Active microphone row
                let cards = audio::parse_cards();
                let (_outs, ins) = audio::parse_pcm_devices(&cards);
                let mic_str = if !cfg.capture_target.is_empty() {
                    cfg.capture_target.clone()
                } else {
                    ins.first()
                        .map(|p| p.card_name.clone())
                        .unwrap_or_else(|| "Default capture".into())
                };
                let mic_lbl = make_label(&mic_str, "fp-val");
                gtk_box_pack_start(card, make_kv_row("Microphone", mic_lbl, false), 0, 0, 0);

                st.yy_pill = pill;
                st.yy_switch = sw;
                st.yy_mic_lbl = mic_lbl;
                refresh_dictation_popover(&mut st);

                let st_ptr = Box::into_raw(st);
                let st_void = st_ptr as *mut c_void;
                connect(link, "clicked", on_open_settings_dictation as *const c_void, st_void);
                connect(sw, "notify::active", on_pop_yy_toggled as *const c_void, st_void);
                run_popover_loop(st_ptr);
            }
        }
    }

    let _ = std::fs::remove_file(&sock_path);
}

unsafe fn run_popover_loop(st_ptr: *mut PopoverState) {
    unsafe {
        let st_void = st_ptr as *mut c_void;
        let window = (*st_ptr).window;
        connect(window, "draw", on_popover_draw as *const c_void, st_void);
        connect(window, "destroy", on_popover_destroy as *const c_void, st_void);
        connect(window, "key-press-event", on_popover_key as *const c_void, st_void);
        connect(window, "focus-out-event", on_popover_focus_out as *const c_void, st_void);
        g_timeout_add(60, on_popover_tick, st_void);
        g_timeout_add(1000, on_popover_slow_tick, st_void);
        gtk_widget_show_all(window);
        gtk_main();
        drop(Box::from_raw(st_ptr));
    }
}
