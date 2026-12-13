//! Sleek Ferrite-Obsidian OKLCH callout-triangle tray popovers & context menus.
//!
//! - `--popover sound|brightness`      : Ultra-clean minimal interactive Cairo pill gauge (zero copy clutter)
//! - `--popover network|dictation`     : Compact minimalist status & toggle callout card
//! - `--menu sound|brightness|network|dictation` : Clean sectioned context menu with Ferrite-Icons
//! - `--anchor-right <px>`             : Distance from right screen edge to icon center (aligns beak apex!)
//! - `--hover` / `--hud`               : Non-focus-stealing hover/scroll mode

use crate::audio::{self, PcmDevice, VolumeState};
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

.fp-gauge-wrap {
  padding: 9px 14px;
  background-color: transparent;
}

.fp-card {
  padding: 12px 14px;
  background-color: transparent;
}

.fp-menu-wrap {
  padding: 7px 6px;
  background-color: transparent;
}

.fp-menu-sec {
  color: #636773;
  font-size: 10.5px;
  font-weight: 600;
  padding: 6px 10px 3px 10px;
}

.fp-menu-sep {
  min-height: 1px;
  margin: 5px 8px;
  background-color: rgba(255, 255, 255, 0.075);
}

button.fp-menu-item {
  padding: 6px 10px;
  min-height: 28px;
  border-radius: 7px;
  border: none;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #d7dae2;
  font-size: 12.5px;
  font-weight: 500;
}

button.fp-menu-item:hover {
  background-color: rgba(255, 255, 255, 0.09);
  color: #eef0f6;
}

.fp-menu-dot-on {
  color: #3cd49b;
  font-size: 11px;
}

.fp-menu-dot-off {
  color: rgba(255, 255, 255, 0.16);
  font-size: 11px;
}

.fp-icon-btn {
  min-width: 28px;
  min-height: 28px;
  padding: 0;
  border-radius: 7px;
  border: none;
  background-color: transparent;
  background-image: none;
  box-shadow: none;
  color: #eef0f6;
}

.fp-icon-btn:hover {
  background-color: rgba(255, 255, 255, 0.08);
}

.fp-icon-muted {
  color: #f56982;
}

.fp-icon-amber {
  color: #f2b949;
}

.fp-icon-dim {
  color: #636773;
}

.fp-mono {
  color: #eef0f6;
  font-family: "IosevkaTerm Nerd Font", "JetBrains Mono", monospace;
  font-size: 12px;
  font-weight: 500;
}

.fp-mono-dim {
  color: #8d919e;
  font-family: "IosevkaTerm Nerd Font", "JetBrains Mono", monospace;
  font-size: 11.5px;
}

.fp-row {
  padding: 6px 0;
  border-top: 1px solid rgba(255, 255, 255, 0.055);
}

.fp-row-first {
  padding: 2px 0 7px 0;
}

.fp-title {
  color: #eef0f6;
  font-size: 13px;
  font-weight: 600;
}

.fp-sub {
  color: #8d919e;
  font-size: 11.5px;
}

.fp-keycap {
  padding: 2px 7px 3px 7px;
  border-radius: 6px;
  background-color: #101218;
  border: 1px solid rgba(255, 255, 255, 0.09);
  color: #c5c8d2;
  font-size: 11px;
  font-weight: 500;
}

.fp-dot-ok {
  color: #3cd49b;
  font-size: 10px;
}

.fp-dot-rec {
  color: #f56982;
  font-size: 10px;
}

.fp-dot-warn {
  color: #f2b949;
  font-size: 10px;
}

.fp-dot-muted {
  color: #636773;
  font-size: 10px;
}
"#;

const SHADOW_X: f64 = 16.0;
const SHADOW_TOP: f64 = 16.0;
const SHADOW_BOT: f64 = 14.0;
const BEAK_H: f64 = 8.5;
const BEAK_W: f64 = 19.0;
const CARD_R: f64 = 13.5;

fn popover_socket_path() -> String {
    if let Ok(rt) = env::var("XDG_RUNTIME_DIR") {
        if !rt.is_empty() {
            return format!("{rt}/ferrite-popover.sock");
        }
    }
    "/tmp/ferrite-popover.sock".into()
}

/// Trace a single seamless G2 squircle + organic rounded-tip callout triangle on the bottom edge.
unsafe fn callout_squircle_path(
    cr: *mut c_void,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    r: f64,
    beak_cx: f64,
    beak_w: f64,
    beak_h: f64,
) {
    let p = (r * 1.28).min(w * 0.45).min(h * 0.48);
    let k = p * 0.16;
    let hw = beak_w * 0.5;
    let bcx = beak_cx.clamp(x + p + hw + 2.0, x + w - p - hw - 2.0);
    let by = y + h;

    unsafe {
        cairo_new_path(cr);
        // Top edge + top-right corner
        cairo_move_to(cr, x + p, y);
        cairo_line_to(cr, x + w - p, y);
        cairo_curve_to(cr, x + w - k, y, x + w, y + k, x + w, y + p);
        // Right edge + bottom-right corner
        cairo_line_to(cr, x + w, by - p);
        cairo_curve_to(cr, x + w, by - k, x + w - k, by, x + w - p, by);
        // Bottom edge right of beak -> organic concave shoulder -> rounded tip -> left shoulder
        cairo_line_to(cr, bcx + hw, by);
        cairo_curve_to(
            cr,
            bcx + hw * 0.54,
            by,
            bcx + 3.4,
            by + beak_h * 0.70,
            bcx + 1.45,
            by + beak_h - 0.85,
        );
        cairo_curve_to(
            cr,
            bcx + 0.55,
            by + beak_h + 0.15,
            bcx - 0.55,
            by + beak_h + 0.15,
            bcx - 1.45,
            by + beak_h - 0.85,
        );
        cairo_curve_to(
            cr,
            bcx - 3.4,
            by + beak_h * 0.70,
            bcx - hw * 0.54,
            by,
            bcx - hw,
            by,
        );
        // Bottom edge left of beak + bottom-left corner
        cairo_line_to(cr, x + p, by);
        cairo_curve_to(cr, x + k, by, x, by - k, x, by - p);
        // Left edge + top-left corner
        cairo_line_to(cr, x, y + p);
        cairo_curve_to(cr, x, y + k, x + k, y, x + p, y);
        cairo_close_path(cr);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PopoverMode {
    Click,
    Hover,
    Hud,
}

struct PopoverState {
    tag: String, // e.g. "popover:sound" or "menu:sound"
    kind: String,
    is_menu: bool,
    mode: PopoverMode,
    anchor_right: i32,
    right_margin: i32,
    window: *mut c_void,
    ipc_listener: Option<UnixListener>,
    opened_at: Instant,
    last_activity: Instant,
    pointer_inside: bool,
    bar_hovering: bool,
    suppress_signals: bool,

    // Gauge drawing / interaction
    gauge_area: *mut c_void,
    gauge_val: f64, // 0.0..=1.0
    gauge_available: bool,
    gauge_muted: bool,
    gauge_hovered: bool,
    gauge_dragging: bool,
    gauge_is_amber: bool,
    val_lbl: *mut c_void,
    mute_btn: *mut c_void,

    // Sound state
    vol_state: VolumeState,
    mix_card: Option<u32>,
    outputs: Vec<PcmDevice>,

    // Brightness state
    ddc_bus: String,
    ddc_name: String,
    ddc_bright_max: u16,
    ddc_probe_busy: Arc<AtomicBool>,
    ddc_probe_result: Arc<Mutex<Option<Option<DdcMonitor>>>>,
    ddc_pending_bright: Arc<Mutex<Option<(String, String, u16, u16)>>>,
    ddc_writer_running: Arc<AtomicBool>,

    // Network state
    net_dot: *mut c_void,
    net_iface_lbl: *mut c_void,
    net_ip_lbl: *mut c_void,
    net_dns_lbl: *mut c_void,
    net_rate_lbl: *mut c_void,
    last_net: Option<(Instant, u64, u64)>,

    // Dictation state
    yy_dot: *mut c_void,
    yy_switch: *mut c_void,
    yy_toggling: Arc<AtomicBool>,
}

fn spawn_detached(args: &[&str]) {
    let exe = env::current_exe().unwrap_or_else(|_| "ferrite-settings".into());
    let _ = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

extern "C" fn on_callout_draw(w: *mut c_void, cr: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &*(data as *const PopoverState) };
    unsafe {
        let aw = gtk_widget_get_allocated_width(w) as f64;
        let ah = gtk_widget_get_allocated_height(w) as f64;
        if aw < 30.0 || ah < 30.0 {
            return 0;
        }
        cairo_save(cr);
        cairo_set_operator(cr, 1); // SOURCE
        cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, 0.0);
        cairo_paint(cr);
        cairo_set_operator(cr, 2); // OVER

        let x = SHADOW_X;
        let y = SHADOW_TOP;
        let cw = (aw - 2.0 * SHADOW_X).max(20.0);
        let ch = (ah - SHADOW_TOP - BEAK_H - SHADOW_BOT).max(20.0);
        let beak_cx = aw - (st.anchor_right - st.right_margin) as f64;

        // Soft multi-layer elevation drop shadow matching the callout contour
        for i in (1..=6).rev() {
            let spread = (i as f64) * 2.0;
            let dy = (i as f64) * 0.85;
            let alpha = 0.048 * (7.0 - i as f64) / 6.0;
            callout_squircle_path(
                cr,
                x - spread * 0.5,
                y + dy - spread * 0.35,
                cw + spread,
                ch + spread * 0.75,
                CARD_R + spread * 0.35,
                beak_cx,
                BEAK_W + spread * 0.5,
                BEAK_H + spread * 0.25,
            );
            cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, alpha);
            cairo_fill(cr);
        }

        // Translucent obsidian vertical depth gradient (#20232d -> #161921 @ 97%)
        callout_squircle_path(
            cr,
            x + 0.5,
            y + 0.5,
            cw - 1.0,
            ch - 1.0,
            CARD_R,
            beak_cx,
            BEAK_W,
            BEAK_H,
        );
        let fill_pat = cairo_pattern_create_linear(0.0, y, 0.0, y + ch + BEAK_H);
        cairo_pattern_add_color_stop_rgba(fill_pat, 0.0, 0.125, 0.137, 0.176, 0.975);
        cairo_pattern_add_color_stop_rgba(fill_pat, 1.0, 0.086, 0.098, 0.129, 0.98);
        cairo_set_source(cr, fill_pat);
        cairo_fill_preserve(cr);
        cairo_pattern_destroy(fill_pat);

        // Specular 1px hairline stroke flowing around squircle and callout beak
        let rim_pat = cairo_pattern_create_linear(0.0, y, 0.0, y + ch + BEAK_H);
        cairo_pattern_add_color_stop_rgba(rim_pat, 0.0, 1.0, 1.0, 1.0, 0.17);
        cairo_pattern_add_color_stop_rgba(rim_pat, 0.35, 1.0, 1.0, 1.0, 0.11);
        cairo_pattern_add_color_stop_rgba(rim_pat, 1.0, 1.0, 1.0, 1.0, 0.085);
        cairo_set_line_width(cr, 1.0);
        cairo_set_source(cr, rim_pat);
        cairo_stroke(cr);
        cairo_pattern_destroy(rim_pat);

        cairo_restore(cr);
    }
    0
}

// ---- Custom Cairo Pill Gauge (Sound & Display Brightness) ----

unsafe fn draw_pill_rect(cr: *mut c_void, x: f64, y: f64, w: f64, h: f64) {
    let r = (h * 0.5).min(w * 0.5).max(0.0);
    unsafe {
        cairo_new_path(cr);
        cairo_arc(cr, x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, std::f64::consts::FRAC_PI_2);
        cairo_arc(cr, x + r, y + r, r, std::f64::consts::FRAC_PI_2, 3.0 * std::f64::consts::FRAC_PI_2);
        cairo_close_path(cr);
    }
}

extern "C" fn on_gauge_draw(w: *mut c_void, cr: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &*(data as *const PopoverState) };
    unsafe {
        let aw = gtk_widget_get_allocated_width(w) as f64;
        let ah = gtk_widget_get_allocated_height(w) as f64;
        if aw < 24.0 || ah < 10.0 {
            return 0;
        }
        let pad_x = 6.0;
        let track_w = (aw - 2.0 * pad_x).max(8.0);
        let track_h = if st.gauge_hovered || st.gauge_dragging { 8.0 } else { 6.5 };
        let ty = (ah - track_h) * 0.5;
        let frac = st.gauge_val.clamp(0.0, 1.0);

        cairo_save(cr);

        // Recessed obsidian track
        draw_pill_rect(cr, pad_x, ty, track_w, track_h);
        cairo_set_source_rgba(cr, 0.055, 0.063, 0.086, 0.95);
        cairo_fill_preserve(cr);
        cairo_set_line_width(cr, 1.0);
        cairo_set_source_rgba(cr, 1.0, 1.0, 1.0, 0.08);
        cairo_stroke(cr);

        // Active fill bar
        if st.gauge_available && frac > 0.005 {
            let fill_w = (track_w * frac).max(track_h);
            draw_pill_rect(cr, pad_x, ty, fill_w, track_h);
            if st.gauge_muted {
                cairo_set_source_rgba(cr, 0.961, 0.412, 0.510, 0.48); // OKLCH Rose muted
                cairo_fill(cr);
            } else if st.gauge_is_amber {
                let pat = cairo_pattern_create_linear(pad_x, 0.0, pad_x + track_w, 0.0);
                cairo_pattern_add_color_stop_rgba(pat, 0.0, 0.949, 0.725, 0.286, 0.96); // #f2b949
                cairo_pattern_add_color_stop_rgba(pat, 1.0, 1.0, 0.855, 0.520, 0.98); // #ffd67d
                cairo_set_source(cr, pat);
                cairo_fill(cr);
                cairo_pattern_destroy(pat);
            } else {
                let pat = cairo_pattern_create_linear(pad_x, 0.0, pad_x + track_w, 0.0);
                cairo_pattern_add_color_stop_rgba(pat, 0.0, 0.80, 0.82, 0.87, 0.95);
                cairo_pattern_add_color_stop_rgba(pat, 1.0, 0.945, 0.953, 0.973, 0.98); // Porcelain
                cairo_set_source(cr, pat);
                cairo_fill(cr);
                cairo_pattern_destroy(pat);
            }
        }

        // Tactile handle dot (subtle at rest, gently expanded on hover/drag)
        if st.gauge_available {
            let knob_x = pad_x + track_w * frac;
            let knob_r = if st.gauge_dragging {
                6.8
            } else if st.gauge_hovered {
                6.0
            } else {
                4.8
            };
            // Subtle shadow under knob
            cairo_new_path(cr);
            cairo_arc(cr, knob_x, ah * 0.5 + 1.0, knob_r + 1.0, 0.0, std::f64::consts::TAU);
            cairo_set_source_rgba(cr, 0.0, 0.0, 0.0, 0.40);
            cairo_fill(cr);

            cairo_new_path(cr);
            cairo_arc(cr, knob_x, ah * 0.5, knob_r, 0.0, std::f64::consts::TAU);
            if st.gauge_muted {
                cairo_set_source_rgba(cr, 0.961, 0.412, 0.510, 0.95);
            } else {
                cairo_set_source_rgba(cr, 0.945, 0.953, 0.973, 1.0);
            }
            cairo_fill(cr);
        }

        cairo_restore(cr);
    }
    0
}

fn apply_gauge_fraction(st: &mut PopoverState, frac: f64) {
    if !st.gauge_available {
        return;
    }
    let f = frac.clamp(0.0, 1.0);
    st.gauge_val = f;
    st.last_activity = Instant::now();
    let pct = (f * 100.0).round() as u32;

    if st.kind == "sound" {
        let muted = pct == 0;
        audio::apply_volume(st.vol_state, st.mix_card, pct, muted);
        st.vol_state.pct = pct;
        st.vol_state.muted = muted;
        st.gauge_muted = muted;
        set_label(st.val_lbl, &format!("{pct}%"));
        update_mute_icon(st);
    } else if st.kind == "brightness" && !st.ddc_bus.is_empty() {
        let max = st.ddc_bright_max.max(1);
        let raw = ((pct * max as u32 + 50) / 100).min(max as u32) as u16;
        set_label(st.val_lbl, &format!("{pct}%"));
        ddc::write_state_cache(&st.ddc_bus, &st.ddc_name, raw, max);
        if let Ok(mut g) = st.ddc_pending_bright.lock() {
            *g = Some((st.ddc_bus.clone(), st.ddc_name.clone(), raw, max));
        }
        ensure_ddc_writer_thread(st);
    }

    if !st.gauge_area.is_null() {
        unsafe { gtk_widget_queue_draw(st.gauge_area) };
    }
}

fn gauge_frac_from_x(w: *mut c_void, x: f64) -> f64 {
    let aw = unsafe { gtk_widget_get_allocated_width(w) } as f64;
    let pad_x = 6.0;
    let track_w = (aw - 2.0 * pad_x).max(8.0);
    ((x - pad_x) / track_w).clamp(0.0, 1.0)
}

extern "C" fn on_gauge_press(w: *mut c_void, ev: *mut GdkEventButton, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if ev.is_null() {
        return 0;
    }
    let btn = unsafe { (*ev).button };
    if btn == 3 {
        // Right-click seamlessly switches into the callout context menu
        let kind = st.kind.clone();
        let anchor = st.anchor_right.to_string();
        spawn_detached(&["--menu", &kind, "--anchor-right", &anchor]);
        unsafe { gtk_main_quit() };
        return 1;
    }
    if btn == 1 {
        st.gauge_dragging = true;
        let x = unsafe { (*ev).x };
        apply_gauge_fraction(st, gauge_frac_from_x(w, x));
        return 1;
    }
    0
}

extern "C" fn on_gauge_release(_w: *mut c_void, _ev: *mut GdkEventButton, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.gauge_dragging {
        st.gauge_dragging = false;
        if !st.gauge_area.is_null() {
            unsafe { gtk_widget_queue_draw(st.gauge_area) };
        }
        return 1;
    }
    0
}

extern "C" fn on_gauge_motion(w: *mut c_void, ev: *mut GdkEventMotion, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.gauge_dragging && !ev.is_null() {
        let x = unsafe { (*ev).x };
        apply_gauge_fraction(st, gauge_frac_from_x(w, x));
        return 1;
    }
    0
}

extern "C" fn on_gauge_enter(_w: *mut c_void, _ev: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    st.gauge_hovered = true;
    if !st.gauge_area.is_null() {
        unsafe { gtk_widget_queue_draw(st.gauge_area) };
    }
    0
}

extern "C" fn on_gauge_leave(_w: *mut c_void, _ev: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    st.gauge_hovered = false;
    if !st.gauge_area.is_null() {
        unsafe { gtk_widget_queue_draw(st.gauge_area) };
    }
    0
}

extern "C" fn on_window_scroll(_w: *mut c_void, ev: *mut GdkEventScroll, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if ev.is_null() || !st.gauge_available {
        return 0;
    }
    let dir = unsafe { (*ev).direction };
    let delta = if dir == GDK_SCROLL_UP {
        0.05
    } else if dir == GDK_SCROLL_DOWN {
        -0.05
    } else if dir == GDK_SCROLL_SMOOTH {
        let dy = unsafe { (*ev).delta_y };
        if dy < -0.01 {
            0.05
        } else if dy > 0.01 {
            -0.05
        } else {
            0.0
        }
    } else {
        0.0
    };
    if delta != 0.0 {
        apply_gauge_fraction(st, st.gauge_val + delta);
        return 1;
    }
    0
}

extern "C" fn on_window_enter(_w: *mut c_void, _ev: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    st.pointer_inside = true;
    st.last_activity = Instant::now();
    0
}

extern "C" fn on_window_leave(_w: *mut c_void, _ev: *mut c_void, data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    st.pointer_inside = false;
    st.last_activity = Instant::now();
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
    if st.mode != PopoverMode::Click || st.opened_at.elapsed() < Duration::from_millis(240) {
        return 0;
    }
    unsafe { gtk_main_quit() };
    0
}

// ---- Sound helpers ----

fn update_mute_icon(st: &PopoverState) {
    if st.mute_btn.is_null() {
        return;
    }
    let muted = st.vol_state.muted || st.vol_state.pct == 0;
    let icon_name = if muted {
        "ferrite-sound-muted-symbolic"
    } else {
        "ferrite-sound-symbolic"
    };
    unsafe {
        gtk_button_set_image(st.mute_btn, make_icon(icon_name, 16));
    }
    if muted {
        add_class(st.mute_btn, "fp-icon-muted");
    } else {
        remove_class(st.mute_btn, "fp-icon-muted");
    }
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
    st.gauge_muted = new_muted;
    st.gauge_val = (target_pct as f64) / 100.0;
    st.last_activity = Instant::now();
    set_label(st.val_lbl, &format!("{target_pct}%"));
    update_mute_icon(st);
    if !st.gauge_area.is_null() {
        unsafe { gtk_widget_queue_draw(st.gauge_area) };
    }
}

// ---- DDC helpers ----

fn ensure_ddc_writer_thread(st: &PopoverState) {
    if st.ddc_writer_running.swap(true, Ordering::AcqRel) {
        return;
    }
    let pend_b = st.ddc_pending_bright.clone();
    let running = st.ddc_writer_running.clone();
    thread::spawn(move || {
        loop {
            if let Some((bus, name, val, max)) = pend_b.lock().ok().and_then(|mut g| g.take()) {
                if ddc::set_vcp(&bus, ddc::VCP_BRIGHTNESS, val).is_ok() {
                    ddc::write_state_cache(&bus, &name, val, max);
                }
            } else {
                thread::sleep(Duration::from_millis(30));
                if !pend_b.lock().map(|g| g.is_some()).unwrap_or(false) {
                    running.store(false, Ordering::Release);
                    break;
                }
            }
        }
    });
}

fn start_ddc_probe(st: &mut PopoverState) {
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

// ---- Dictation / Network refresh ----

fn set_dot_class(w: *mut c_void, cls: &str) {
    for c in ["fp-dot-ok", "fp-dot-rec", "fp-dot-warn", "fp-dot-muted"] {
        remove_class(w, c);
    }
    add_class(w, cls);
}

fn refresh_dictation(st: &mut PopoverState) {
    if st.yy_dot.is_null() {
        return;
    }
    let live = yapyap::read_live_state();
    if live.recording {
        set_dot_class(st.yy_dot, "fp-dot-rec");
    } else if live.transcribing {
        set_dot_class(st.yy_dot, "fp-dot-warn");
    } else if live.running {
        set_dot_class(st.yy_dot, "fp-dot-ok");
    } else {
        set_dot_class(st.yy_dot, "fp-dot-muted");
    }
    if !st.yy_toggling.load(Ordering::Acquire) {
        st.suppress_signals = true;
        unsafe { gtk_switch_set_active(st.yy_switch, if live.running { 1 } else { 0 }) };
        st.suppress_signals = false;
    }
}

extern "C" fn on_yy_toggled(sw: *mut c_void, _pspec: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if st.suppress_signals {
        return;
    }
    let want_on = unsafe { gtk_switch_get_active(sw) } != 0;
    st.yy_toggling.store(true, Ordering::Release);
    set_dot_class(st.yy_dot, "fp-dot-warn");
    let flag = st.yy_toggling.clone();
    thread::spawn(move || {
        let _ = yapyap::run_ctl(&[if want_on { "start" } else { "stop" }]);
        flag.store(false, Ordering::Release);
    });
}

fn refresh_network(st: &mut PopoverState) {
    if st.net_dot.is_null() {
        return;
    }
    let info: NetworkInfo = network::read_primary_network();
    set_dot_class(st.net_dot, if info.connected { "fp-dot-ok" } else { "fp-dot-rec" });
    let iface_str = match info.speed_mbps {
        Some(sp) if sp >= 1000 && sp % 1000 == 0 => format!("{} · {} Gb/s", info.iface, sp / 1000),
        Some(sp) => format!("{} · {} Mb/s", info.iface, sp),
        None => format!("{} · {}", info.iface, info.operstate),
    };
    set_label(st.net_iface_lbl, &iface_str);
    set_label(st.net_ip_lbl, if info.ipv4.is_empty() { "—" } else { &info.ipv4 });
    let dns_s = if info.dns.is_empty() {
        "—".into()
    } else {
        format!("DNS {}", info.dns.iter().take(2).cloned().collect::<Vec<_>>().join(", "))
    };
    set_label(st.net_dns_lbl, &dns_s);

    let now = Instant::now();
    if let Some((prev_t, prev_rx, prev_tx)) = st.last_net {
        let dt = now.duration_since(prev_t).as_secs_f64().max(0.1);
        let drx = info.rx_bytes.saturating_sub(prev_rx) as f64 / dt;
        let dtx = info.tx_bytes.saturating_sub(prev_tx) as f64 / dt;
        set_label(
            st.net_rate_lbl,
            &format!("↓ {}  ↑ {}", network::format_rate(drx), network::format_rate(dtx)),
        );
    } else {
        set_label(st.net_rate_lbl, "↓ 0 B/s  ↑ 0 B/s");
    }
    st.last_net = Some((now, info.rx_bytes, info.tx_bytes));
}

// ---- Context Menu Actions ----

fn make_menu_item(icon_name: &str, label: &str, dot_state: Option<bool>) -> *mut c_void {
    unsafe {
        let btn = gtk_button_new();
        add_class(btn, "fp-menu-item");
        let row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 9);
        if !icon_name.is_empty() {
            let ico = make_icon(icon_name, 14);
            add_class(ico, "sh-nav-icon");
            gtk_box_pack_start(row, ico, 0, 0, 0);
        } else if let Some(active) = dot_state {
            let dot = make_label("●", if active { "fp-menu-dot-on" } else { "fp-menu-dot-off" });
            gtk_box_pack_start(row, dot, 0, 0, 0);
        }
        let lbl = make_label(label, "");
        gtk_label_set_ellipsize(lbl, 3); // END
        gtk_box_pack_start(row, lbl, 1, 1, 0);
        gtk_container_add(btn, row);
        btn
    }
}

fn make_menu_sep() -> *mut c_void {
    unsafe {
        let sep = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 0);
        add_class(sep, "fp-menu-sep");
        sep
    }
}

extern "C" fn on_menu_mute(_b: *mut c_void, data: *mut c_void) {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    let new_muted = !st.vol_state.muted;
    let pct = if !new_muted && st.vol_state.pct == 0 { 50 } else { st.vol_state.pct };
    audio::apply_volume(st.vol_state, st.mix_card, pct, new_muted);
    unsafe { gtk_main_quit() };
}

extern "C" fn on_menu_select_output(btn: *mut c_void, _data: *mut c_void) {
    unsafe {
        let key = cstr("out-spec");
        let ptr = g_object_get_data(btn, key.as_ptr()) as *const String;
        if !ptr.is_null() {
            let _ = audio::set_mix_target(&*ptr);
        }
        gtk_main_quit();
    }
}

extern "C" fn drop_boxed_string(p: *mut c_void) {
    if !p.is_null() {
        unsafe { drop(Box::from_raw(p as *mut String)) };
    }
}

extern "C" fn on_menu_open_sound(_b: *mut c_void, _d: *mut c_void) {
    spawn_detached(&["--page", "sound"]);
    unsafe { gtk_main_quit() };
}

extern "C" fn on_menu_open_display(_b: *mut c_void, _d: *mut c_void) {
    spawn_detached(&["--page", "display"]);
    unsafe { gtk_main_quit() };
}

extern "C" fn on_menu_ddc_rescan(_b: *mut c_void, _d: *mut c_void) {
    spawn_detached(&["--ddc-probe"]);
    unsafe { gtk_main_quit() };
}

extern "C" fn on_menu_copy_ip(_b: *mut c_void, _d: *mut c_void) {
    let info = network::read_primary_network();
    if !info.ipv4.is_empty() {
        let _ = Command::new("wl-copy")
            .arg(&info.ipv4)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    unsafe { gtk_main_quit() };
}

extern "C" fn on_menu_open_sensors(_b: *mut c_void, _d: *mut c_void) {
    spawn_detached(&["--page", "sensors"]);
    unsafe { gtk_main_quit() };
}

extern "C" fn on_menu_open_network(_b: *mut c_void, _d: *mut c_void) {
    spawn_detached(&["--page", "network"]);
    unsafe { gtk_main_quit() };
}

extern "C" fn on_menu_yy_toggle(_b: *mut c_void, _d: *mut c_void) {
    let live = yapyap::read_live_state();
    let verb = if live.running { "stop" } else { "start" };
    let _ = Command::new("ferrite-yapyap")
        .arg(verb)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    unsafe { gtk_main_quit() };
}

extern "C" fn on_menu_open_dictation(_b: *mut c_void, _d: *mut c_void) {
    spawn_detached(&["--page", "dictation"]);
    unsafe { gtk_main_quit() };
}

// ---- Tick loops (IPC + Live sync + Hover auto-dismiss) ----

extern "C" fn on_popover_tick(data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };

    // 1. IPC messages from ferrite-bar or new popover spawns
    if let Some(ref listener) = st.ipc_listener {
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(60)));
            let mut buf = [0u8; 96];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).trim().to_string();

            if req == "bar-leave" {
                st.bar_hovering = false;
                st.last_activity = Instant::now();
                let _ = stream.write_all(b"ok");
                continue;
            }
            if req == "bar-enter" {
                st.bar_hovering = true;
                st.last_activity = Instant::now();
                let _ = stream.write_all(b"ok");
                continue;
            }
            if let Some(keep_tag) = req.strip_prefix("keep:") {
                if keep_tag == st.tag {
                    st.bar_hovering = true;
                    st.last_activity = Instant::now();
                    let _ = stream.write_all(b"kept");
                    continue;
                }
                let _ = stream.write_all(b"diff");
                let _ = stream.flush();
                unsafe { gtk_main_quit() };
                return 0;
            }
            let same = req == st.tag;
            let _ = stream.write_all(if same { b"same" } else { b"diff" });
            let _ = stream.flush();
            unsafe { gtk_main_quit() };
            return 0;
        }
    }

    // 2. Live-sync Sound or Brightness gauge when changed externally (e.g. scrolling/clicking bar)
    if !st.is_menu && !st.gauge_dragging {
        if st.kind == "sound" {
            let live = audio::read_volume_state(st.mix_card);
            if live.pct != st.vol_state.pct || live.muted != st.vol_state.muted {
                st.vol_state = live;
                st.gauge_val = (live.pct as f64) / 100.0;
                st.gauge_muted = live.muted;
                st.last_activity = Instant::now();
                set_label(st.val_lbl, &format!("{}%", live.pct));
                update_mute_icon(st);
                if !st.gauge_area.is_null() {
                    unsafe { gtk_widget_queue_draw(st.gauge_area) };
                }
            }
        } else if st.kind == "brightness" {
            if let Some((bus, name, cur, max)) = ddc::read_state_cache() {
                let pct = ((cur as u32 * 100 + max.max(1) as u32 / 2) / max.max(1) as u32).min(100);
                let new_f = (pct as f64) / 100.0;
                if (new_f - st.gauge_val).abs() > 0.005 || !st.gauge_available {
                    st.ddc_bus = bus;
                    st.ddc_name = name;
                    st.ddc_bright_max = max.max(1);
                    st.gauge_available = true;
                    st.gauge_val = new_f;
                    st.last_activity = Instant::now();
                    set_label(st.val_lbl, &format!("{pct}%"));
                    if !st.gauge_area.is_null() {
                        unsafe { gtk_widget_queue_draw(st.gauge_area) };
                    }
                }
            }
        }
    }

    // 3. Completed async DDC probe (never clobber an active user drag/write!)
    if let Some(mon_opt) = st.ddc_probe_result.lock().ok().and_then(|mut g| g.take()) {
        if let Some(mon) = mon_opt {
            st.ddc_bus = mon.bus_path.clone();
            st.ddc_name = mon.bus_name.clone();
            if let Some(b) = mon.brightness {
                st.ddc_bright_max = b.max.max(1);
                let user_touched = st.gauge_dragging
                    || st.ddc_pending_bright.lock().ok().is_some_and(|g| g.is_some());
                if !user_touched {
                    let pct = ((b.current as u32 * 100 + st.ddc_bright_max as u32 / 2)
                        / st.ddc_bright_max as u32)
                        .min(100);
                    st.gauge_available = true;
                    st.gauge_val = (pct as f64) / 100.0;
                    set_label(st.val_lbl, &format!("{pct}%"));
                    if !st.gauge_area.is_null() {
                        unsafe { gtk_widget_queue_draw(st.gauge_area) };
                    }
                }
            }
        }
    }

    // 4. Auto-dismiss for non-focus-stealing hover/HUD mode once cursor leaves both bar & popover
    if !st.pointer_inside && !st.gauge_dragging {
        match st.mode {
            PopoverMode::Hover => {
                if !st.bar_hovering && st.last_activity.elapsed() > Duration::from_millis(340) {
                    unsafe { gtk_main_quit() };
                    return 0;
                }
            }
            PopoverMode::Hud => {
                if st.last_activity.elapsed() > Duration::from_millis(1500) {
                    unsafe { gtk_main_quit() };
                    return 0;
                }
            }
            PopoverMode::Click => {}
        }
    }

    1
}

extern "C" fn on_popover_slow_tick(data: *mut c_void) -> c_int {
    let st = unsafe { &mut *(data as *mut PopoverState) };
    if !st.is_menu {
        if st.kind == "network" {
            refresh_network(st);
        } else if st.kind == "dictation" {
            refresh_dictation(st);
        }
    }
    1
}

pub fn run_popover(kind_raw: &str, is_menu: bool, anchor_right: i32, mode: PopoverMode) {
    let kind = match kind_raw.to_ascii_lowercase().as_str() {
        "sound" | "volume" | "audio" => "sound",
        "brightness" | "display" | "ddc" => "brightness",
        "network" | "net" => "network",
        "dictation" | "mic" | "microphone" | "yapyap" => "dictation",
        _ => "sound",
    };
    let tag = format!("{}:{kind}", if is_menu { "menu" } else { "popover" });

    let sock_path = popover_socket_path();
    if let Ok(mut stream) = UnixStream::connect(&sock_path) {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(160)));
        let msg = match mode {
            PopoverMode::Hover | PopoverMode::Hud => format!("keep:{tag}"),
            PopoverMode::Click => tag.clone(),
        };
        let _ = stream.write_all(msg.as_bytes());
        let _ = stream.flush();
        let mut resp = [0u8; 16];
        let n = stream.read(&mut resp).unwrap_or(0);
        let reply = String::from_utf8_lossy(&resp[..n]);
        if reply.trim() == "same" || reply.trim() == "kept" {
            return;
        }
        drop(stream);
        thread::sleep(Duration::from_millis(45));
    }
    let _ = std::fs::remove_file(&sock_path);
    let ipc_listener = UnixListener::bind(&sock_path).ok().map(|l| {
        let _ = l.set_nonblocking(true);
        l
    });
    let my_sock_ino = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&sock_path).ok().map(|m| m.ino())
    };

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

        let card_w: i32 = if is_menu {
            218
        } else if kind == "sound" || kind == "brightness" {
            246
        } else {
            238
        };
        let win_w = card_w + (2.0 * SHADOW_X) as i32;
        let right_margin = (anchor_right - win_w / 2).max(2);

        let window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
        add_class(window, "ferrite-popover");
        gtk_window_set_decorated(window, 0);
        gtk_window_set_resizable(window, 0);
        gtk_widget_set_app_paintable(window, 1);
        gtk_widget_add_events(
            window,
            GDK_SCROLL_MASK
                | GDK_SMOOTH_SCROLL_MASK
                | GDK_ENTER_NOTIFY_MASK
                | GDK_LEAVE_NOTIFY_MASK,
        );
        let screen = gdk_screen_get_default();
        if !screen.is_null() {
            let vis = gdk_screen_get_rgba_visual(screen);
            if !vis.is_null() {
                gtk_widget_set_visual(window, vis);
            }
        }

        if gtk_layer_is_supported() != 0 {
            gtk_layer_init_for_window(window);
            gtk_layer_set_layer(window, GTK_LAYER_SHELL_LAYER_OVERLAY);
            let ns = cstr("ferrite-popover");
            gtk_layer_set_namespace(window, ns.as_ptr());
            gtk_layer_set_exclusive_zone(window, 0);
            gtk_layer_set_anchor(window, GTK_LAYER_SHELL_EDGE_BOTTOM, 1);
            gtk_layer_set_anchor(window, GTK_LAYER_SHELL_EDGE_RIGHT, 1);
            // Negative bottom margin lets the transparent shadow tuck behind the bar edge
            // so the callout triangle apex hovers ~4px cleanly above the triggering icon!
            gtk_layer_set_margin(window, GTK_LAYER_SHELL_EDGE_BOTTOM, -10);
            gtk_layer_set_margin(window, GTK_LAYER_SHELL_EDGE_RIGHT, right_margin);
            let kb = match mode {
                PopoverMode::Click => GTK_LAYER_SHELL_KEYBOARD_MODE_ON_DEMAND,
                PopoverMode::Hover | PopoverMode::Hud => GTK_LAYER_SHELL_KEYBOARD_MODE_NONE,
            };
            gtk_layer_set_keyboard_mode(window, kb);
        }

        let outer = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_widget_set_margin_top(outer, SHADOW_TOP as c_int);
        gtk_widget_set_margin_bottom(outer, (BEAK_H + SHADOW_BOT) as c_int);
        gtk_widget_set_margin_start(outer, SHADOW_X as c_int);
        gtk_widget_set_margin_end(outer, SHADOW_X as c_int);
        gtk_widget_set_size_request(outer, card_w, -1);

        let content = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
        gtk_box_pack_start(outer, content, 1, 1, 0);
        gtk_container_add(window, outer);

        let now = Instant::now();
        let mut st = Box::new(PopoverState {
            tag,
            kind: kind.into(),
            is_menu,
            mode,
            anchor_right,
            right_margin,
            window,
            ipc_listener,
            opened_at: now,
            last_activity: now,
            pointer_inside: false,
            bar_hovering: mode == PopoverMode::Hover,
            suppress_signals: false,

            gauge_area: ptr::null_mut(),
            gauge_val: 0.0,
            gauge_available: false,
            gauge_muted: false,
            gauge_hovered: false,
            gauge_dragging: false,
            gauge_is_amber: kind == "brightness",
            val_lbl: ptr::null_mut(),
            mute_btn: ptr::null_mut(),

            vol_state: VolumeState {
                pct: 100,
                muted: false,
                via_proc: false,
                available: false,
            },
            mix_card: None,
            outputs: Vec::new(),

            ddc_bus: String::new(),
            ddc_name: String::new(),
            ddc_bright_max: 100,
            ddc_probe_busy: Arc::new(AtomicBool::new(false)),
            ddc_probe_result: Arc::new(Mutex::new(None)),
            ddc_pending_bright: Arc::new(Mutex::new(None)),
            ddc_writer_running: Arc::new(AtomicBool::new(false)),

            net_dot: ptr::null_mut(),
            net_iface_lbl: ptr::null_mut(),
            net_ip_lbl: ptr::null_mut(),
            net_dns_lbl: ptr::null_mut(),
            net_rate_lbl: ptr::null_mut(),
            last_net: None,

            yy_dot: ptr::null_mut(),
            yy_switch: ptr::null_mut(),
            yy_toggling: Arc::new(AtomicBool::new(false)),
        });

        if is_menu {
            add_class(content, "fp-menu-wrap");
            build_context_menu(content, &mut st);
            let st_ptr = Box::into_raw(st);
            run_loop(st_ptr);
        } else {
            match kind {
                "sound" => {
                    add_class(content, "fp-gauge-wrap");
                    let cards = audio::parse_cards();
                    let (outputs, _) = audio::parse_pcm_devices(&cards);
                    let (_has_mix, target) = audio::read_mix_target();
                    let mix_card = target.map(|(c, _)| c).or_else(|| outputs.first().map(|p| p.card));
                    let vol = audio::read_volume_state(mix_card);
                    st.mix_card = mix_card;
                    st.vol_state = vol;
                    st.outputs = outputs;
                    st.gauge_available = true;
                    st.gauge_val = (vol.pct as f64) / 100.0;
                    st.gauge_muted = vol.muted;

                    let row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
                    let mute_btn = gtk_button_new();
                    add_class(mute_btn, "fp-icon-btn");
                    st.mute_btn = mute_btn;
                    update_mute_icon(&st);

                    let da = gtk_drawing_area_new();
                    gtk_widget_set_size_request(da, 140, 28);
                    gtk_widget_set_hexpand(da, 1);
                    gtk_widget_add_events(
                        da,
                        GDK_BUTTON_PRESS_MASK
                            | GDK_BUTTON_RELEASE_MASK
                            | GDK_POINTER_MOTION_MASK
                            | GDK_ENTER_NOTIFY_MASK
                            | GDK_LEAVE_NOTIFY_MASK,
                    );
                    st.gauge_area = da;

                    let val_lbl = make_label(&format!("{}%", vol.pct), "fp-mono");
                    gtk_widget_set_size_request(val_lbl, 34, -1);
                    gtk_label_set_xalign(val_lbl, 1.0);
                    st.val_lbl = val_lbl;

                    gtk_box_pack_start(row, mute_btn, 0, 0, 0);
                    gtk_box_pack_start(row, da, 1, 1, 0);
                    gtk_box_pack_end(row, val_lbl, 0, 0, 0);
                    gtk_box_pack_start(content, row, 0, 0, 0);

                    let st_ptr = Box::into_raw(st);
                    let sv = st_ptr as *mut c_void;
                    connect(mute_btn, "clicked", on_pop_mute_clicked as *const c_void, sv);
                    connect(da, "draw", on_gauge_draw as *const c_void, sv);
                    connect(da, "button-press-event", on_gauge_press as *const c_void, sv);
                    connect(da, "button-release-event", on_gauge_release as *const c_void, sv);
                    connect(da, "motion-notify-event", on_gauge_motion as *const c_void, sv);
                    connect(da, "enter-notify-event", on_gauge_enter as *const c_void, sv);
                    connect(da, "leave-notify-event", on_gauge_leave as *const c_void, sv);
                    run_loop(st_ptr);
                }
                "brightness" => {
                    add_class(content, "fp-gauge-wrap");
                    let init_txt = if let Some((bus, name, cur, max)) = ddc::read_state_cache() {
                        st.ddc_bus = bus;
                        st.ddc_name = name;
                        st.ddc_bright_max = max.max(1);
                        let pct = ((cur as u32 * 100 + st.ddc_bright_max as u32 / 2)
                            / st.ddc_bright_max as u32)
                            .min(100);
                        st.gauge_available = true;
                        st.gauge_val = (pct as f64) / 100.0;
                        format!("{pct}%")
                    } else {
                        st.gauge_available = false;
                        "—".into()
                    };

                    let row = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
                    let ico = make_icon("ferrite-brightness-symbolic", 16);
                    add_class(ico, if st.gauge_available { "fp-icon-amber" } else { "fp-icon-dim" });
                    gtk_widget_set_size_request(ico, 24, 28);

                    let da = gtk_drawing_area_new();
                    gtk_widget_set_size_request(da, 140, 28);
                    gtk_widget_set_hexpand(da, 1);
                    gtk_widget_add_events(
                        da,
                        GDK_BUTTON_PRESS_MASK
                            | GDK_BUTTON_RELEASE_MASK
                            | GDK_POINTER_MOTION_MASK
                            | GDK_ENTER_NOTIFY_MASK
                            | GDK_LEAVE_NOTIFY_MASK,
                    );
                    st.gauge_area = da;

                    let val_lbl = make_label(&init_txt, "fp-mono");
                    gtk_widget_set_size_request(val_lbl, 34, -1);
                    gtk_label_set_xalign(val_lbl, 1.0);
                    st.val_lbl = val_lbl;

                    gtk_box_pack_start(row, ico, 0, 0, 0);
                    gtk_box_pack_start(row, da, 1, 1, 0);
                    gtk_box_pack_end(row, val_lbl, 0, 0, 0);
                    gtk_box_pack_start(content, row, 0, 0, 0);

                    // Only run a full DDC/CI bus scan when no cached monitor state exists yet;
                    // warm popovers read cached brightness instantly without blocking the I2C bus.
                    if st.ddc_bus.is_empty() {
                        start_ddc_probe(&mut st);
                    }

                    let st_ptr = Box::into_raw(st);
                    let sv = st_ptr as *mut c_void;
                    connect(da, "draw", on_gauge_draw as *const c_void, sv);
                    connect(da, "button-press-event", on_gauge_press as *const c_void, sv);
                    connect(da, "button-release-event", on_gauge_release as *const c_void, sv);
                    connect(da, "motion-notify-event", on_gauge_motion as *const c_void, sv);
                    connect(da, "enter-notify-event", on_gauge_enter as *const c_void, sv);
                    connect(da, "leave-notify-event", on_gauge_leave as *const c_void, sv);
                    run_loop(st_ptr);
                }
                "network" => {
                    add_class(content, "fp-card");
                    let top = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 7);
                    add_class(top, "fp-row-first");
                    let dot = make_label("●", "fp-dot-ok");
                    let iface_lbl = make_label("—", "fp-title");
                    let ip_lbl = make_label("—", "fp-mono");
                    gtk_box_pack_start(top, dot, 0, 0, 0);
                    gtk_box_pack_start(top, iface_lbl, 1, 1, 0);
                    gtk_box_pack_end(top, ip_lbl, 0, 0, 0);
                    gtk_box_pack_start(content, top, 0, 0, 0);

                    let bot = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
                    add_class(bot, "fp-row");
                    let dns_lbl = make_label("—", "fp-sub");
                    let rate_lbl = make_label("↓ 0 B/s  ↑ 0 B/s", "fp-mono-dim");
                    gtk_box_pack_start(bot, dns_lbl, 1, 1, 0);
                    gtk_box_pack_end(bot, rate_lbl, 0, 0, 0);
                    gtk_box_pack_start(content, bot, 0, 0, 0);

                    st.net_dot = dot;
                    st.net_iface_lbl = iface_lbl;
                    st.net_ip_lbl = ip_lbl;
                    st.net_dns_lbl = dns_lbl;
                    st.net_rate_lbl = rate_lbl;
                    refresh_network(&mut st);

                    let st_ptr = Box::into_raw(st);
                    run_loop(st_ptr);
                }
                _ => {
                    // dictation
                    add_class(content, "fp-card");
                    let cfg = yapyap::load_config();
                    let live = yapyap::read_live_state();

                    let top = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
                    add_class(top, "fp-row-first");
                    let ico = make_icon("ferrite-mic-symbolic", 15);
                    add_class(ico, "sh-nav-icon");
                    let ttl = make_label("YapYap", "fp-title");
                    let dot = make_label("●", "fp-dot-muted");
                    let sw = gtk_switch_new();
                    gtk_switch_set_active(sw, if live.running { 1 } else { 0 });
                    gtk_widget_set_valign(sw, GTK_ALIGN_CENTER);
                    gtk_box_pack_start(top, ico, 0, 0, 0);
                    gtk_box_pack_start(top, ttl, 0, 0, 0);
                    gtk_box_pack_start(top, dot, 1, 1, 0);
                    gtk_box_pack_end(top, sw, 0, 0, 0);
                    gtk_box_pack_start(content, top, 0, 0, 0);

                    let bot = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
                    add_class(bot, "fp-row");
                    let chord = yapyap::format_chord_human(&cfg.hotkey_chord);
                    let cap = make_label(&chord, "fp-keycap");
                    let host = if cfg.local_server_enabled {
                        cfg.local_model.clone()
                    } else {
                        cfg.server_url
                            .trim_start_matches("https://")
                            .trim_start_matches("http://")
                            .split('/')
                            .next()
                            .unwrap_or("Remote")
                            .to_string()
                    };
                    let host_lbl = make_label(&host, "fp-sub");
                    gtk_label_set_ellipsize(host_lbl, 3);
                    gtk_box_pack_start(bot, cap, 0, 0, 0);
                    gtk_box_pack_end(bot, host_lbl, 0, 0, 0);
                    gtk_box_pack_start(content, bot, 0, 0, 0);

                    st.yy_dot = dot;
                    st.yy_switch = sw;
                    refresh_dictation(&mut st);

                    let st_ptr = Box::into_raw(st);
                    let sv = st_ptr as *mut c_void;
                    connect(sw, "notify::active", on_yy_toggled as *const c_void, sv);
                    run_loop(st_ptr);
                }
            }
        }
    }

    // Only unlink the socket if it still belongs to this instance (prevents racing with a replacement popover).
    {
        use std::os::unix::fs::MetadataExt;
        let cur_ino = std::fs::metadata(&sock_path).ok().map(|m| m.ino());
        if cur_ino.is_some() && cur_ino == my_sock_ino {
            let _ = std::fs::remove_file(&sock_path);
        }
    }
}

unsafe fn build_context_menu(content: *mut c_void, st: &mut PopoverState) {
    let st_raw = st as *mut PopoverState as *mut c_void;
    unsafe {
        match st.kind.as_str() {
            "sound" => {
                let cards = audio::parse_cards();
                let (outputs, _) = audio::parse_pcm_devices(&cards);
                let (_has_mix, target) = audio::read_mix_target();
                let mix_card = target.map(|(c, _)| c).or_else(|| outputs.first().map(|p| p.card));
                let vol = audio::read_volume_state(mix_card);
                st.vol_state = vol;
                st.mix_card = mix_card;

                let m_item = make_menu_item(
                    if vol.muted { "ferrite-sound-symbolic" } else { "ferrite-sound-muted-symbolic" },
                    if vol.muted { "Unmute" } else { "Mute" },
                    None,
                );
                connect(m_item, "clicked", on_menu_mute as *const c_void, st_raw);
                gtk_box_pack_start(content, m_item, 0, 0, 0);

                if !outputs.is_empty() {
                    gtk_box_pack_start(content, make_menu_sep(), 0, 0, 0);
                    gtk_box_pack_start(content, make_label("OUTPUT", "fp-menu-sec"), 0, 0, 0);
                    let cur_spec = target
                        .map(|(c, d)| format!("{c},{d}"))
                        .unwrap_or_else(|| outputs[0].spec());
                    for p in outputs.iter().take(4) {
                        let active = p.spec() == cur_spec;
                        let item = make_menu_item("", &p.card_name, Some(active));
                        let key = cstr("out-spec");
                        let boxed = Box::into_raw(Box::new(p.spec())) as *mut c_void;
                        g_object_set_data_full(item, key.as_ptr(), boxed, Some(drop_boxed_string));
                        connect(item, "clicked", on_menu_select_output as *const c_void, ptr::null_mut());
                        gtk_box_pack_start(content, item, 0, 0, 0);
                    }
                }

                gtk_box_pack_start(content, make_menu_sep(), 0, 0, 0);
                let set_item = make_menu_item("ferrite-sound-symbolic", "Sound Settings", None);
                connect(set_item, "clicked", on_menu_open_sound as *const c_void, ptr::null_mut());
                gtk_box_pack_start(content, set_item, 0, 0, 0);
            }
            "brightness" => {
                let rescan = make_menu_item("view-refresh-symbolic", "Rescan Monitor", None);
                connect(rescan, "clicked", on_menu_ddc_rescan as *const c_void, ptr::null_mut());
                gtk_box_pack_start(content, rescan, 0, 0, 0);

                gtk_box_pack_start(content, make_menu_sep(), 0, 0, 0);
                let set_item = make_menu_item("ferrite-display-symbolic", "Display Settings", None);
                connect(set_item, "clicked", on_menu_open_display as *const c_void, ptr::null_mut());
                gtk_box_pack_start(content, set_item, 0, 0, 0);
            }
            "network" => {
                let cp = make_menu_item("ferrite-network-symbolic", "Copy IPv4", None);
                connect(cp, "clicked", on_menu_copy_ip as *const c_void, ptr::null_mut());
                gtk_box_pack_start(content, cp, 0, 0, 0);

                let net_drives = make_menu_item("ferrite-network-symbolic", "Network & Drives…", None);
                connect(net_drives, "clicked", on_menu_open_network as *const c_void, ptr::null_mut());
                gtk_box_pack_start(content, net_drives, 0, 0, 0);

                gtk_box_pack_start(content, make_menu_sep(), 0, 0, 0);
                let sens = make_menu_item("ferrite-sensors-symbolic", "System Sensors", None);
                connect(sens, "clicked", on_menu_open_sensors as *const c_void, ptr::null_mut());
                gtk_box_pack_start(content, sens, 0, 0, 0);
            }
            _ => {
                let live = yapyap::read_live_state();
                let tog = make_menu_item(
                    "ferrite-mic-symbolic",
                    if live.running { "Stop Dictation" } else { "Start Dictation" },
                    None,
                );
                connect(tog, "clicked", on_menu_yy_toggle as *const c_void, ptr::null_mut());
                gtk_box_pack_start(content, tog, 0, 0, 0);

                gtk_box_pack_start(content, make_menu_sep(), 0, 0, 0);
                let set_item = make_menu_item("ferrite-shortcuts-symbolic", "Dictation Settings", None);
                connect(set_item, "clicked", on_menu_open_dictation as *const c_void, ptr::null_mut());
                gtk_box_pack_start(content, set_item, 0, 0, 0);
            }
        }
    }
}

unsafe fn run_loop(st_ptr: *mut PopoverState) {
    unsafe {
        let sv = st_ptr as *mut c_void;
        let window = (*st_ptr).window;
        connect(window, "draw", on_callout_draw as *const c_void, sv);
        connect(window, "destroy", on_popover_destroy as *const c_void, sv);
        connect(window, "key-press-event", on_popover_key as *const c_void, sv);
        connect(window, "focus-out-event", on_popover_focus_out as *const c_void, sv);
        connect(window, "scroll-event", on_window_scroll as *const c_void, sv);
        connect(window, "enter-notify-event", on_window_enter as *const c_void, sv);
        connect(window, "leave-notify-event", on_window_leave as *const c_void, sv);
        g_timeout_add(60, on_popover_tick, sv);
        g_timeout_add(1000, on_popover_slow_tick, sv);
        gtk_widget_show_all(window);
        gtk_main();
        drop(Box::from_raw(st_ptr));
    }
}
