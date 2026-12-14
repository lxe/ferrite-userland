//! Sleek Ferrite-Obsidian OKLCH GTK4 + `gtk4-layer-shell` callout-triangle tray popovers & context menus.
//!
//! - `--popover sound|brightness`      : Ultra-clean interactive pill gauge
//! - `--popover network|dictation`     : Compact status & toggle callout card
//! - `--menu sound|brightness|network|dictation` : Clean sectioned context menu
//! - `--anchor-right <px>`             : Distance from right screen edge to icon center (aligns beak apex)
//! - `--hover` / `--hud`               : Non-focus-stealing hover/scroll mode

use crate::audio::{self, VolumeState};
use crate::ddc::{self, DdcMonitor};
use crate::network::{self, NetworkInfo};
use crate::yapyap;
use ferrite_ui::{init_ferrite_env, init_ferrite_theme};
use gtk4::cairo;
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::{Cell, RefCell};
use std::env;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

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

button.fp-icon-btn {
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

button.fp-icon-btn:hover {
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

fn spawn_detached(args: &[&str]) {
    let exe = env::current_exe().unwrap_or_else(|_| "ferrite-settings".into());
    let _ = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[allow(clippy::too_many_arguments)]
fn callout_squircle_path(
    cr: &cairo::Context,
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

    cr.new_path();
    cr.move_to(x + p, y);
    cr.line_to(x + w - p, y);
    cr.curve_to(x + w - k, y, x + w, y + k, x + w, y + p);
    cr.line_to(x + w, by - p);
    cr.curve_to(x + w, by - k, x + w - k, by, x + w - p, by);
    cr.line_to(bcx + hw, by);
    cr.curve_to(
        bcx + hw * 0.54,
        by,
        bcx + 3.4,
        by + beak_h * 0.70,
        bcx + 1.45,
        by + beak_h - 0.85,
    );
    cr.curve_to(
        bcx + 0.55,
        by + beak_h + 0.15,
        bcx - 0.55,
        by + beak_h + 0.15,
        bcx - 1.45,
        by + beak_h - 0.85,
    );
    cr.curve_to(
        bcx - 3.4,
        by + beak_h * 0.70,
        bcx - hw * 0.54,
        by,
        bcx - hw,
        by,
    );
    cr.line_to(x + p, by);
    cr.curve_to(x + k, by, x, by - k, x, by - p);
    cr.line_to(x, y + p);
    cr.curve_to(x, y + k, x + k, y, x + p, y);
    cr.close_path();
}

fn draw_pill_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64) {
    let r = (h * 0.5).min(w * 0.5).max(0.0);
    cr.new_path();
    cr.arc(
        x + w - r,
        y + r,
        r,
        -std::f64::consts::FRAC_PI_2,
        std::f64::consts::FRAC_PI_2,
    );
    cr.arc(
        x + r,
        y + r,
        r,
        std::f64::consts::FRAC_PI_2,
        3.0 * std::f64::consts::FRAC_PI_2,
    );
    cr.close_path();
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PopoverMode {
    Click,
    Hover,
    Hud,
}

struct PopoverState {
    tag: String,
    kind: String,
    is_menu: bool,
    mode: PopoverMode,
    anchor_right: i32,
    right_margin: i32,
    window: gtk4::ApplicationWindow,
    opened_at: Instant,
    last_activity: Cell<Instant>,
    pointer_inside: Cell<bool>,
    bar_hovering: Cell<bool>,
    suppress_signals: Cell<bool>,

    gauge_area: RefCell<Option<gtk4::DrawingArea>>,
    gauge_val: Cell<f64>,
    gauge_available: Cell<bool>,
    gauge_muted: Cell<bool>,
    gauge_hovered: Cell<bool>,
    gauge_dragging: Cell<bool>,
    gauge_is_amber: bool,
    val_lbl: RefCell<Option<gtk4::Label>>,
    mute_btn: RefCell<Option<gtk4::Button>>,

    vol_state: Cell<VolumeState>,
    mix_card: Cell<Option<u32>>,

    ddc_bus: RefCell<String>,
    ddc_name: RefCell<String>,
    ddc_bright_max: Cell<u16>,
    ddc_probe_busy: Arc<AtomicBool>,
    ddc_probe_result: Arc<Mutex<Option<Option<DdcMonitor>>>>,
    ddc_pending_bright: Arc<Mutex<Option<(String, String, u16, u16)>>>,
    ddc_writer_running: Arc<AtomicBool>,

    net_widgets: RefCell<Option<(gtk4::Label, gtk4::Label, gtk4::Label, gtk4::Label, gtk4::Label)>>,
    last_net: Cell<Option<(Instant, u64, u64)>>,

    yy_widgets: RefCell<Option<(gtk4::Label, gtk4::Switch)>>,
    yy_toggling: Arc<AtomicBool>,
}

impl PopoverState {
    fn update_mute_icon(&self) {
        let Some(ref btn) = *self.mute_btn.borrow() else {
            return;
        };
        let vol = self.vol_state.get();
        let muted = vol.muted || vol.pct == 0;
        btn.set_icon_name(if muted {
            "ferrite-sound-muted-symbolic"
        } else {
            "ferrite-sound-symbolic"
        });
        if muted {
            btn.add_css_class("fp-icon-muted");
        } else {
            btn.remove_css_class("fp-icon-muted");
        }
    }

    fn apply_gauge_fraction(&self, frac: f64) {
        if !self.gauge_available.get() {
            return;
        }
        let f = frac.clamp(0.0, 1.0);
        self.gauge_val.set(f);
        self.last_activity.set(Instant::now());
        let pct = (f * 100.0).round() as u32;

        if self.kind == "sound" {
            let muted = pct == 0;
            let mut vol = self.vol_state.get();
            audio::apply_volume(vol, self.mix_card.get(), pct, muted);
            vol.pct = pct;
            vol.muted = muted;
            self.vol_state.set(vol);
            self.gauge_muted.set(muted);
            if let Some(ref lbl) = *self.val_lbl.borrow() {
                lbl.set_text(&format!("{pct}%"));
            }
            self.update_mute_icon();
        } else if self.kind == "brightness" {
            let bus = self.ddc_bus.borrow().clone();
            if !bus.is_empty() {
                let name = self.ddc_name.borrow().clone();
                let max = self.ddc_bright_max.get().max(1);
                let raw = ((pct * max as u32 + 50) / 100).min(max as u32) as u16;
                if let Some(ref lbl) = *self.val_lbl.borrow() {
                    lbl.set_text(&format!("{pct}%"));
                }
                ddc::write_state_cache(&bus, &name, raw, max);
                if let Ok(mut g) = self.ddc_pending_bright.lock() {
                    *g = Some((bus, name, raw, max));
                }
                self.ensure_ddc_writer_thread();
            }
        }

        if let Some(ref da) = *self.gauge_area.borrow() {
            da.queue_draw();
        }
    }

    fn ensure_ddc_writer_thread(&self) {
        if self.ddc_writer_running.swap(true, Ordering::AcqRel) {
            return;
        }
        let pend = self.ddc_pending_bright.clone();
        let running = self.ddc_writer_running.clone();
        thread::spawn(move || loop {
            if let Some((bus, name, val, max)) = pend.lock().ok().and_then(|mut g| g.take()) {
                if ddc::set_vcp(&bus, ddc::VCP_BRIGHTNESS, val).is_ok() {
                    ddc::write_state_cache(&bus, &name, val, max);
                }
            } else {
                thread::sleep(Duration::from_millis(30));
                if !pend.lock().map(|g| g.is_some()).unwrap_or(false) {
                    running.store(false, Ordering::Release);
                    break;
                }
            }
        });
    }

    fn start_ddc_probe(&self) {
        if self.ddc_probe_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let busy = self.ddc_probe_busy.clone();
        let res = self.ddc_probe_result.clone();
        thread::spawn(move || {
            let mon = ddc::probe_primary_monitor();
            if let Ok(mut g) = res.lock() {
                *g = Some(mon);
            }
            busy.store(false, Ordering::Release);
        });
    }

    fn refresh_network(&self) {
        let Some((ref dot, ref iface_lbl, ref ip_lbl, ref dns_lbl, ref rate_lbl)) =
            *self.net_widgets.borrow()
        else {
            return;
        };
        let info: NetworkInfo = network::read_primary_network();
        set_dot_class(dot, if info.connected { "fp-dot-ok" } else { "fp-dot-rec" });
        let iface_str = match info.speed_mbps {
            Some(sp) if sp >= 1000 && sp % 1000 == 0 => {
                format!("{} · {} Gb/s", info.iface, sp / 1000)
            }
            Some(sp) => format!("{} · {} Mb/s", info.iface, sp),
            None => format!("{} · {}", info.iface, info.operstate),
        };
        iface_lbl.set_text(&iface_str);
        ip_lbl.set_text(if info.ipv4.is_empty() { "—" } else { &info.ipv4 });
        let dns_s = if info.dns.is_empty() {
            "—".into()
        } else {
            format!(
                "DNS {}",
                info.dns.iter().take(2).cloned().collect::<Vec<_>>().join(", ")
            )
        };
        dns_lbl.set_text(&dns_s);

        let now = Instant::now();
        if let Some((prev_t, prev_rx, prev_tx)) = self.last_net.get() {
            let dt = now.duration_since(prev_t).as_secs_f64().max(0.1);
            let drx = info.rx_bytes.saturating_sub(prev_rx) as f64 / dt;
            let dtx = info.tx_bytes.saturating_sub(prev_tx) as f64 / dt;
            rate_lbl.set_text(&format!(
                "↓ {}  ↑ {}",
                network::format_rate(drx),
                network::format_rate(dtx)
            ));
        } else {
            rate_lbl.set_text("↓ 0 B/s  ↑ 0 B/s");
        }
        self.last_net.set(Some((now, info.rx_bytes, info.tx_bytes)));
    }

    fn refresh_dictation(&self) {
        let Some((ref dot, ref sw)) = *self.yy_widgets.borrow() else {
            return;
        };
        let live = yapyap::read_live_state();
        if live.recording {
            set_dot_class(dot, "fp-dot-rec");
        } else if live.transcribing {
            set_dot_class(dot, "fp-dot-warn");
        } else if live.running {
            set_dot_class(dot, "fp-dot-ok");
        } else {
            set_dot_class(dot, "fp-dot-muted");
        }
        if !self.yy_toggling.load(Ordering::Acquire) {
            self.suppress_signals.set(true);
            sw.set_active(live.running);
            self.suppress_signals.set(false);
        }
    }
}

fn set_dot_class(w: &gtk4::Label, cls: &str) {
    for c in ["fp-dot-ok", "fp-dot-rec", "fp-dot-warn", "fp-dot-muted"] {
        w.remove_css_class(c);
    }
    w.add_css_class(cls);
}

fn make_menu_item(icon_name: &str, label: &str, dot_state: Option<bool>) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("fp-menu-item");
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 9);
    if !icon_name.is_empty() {
        let ico = gtk4::Image::from_icon_name(icon_name);
        ico.set_pixel_size(14);
        row.append(&ico);
    } else if let Some(active) = dot_state {
        let dot = gtk4::Label::new(Some("●"));
        dot.add_css_class(if active {
            "fp-menu-dot-on"
        } else {
            "fp-menu-dot-off"
        });
        row.append(&dot);
    }
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_hexpand(true);
    lbl.set_ellipsize(pango::EllipsizeMode::End);
    row.append(&lbl);
    btn.set_child(Some(&row));
    btn
}

fn make_menu_sep() -> gtk4::Box {
    let sep = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    sep.add_css_class("fp-menu-sep");
    sep
}

fn setup_gauge_widget(st: &Rc<PopoverState>) -> gtk4::DrawingArea {
    let da = gtk4::DrawingArea::new();
    da.set_size_request(140, 28);
    da.set_hexpand(true);

    let st_draw = st.clone();
    da.set_draw_func(move |_da, cr, width, height| {
        let aw = width as f64;
        let ah = height as f64;
        if aw < 24.0 || ah < 10.0 {
            return;
        }
        let pad_x = 6.0;
        let track_w = (aw - 2.0 * pad_x).max(8.0);
        let track_h = if st_draw.gauge_hovered.get() || st_draw.gauge_dragging.get() {
            8.0
        } else {
            6.5
        };
        let ty = (ah - track_h) * 0.5;
        let frac = st_draw.gauge_val.get().clamp(0.0, 1.0);
        let avail = st_draw.gauge_available.get();
        let muted = st_draw.gauge_muted.get();

        // Track
        draw_pill_rect(cr, pad_x, ty, track_w, track_h);
        cr.set_source_rgba(0.055, 0.063, 0.086, 0.95);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        let _ = cr.stroke();

        // Active fill
        if avail && frac > 0.005 {
            let fill_w = (track_w * frac).max(track_h);
            draw_pill_rect(cr, pad_x, ty, fill_w, track_h);
            if muted {
                cr.set_source_rgba(0.961, 0.412, 0.510, 0.48);
                let _ = cr.fill();
            } else if st_draw.gauge_is_amber {
                let pat = cairo::LinearGradient::new(pad_x, 0.0, pad_x + track_w, 0.0);
                pat.add_color_stop_rgba(0.0, 0.949, 0.725, 0.286, 0.96);
                pat.add_color_stop_rgba(1.0, 1.0, 0.855, 0.520, 0.98);
                let _ = cr.set_source(&pat);
                let _ = cr.fill();
            } else {
                let pat = cairo::LinearGradient::new(pad_x, 0.0, pad_x + track_w, 0.0);
                pat.add_color_stop_rgba(0.0, 0.80, 0.82, 0.87, 0.95);
                pat.add_color_stop_rgba(1.0, 0.945, 0.953, 0.973, 0.98);
                let _ = cr.set_source(&pat);
                let _ = cr.fill();
            }
        }

        // Knob
        if avail {
            let knob_x = pad_x + track_w * frac;
            let knob_r = if st_draw.gauge_dragging.get() {
                6.8
            } else if st_draw.gauge_hovered.get() {
                6.0
            } else {
                4.8
            };
            cr.new_path();
            cr.arc(knob_x, ah * 0.5 + 1.0, knob_r + 1.0, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.40);
            let _ = cr.fill();

            cr.new_path();
            cr.arc(knob_x, ah * 0.5, knob_r, 0.0, std::f64::consts::TAU);
            if muted {
                cr.set_source_rgba(0.961, 0.412, 0.510, 0.95);
            } else {
                cr.set_source_rgba(0.945, 0.953, 0.973, 1.0);
            }
            let _ = cr.fill();
        }
    });

    let frac_from_x = |w: &gtk4::DrawingArea, x: f64| -> f64 {
        let aw = w.width() as f64;
        let pad_x = 6.0;
        let track_w = (aw - 2.0 * pad_x).max(8.0);
        ((x - pad_x) / track_w).clamp(0.0, 1.0)
    };

    // Drag gesture for left-button scrub
    let drag = gtk4::GestureDrag::new();
    drag.set_button(1);
    let st_db = st.clone();
    let da_db = da.clone();
    let start_x = Rc::new(Cell::new(0.0));
    let sx1 = start_x.clone();
    drag.connect_drag_begin(move |_, x, _| {
        sx1.set(x);
        st_db.gauge_dragging.set(true);
        st_db.apply_gauge_fraction(frac_from_x(&da_db, x));
    });
    let st_du = st.clone();
    let da_du = da.clone();
    let sx2 = start_x.clone();
    drag.connect_drag_update(move |_, off_x, _| {
        if st_du.gauge_dragging.get() {
            st_du.apply_gauge_fraction(frac_from_x(&da_du, sx2.get() + off_x));
        }
    });
    let st_de = st.clone();
    let da_de = da.clone();
    drag.connect_drag_end(move |_, _, _| {
        st_de.gauge_dragging.set(false);
        da_de.queue_draw();
    });
    da.add_controller(drag);

    // Right-click switches seamlessly into the context menu
    let rclick = gtk4::GestureClick::new();
    rclick.set_button(3);
    let st_rc = st.clone();
    rclick.connect_pressed(move |_, _, _, _| {
        let anchor = st_rc.anchor_right.to_string();
        spawn_detached(&["--menu", &st_rc.kind, "--anchor-right", &anchor]);
        st_rc.window.close();
    });
    da.add_controller(rclick);

    // Hover feedback
    let mot = gtk4::EventControllerMotion::new();
    let st_me = st.clone();
    let da_me = da.clone();
    mot.connect_enter(move |_, _, _| {
        st_me.gauge_hovered.set(true);
        da_me.queue_draw();
    });
    let st_ml = st.clone();
    let da_ml = da.clone();
    mot.connect_leave(move |_| {
        st_ml.gauge_hovered.set(false);
        da_ml.queue_draw();
    });
    da.add_controller(mot);

    *st.gauge_area.borrow_mut() = Some(da.clone());
    da
}

fn build_context_menu(content: &gtk4::Box, st: &Rc<PopoverState>) {
    match st.kind.as_str() {
        "sound" => {
            let cards = audio::parse_cards();
            let (outputs, _) = audio::parse_pcm_devices(&cards);
            let (_has_mix, target) = audio::read_mix_target();
            let mix_card = target
                .map(|(c, _)| c)
                .or_else(|| outputs.first().map(|p| p.card));
            let vol = audio::read_volume_state(mix_card);
            st.vol_state.set(vol);
            st.mix_card.set(mix_card);

            let m_item = make_menu_item(
                if vol.muted {
                    "ferrite-sound-symbolic"
                } else {
                    "ferrite-sound-muted-symbolic"
                },
                if vol.muted { "Unmute" } else { "Mute" },
                None,
            );
            let st_m = st.clone();
            m_item.connect_clicked(move |_| {
                let v = st_m.vol_state.get();
                let new_muted = !v.muted;
                let pct = if !new_muted && v.pct == 0 { 50 } else { v.pct };
                audio::apply_volume(v, st_m.mix_card.get(), pct, new_muted);
                st_m.window.close();
            });
            content.append(&m_item);

            if !outputs.is_empty() {
                content.append(&make_menu_sep());
                let sec = gtk4::Label::new(Some("OUTPUT"));
                sec.add_css_class("fp-menu-sec");
                sec.set_halign(gtk4::Align::Start);
                content.append(&sec);
                let cur_spec = target
                    .map(|(c, d)| format!("{c},{d}"))
                    .unwrap_or_else(|| outputs[0].spec());
                let slice: Vec<_> = outputs.iter().take(4).collect();
                for p in &slice {
                    let active = p.spec() == cur_spec;
                    let dup = slice.iter().filter(|o| o.card_name == p.card_name).count() > 1;
                    let label = if dup {
                        let sub = p.pcm_name.trim();
                        let short_sub = sub
                            .strip_prefix("USB Audio (")
                            .and_then(|s| s.strip_suffix(')'))
                            .unwrap_or(sub);
                        if !short_sub.is_empty() && !short_sub.eq_ignore_ascii_case(&p.card_name) {
                            format!("{} · {}", p.card_name, short_sub)
                        } else {
                            format!("{} ({})", p.card_name, p.spec())
                        }
                    } else {
                        p.card_name.clone()
                    };
                    let item = make_menu_item("", &label, Some(active));
                    let spec = p.spec();
                    let w = st.window.clone();
                    item.connect_clicked(move |_| {
                        let _ = audio::set_mix_target(&spec);
                        w.close();
                    });
                    content.append(&item);
                }
            }

            content.append(&make_menu_sep());
            let set_item = make_menu_item("ferrite-sound-symbolic", "Sound Settings", None);
            let w = st.window.clone();
            set_item.connect_clicked(move |_| {
                spawn_detached(&["--page", "sound"]);
                w.close();
            });
            content.append(&set_item);
        }
        "brightness" => {
            let rescan = make_menu_item("view-refresh-symbolic", "Rescan Monitor", None);
            let w1 = st.window.clone();
            rescan.connect_clicked(move |_| {
                spawn_detached(&["--ddc-probe"]);
                w1.close();
            });
            content.append(&rescan);

            content.append(&make_menu_sep());
            let set_item = make_menu_item("ferrite-display-symbolic", "Display Settings", None);
            let w2 = st.window.clone();
            set_item.connect_clicked(move |_| {
                spawn_detached(&["--page", "display"]);
                w2.close();
            });
            content.append(&set_item);
        }
        "network" => {
            let cp = make_menu_item("ferrite-network-symbolic", "Copy IPv4", None);
            let w1 = st.window.clone();
            cp.connect_clicked(move |_| {
                let info = network::read_primary_network();
                if !info.ipv4.is_empty() {
                    let _ = Command::new("wl-copy")
                        .arg(&info.ipv4)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }
                w1.close();
            });
            content.append(&cp);

            let net_drives = make_menu_item("ferrite-network-symbolic", "Network & Drives…", None);
            let w2 = st.window.clone();
            net_drives.connect_clicked(move |_| {
                spawn_detached(&["--page", "network"]);
                w2.close();
            });
            content.append(&net_drives);

            content.append(&make_menu_sep());
            let sens = make_menu_item("ferrite-sensors-symbolic", "System Sensors", None);
            let w3 = st.window.clone();
            sens.connect_clicked(move |_| {
                spawn_detached(&["--page", "sensors"]);
                w3.close();
            });
            content.append(&sens);
        }
        _ => {
            let live = yapyap::read_live_state();
            let tog = make_menu_item(
                "ferrite-mic-symbolic",
                if live.running {
                    "Stop Dictation"
                } else {
                    "Start Dictation"
                },
                None,
            );
            let w1 = st.window.clone();
            let running = live.running;
            tog.connect_clicked(move |_| {
                let _ = Command::new("ferrite-yapyap")
                    .arg(if running { "stop" } else { "start" })
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                w1.close();
            });
            content.append(&tog);

            content.append(&make_menu_sep());
            let set_item = make_menu_item("ferrite-shortcuts-symbolic", "Dictation Settings", None);
            let w2 = st.window.clone();
            set_item.connect_clicked(move |_| {
                spawn_detached(&["--page", "dictation"]);
                w2.close();
            });
            content.append(&set_item);
        }
    }
}

pub fn run_popover(kind_raw: &str, is_menu: bool, anchor_right: i32, mode: PopoverMode) {
    init_ferrite_env();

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

    let ipc_cell = Rc::new(RefCell::new(ipc_listener));
    let app = gtk4::Application::builder()
        .application_id("org.ferrite.Popover")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_startup(|_| {
        init_ferrite_theme();
        if let Some(display) = gdk::Display::default() {
            let prov = gtk4::CssProvider::new();
            prov.load_from_string(POPOVER_CSS);
            gtk4::style_context_add_provider_for_display(
                &display,
                &prov,
                gtk4::STYLE_PROVIDER_PRIORITY_USER,
            );
        }
    });

    let tag_c = tag.clone();
    let kind_s = kind.to_string();
    let ipc_act = ipc_cell.clone();
    app.connect_activate(move |app| {
        let card_w: i32 = if is_menu {
            248
        } else if kind_s == "sound" || kind_s == "brightness" {
            246
        } else {
            238
        };
        let win_w = card_w + (2.0 * SHADOW_X) as i32;
        let right_margin = (anchor_right - win_w / 2).max(2);

        let window = gtk4::ApplicationWindow::new(app);
        window.add_css_class("ferrite-popover");
        window.set_title(Some("Ferrite Quick Controls"));
        window.set_decorated(false);
        window.set_resizable(false);

        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_layer(Layer::Overlay);
            window.set_namespace(Some("ferrite-popover"));
            window.set_exclusive_zone(0);
            window.set_anchor(Edge::Bottom, true);
            window.set_anchor(Edge::Right, true);
            window.set_margin(Edge::Bottom, -10);
            window.set_margin(Edge::Right, right_margin);
            let kb = match mode {
                PopoverMode::Click => KeyboardMode::OnDemand,
                PopoverMode::Hover | PopoverMode::Hud => KeyboardMode::None,
            };
            window.set_keyboard_mode(kb);
        }

        // Overlay: Cairo callout-squircle + beak background under the content box
        let overlay = gtk4::Overlay::new();
        let bg = gtk4::DrawingArea::new();
        bg.set_hexpand(true);
        bg.set_vexpand(true);

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        outer.set_margin_top(SHADOW_TOP as i32);
        outer.set_margin_bottom((BEAK_H + SHADOW_BOT) as i32);
        outer.set_margin_start(SHADOW_X as i32);
        outer.set_margin_end(SHADOW_X as i32);
        outer.set_size_request(card_w, -1);

        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        outer.append(&content);
        overlay.set_child(Some(&outer));
        overlay.add_overlay(&bg);
        overlay.set_measure_overlay(&bg, false);
        // Put bg BEHIND outer so widgets sit above it and receive clicks cleanly
        // Wait: GTK4 Overlay draws overlays ON TOP of main child! So make `bg` the main child
        // and `outer` the measured overlay (or set_can_target(false) on bg? No, overlays draw on top!).
        overlay.remove_overlay(&bg);
        overlay.set_child(Some(&bg));
        overlay.add_overlay(&outer);
        overlay.set_measure_overlay(&outer, true);
        window.set_child(Some(&overlay));

        let now = Instant::now();
        let st = Rc::new(PopoverState {
            tag: tag_c.clone(),
            kind: kind_s.clone(),
            is_menu,
            mode,
            anchor_right,
            right_margin,
            window: window.clone(),
            opened_at: now,
            last_activity: Cell::new(now),
            pointer_inside: Cell::new(false),
            bar_hovering: Cell::new(mode == PopoverMode::Hover),
            suppress_signals: Cell::new(false),

            gauge_area: RefCell::new(None),
            gauge_val: Cell::new(0.0),
            gauge_available: Cell::new(false),
            gauge_muted: Cell::new(false),
            gauge_hovered: Cell::new(false),
            gauge_dragging: Cell::new(false),
            gauge_is_amber: kind_s == "brightness",
            val_lbl: RefCell::new(None),
            mute_btn: RefCell::new(None),

            vol_state: Cell::new(VolumeState {
                pct: 100,
                muted: false,
                via_proc: false,
                available: false,
            }),
            mix_card: Cell::new(None),

            ddc_bus: RefCell::new(String::new()),
            ddc_name: RefCell::new(String::new()),
            ddc_bright_max: Cell::new(100),
            ddc_probe_busy: Arc::new(AtomicBool::new(false)),
            ddc_probe_result: Arc::new(Mutex::new(None)),
            ddc_pending_bright: Arc::new(Mutex::new(None)),
            ddc_writer_running: Arc::new(AtomicBool::new(false)),

            net_widgets: RefCell::new(None),
            last_net: Cell::new(None),

            yy_widgets: RefCell::new(None),
            yy_toggling: Arc::new(AtomicBool::new(false)),
        });

        let st_bg = st.clone();
        bg.set_draw_func(move |_da, cr, width, height| {
            let aw = width as f64;
            let ah = height as f64;
            if aw < 30.0 || ah < 30.0 {
                return;
            }
            let x = SHADOW_X;
            let y = SHADOW_TOP;
            let cw = (aw - 2.0 * SHADOW_X).max(20.0);
            let ch = (ah - SHADOW_TOP - BEAK_H - SHADOW_BOT).max(20.0);
            let beak_cx = aw - (st_bg.anchor_right - st_bg.right_margin) as f64;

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
                cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
                let _ = cr.fill();
            }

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
            let fill_pat = cairo::LinearGradient::new(0.0, y, 0.0, y + ch + BEAK_H);
            fill_pat.add_color_stop_rgba(0.0, 0.125, 0.137, 0.176, 0.975);
            fill_pat.add_color_stop_rgba(1.0, 0.086, 0.098, 0.129, 0.98);
            let _ = cr.set_source(&fill_pat);
            let _ = cr.fill_preserve();

            let rim_pat = cairo::LinearGradient::new(0.0, y, 0.0, y + ch + BEAK_H);
            rim_pat.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, 0.17);
            rim_pat.add_color_stop_rgba(0.35, 1.0, 1.0, 1.0, 0.11);
            rim_pat.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.085);
            cr.set_line_width(1.0);
            let _ = cr.set_source(&rim_pat);
            let _ = cr.stroke();
        });

        if is_menu {
            content.add_css_class("fp-menu-wrap");
            build_context_menu(&content, &st);
        } else {
            match kind_s.as_str() {
                "sound" => {
                    content.add_css_class("fp-gauge-wrap");
                    let cards = audio::parse_cards();
                    let (outputs, _) = audio::parse_pcm_devices(&cards);
                    let (_has_mix, target) = audio::read_mix_target();
                    let mix_card = target
                        .map(|(c, _)| c)
                        .or_else(|| outputs.first().map(|p| p.card));
                    let vol = audio::read_volume_state(mix_card);
                    st.mix_card.set(mix_card);
                    st.vol_state.set(vol);
                    st.gauge_available.set(true);
                    st.gauge_val.set((vol.pct as f64) / 100.0);
                    st.gauge_muted.set(vol.muted);

                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let mute_btn = gtk4::Button::new();
                    mute_btn.add_css_class("fp-icon-btn");
                    *st.mute_btn.borrow_mut() = Some(mute_btn.clone());
                    st.update_mute_icon();

                    let st_m = st.clone();
                    mute_btn.connect_clicked(move |_| {
                        let mut v = st_m.vol_state.get();
                        let new_muted = !v.muted;
                        let target_pct = if !new_muted && v.pct == 0 { 50 } else { v.pct };
                        audio::apply_volume(v, st_m.mix_card.get(), target_pct, new_muted);
                        v.pct = target_pct;
                        v.muted = new_muted;
                        st_m.vol_state.set(v);
                        st_m.gauge_muted.set(new_muted);
                        st_m.gauge_val.set((target_pct as f64) / 100.0);
                        st_m.last_activity.set(Instant::now());
                        if let Some(ref lbl) = *st_m.val_lbl.borrow() {
                            lbl.set_text(&format!("{target_pct}%"));
                        }
                        st_m.update_mute_icon();
                        if let Some(ref da) = *st_m.gauge_area.borrow() {
                            da.queue_draw();
                        }
                    });

                    let da = setup_gauge_widget(&st);
                    let val_lbl = gtk4::Label::new(Some(&format!("{}%", vol.pct)));
                    val_lbl.add_css_class("fp-mono");
                    val_lbl.set_size_request(34, -1);
                    val_lbl.set_xalign(1.0);
                    *st.val_lbl.borrow_mut() = Some(val_lbl.clone());

                    row.append(&mute_btn);
                    row.append(&da);
                    row.append(&val_lbl);
                    content.append(&row);
                }
                "brightness" => {
                    content.add_css_class("fp-gauge-wrap");
                    let init_txt = if let Some((bus, name, cur, max)) = ddc::read_state_cache() {
                        *st.ddc_bus.borrow_mut() = bus;
                        *st.ddc_name.borrow_mut() = name;
                        let m = max.max(1);
                        st.ddc_bright_max.set(m);
                        let pct = ((cur as u32 * 100 + m as u32 / 2) / m as u32).min(100);
                        st.gauge_available.set(true);
                        st.gauge_val.set((pct as f64) / 100.0);
                        format!("{pct}%")
                    } else {
                        st.gauge_available.set(false);
                        "—".into()
                    };

                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let ico = gtk4::Image::from_icon_name("ferrite-brightness-symbolic");
                    ico.set_pixel_size(16);
                    ico.add_css_class(if st.gauge_available.get() {
                        "fp-icon-amber"
                    } else {
                        "fp-icon-dim"
                    });
                    ico.set_size_request(24, 28);

                    let da = setup_gauge_widget(&st);
                    let val_lbl = gtk4::Label::new(Some(&init_txt));
                    val_lbl.add_css_class("fp-mono");
                    val_lbl.set_size_request(34, -1);
                    val_lbl.set_xalign(1.0);
                    *st.val_lbl.borrow_mut() = Some(val_lbl.clone());

                    row.append(&ico);
                    row.append(&da);
                    row.append(&val_lbl);
                    content.append(&row);

                    if st.ddc_bus.borrow().is_empty() {
                        st.start_ddc_probe();
                    }
                }
                "network" => {
                    content.add_css_class("fp-card");
                    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 7);
                    top.add_css_class("fp-row-first");
                    let dot = gtk4::Label::new(Some("●"));
                    dot.add_css_class("fp-dot-ok");
                    let iface_lbl = gtk4::Label::new(Some("—"));
                    iface_lbl.add_css_class("fp-title");
                    iface_lbl.set_halign(gtk4::Align::Start);
                    iface_lbl.set_hexpand(true);
                    let ip_lbl = gtk4::Label::new(Some("—"));
                    ip_lbl.add_css_class("fp-mono");
                    top.append(&dot);
                    top.append(&iface_lbl);
                    top.append(&ip_lbl);
                    content.append(&top);

                    let bot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    bot.add_css_class("fp-row");
                    let dns_lbl = gtk4::Label::new(Some("—"));
                    dns_lbl.add_css_class("fp-sub");
                    dns_lbl.set_halign(gtk4::Align::Start);
                    dns_lbl.set_hexpand(true);
                    let rate_lbl = gtk4::Label::new(Some("↓ 0 B/s  ↑ 0 B/s"));
                    rate_lbl.add_css_class("fp-mono-dim");
                    bot.append(&dns_lbl);
                    bot.append(&rate_lbl);
                    content.append(&bot);

                    *st.net_widgets.borrow_mut() = Some((dot, iface_lbl, ip_lbl, dns_lbl, rate_lbl));
                    st.refresh_network();
                }
                _ => {
                    content.add_css_class("fp-card");
                    let cfg = yapyap::load_config();
                    let live = yapyap::read_live_state();

                    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    top.add_css_class("fp-row-first");
                    let ico = gtk4::Image::from_icon_name("ferrite-mic-symbolic");
                    ico.set_pixel_size(15);
                    let ttl = gtk4::Label::new(Some("YapYap"));
                    ttl.add_css_class("fp-title");
                    let dot = gtk4::Label::new(Some("●"));
                    dot.add_css_class("fp-dot-muted");
                    dot.set_halign(gtk4::Align::Start);
                    dot.set_hexpand(true);
                    let sw = gtk4::Switch::new();
                    sw.set_active(live.running);
                    sw.set_valign(gtk4::Align::Center);
                    top.append(&ico);
                    top.append(&ttl);
                    top.append(&dot);
                    top.append(&sw);
                    content.append(&top);

                    let bot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    bot.add_css_class("fp-row");
                    let chord = yapyap::format_chord_human(&cfg.hotkey_chord);
                    let cap = gtk4::Label::new(Some(&chord));
                    cap.add_css_class("fp-keycap");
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
                    let host_lbl = gtk4::Label::new(Some(&host));
                    host_lbl.add_css_class("fp-sub");
                    host_lbl.set_halign(gtk4::Align::End);
                    host_lbl.set_hexpand(true);
                    host_lbl.set_ellipsize(pango::EllipsizeMode::End);
                    bot.append(&cap);
                    bot.append(&host_lbl);
                    content.append(&bot);

                    *st.yy_widgets.borrow_mut() = Some((dot.clone(), sw.clone()));
                    st.refresh_dictation();

                    let st_yy = st.clone();
                    sw.connect_state_set(move |_, want_on| {
                        if st_yy.suppress_signals.get() {
                            return glib::Propagation::Proceed;
                        }
                        st_yy.yy_toggling.store(true, Ordering::Release);
                        if let Some((ref d, _)) = *st_yy.yy_widgets.borrow() {
                            set_dot_class(d, "fp-dot-warn");
                        }
                        let flag = st_yy.yy_toggling.clone();
                        thread::spawn(move || {
                            let _ = yapyap::run_ctl(&[if want_on { "start" } else { "stop" }]);
                            flag.store(false, Ordering::Release);
                        });
                        glib::Propagation::Proceed
                    });
                }
            }
        }

        // Window controllers: Escape, scroll wheel, hover enter/leave, click-mode focus out
        let key_ctl = gtk4::EventControllerKey::new();
        let w_esc = window.clone();
        key_ctl.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                w_esc.close();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctl);

        let scroll_ctl = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
        let st_scr = st.clone();
        scroll_ctl.connect_scroll(move |_, _, dy| {
            if !st_scr.gauge_available.get() {
                return glib::Propagation::Proceed;
            }
            let delta = if dy < -0.01 {
                0.05
            } else if dy > 0.01 {
                -0.05
            } else {
                0.0
            };
            if delta != 0.0 {
                st_scr.apply_gauge_fraction(st_scr.gauge_val.get() + delta);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(scroll_ctl);

        let mot_win = gtk4::EventControllerMotion::new();
        let st_we = st.clone();
        mot_win.connect_enter(move |_, _, _| {
            st_we.pointer_inside.set(true);
            st_we.last_activity.set(Instant::now());
        });
        let st_wl = st.clone();
        mot_win.connect_leave(move |_| {
            st_wl.pointer_inside.set(false);
            st_wl.last_activity.set(Instant::now());
        });
        window.add_controller(mot_win);

        let st_foc = st.clone();
        window.connect_is_active_notify(move |w| {
            if !w.is_active()
                && st_foc.mode == PopoverMode::Click
                && st_foc.opened_at.elapsed() >= Duration::from_millis(240)
            {
                w.close();
            }
        });

        // 60ms tick: IPC + live sound/DDC sync + hover/HUD auto-dismiss
        let st_t = st.clone();
        let ipc_t = ipc_act.clone();
        glib::timeout_add_local(Duration::from_millis(60), move || {
            if let Some(ref listener) = *ipc_t.borrow() {
                while let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(60)));
                    let mut buf = [0u8; 96];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).trim().to_string();

                    if req == "bar-leave" {
                        st_t.bar_hovering.set(false);
                        st_t.last_activity.set(Instant::now());
                        let _ = stream.write_all(b"ok");
                        continue;
                    }
                    if req == "bar-enter" {
                        st_t.bar_hovering.set(true);
                        st_t.last_activity.set(Instant::now());
                        let _ = stream.write_all(b"ok");
                        continue;
                    }
                    if let Some(keep_tag) = req.strip_prefix("keep:") {
                        if keep_tag == st_t.tag {
                            st_t.bar_hovering.set(true);
                            st_t.last_activity.set(Instant::now());
                            let _ = stream.write_all(b"kept");
                            continue;
                        }
                        let _ = stream.write_all(b"diff");
                        let _ = stream.flush();
                        st_t.window.close();
                        return glib::ControlFlow::Break;
                    }
                    let same = req == st_t.tag;
                    let _ = stream.write_all(if same { b"same" } else { b"diff" });
                    let _ = stream.flush();
                    st_t.window.close();
                    return glib::ControlFlow::Break;
                }
            }

            if !st_t.is_menu && !st_t.gauge_dragging.get() {
                if st_t.kind == "sound" {
                    let live = audio::read_volume_state(st_t.mix_card.get());
                    let cur = st_t.vol_state.get();
                    if live.pct != cur.pct || live.muted != cur.muted {
                        st_t.vol_state.set(live);
                        st_t.gauge_val.set((live.pct as f64) / 100.0);
                        st_t.gauge_muted.set(live.muted);
                        st_t.last_activity.set(Instant::now());
                        if let Some(ref lbl) = *st_t.val_lbl.borrow() {
                            lbl.set_text(&format!("{}%", live.pct));
                        }
                        st_t.update_mute_icon();
                        if let Some(ref da) = *st_t.gauge_area.borrow() {
                            da.queue_draw();
                        }
                    }
                } else if st_t.kind == "brightness" {
                    if let Some((bus, name, cur, max)) = ddc::read_state_cache() {
                        let m = max.max(1);
                        let pct = ((cur as u32 * 100 + m as u32 / 2) / m as u32).min(100);
                        let new_f = (pct as f64) / 100.0;
                        if (new_f - st_t.gauge_val.get()).abs() > 0.005
                            || !st_t.gauge_available.get()
                        {
                            *st_t.ddc_bus.borrow_mut() = bus;
                            *st_t.ddc_name.borrow_mut() = name;
                            st_t.ddc_bright_max.set(m);
                            st_t.gauge_available.set(true);
                            st_t.gauge_val.set(new_f);
                            st_t.last_activity.set(Instant::now());
                            if let Some(ref lbl) = *st_t.val_lbl.borrow() {
                                lbl.set_text(&format!("{pct}%"));
                            }
                            if let Some(ref da) = *st_t.gauge_area.borrow() {
                                da.queue_draw();
                            }
                        }
                    }
                }
            }

            if let Some(mon_opt) = st_t.ddc_probe_result.lock().ok().and_then(|mut g| g.take()) {
                if let Some(mon) = mon_opt {
                    *st_t.ddc_bus.borrow_mut() = mon.bus_path;
                    *st_t.ddc_name.borrow_mut() = mon.bus_name;
                    if let Some(b) = mon.brightness {
                        let m = b.max.max(1);
                        st_t.ddc_bright_max.set(m);
                        let user_touched = st_t.gauge_dragging.get()
                            || st_t
                                .ddc_pending_bright
                                .lock()
                                .ok()
                                .is_some_and(|g| g.is_some());
                        if !user_touched {
                            let pct = ((b.current as u32 * 100 + m as u32 / 2) / m as u32).min(100);
                            st_t.gauge_available.set(true);
                            st_t.gauge_val.set((pct as f64) / 100.0);
                            if let Some(ref lbl) = *st_t.val_lbl.borrow() {
                                lbl.set_text(&format!("{pct}%"));
                            }
                            if let Some(ref da) = *st_t.gauge_area.borrow() {
                                da.queue_draw();
                            }
                        }
                    }
                }
            }

            if !st_t.pointer_inside.get() && !st_t.gauge_dragging.get() {
                match st_t.mode {
                    PopoverMode::Hover => {
                        if !st_t.bar_hovering.get()
                            && st_t.last_activity.get().elapsed() > Duration::from_millis(340)
                        {
                            st_t.window.close();
                            return glib::ControlFlow::Break;
                        }
                    }
                    PopoverMode::Hud => {
                        if st_t.last_activity.get().elapsed() > Duration::from_millis(1500) {
                            st_t.window.close();
                            return glib::ControlFlow::Break;
                        }
                    }
                    PopoverMode::Click => {}
                }
            }

            glib::ControlFlow::Continue
        });

        // 1s slow tick: network throughput / YapYap live status
        let st_slow = st.clone();
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if !st_slow.is_menu {
                if st_slow.kind == "network" {
                    st_slow.refresh_network();
                } else if st_slow.kind == "dictation" {
                    st_slow.refresh_dictation();
                }
            }
            glib::ControlFlow::Continue
        });

        window.present();
    });

    app.run_with_args::<&str>(&[]);

    {
        use std::os::unix::fs::MetadataExt;
        let cur_ino = std::fs::metadata(&sock_path).ok().map(|m| m.ino());
        if cur_ino.is_some() && cur_ino == my_sock_ino {
            let _ = std::fs::remove_file(&sock_path);
        }
    }
}
