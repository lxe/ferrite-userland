//! Sound (ALSA / FerriteMix output + live mic meter) and Dictation (YapYap) pages.

use super::{
    append_row, append_row_with_badge, make_dropdown, make_group, make_icon_btn, make_pill,
    make_status_banner, set_pill, show_banner, wrap_page,
};
use crate::audio;
use crate::yapyap::{self, DownloadProgress, WHISPER_MODELS};
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

pub fn build_sound_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Sound",
        Some("FerriteMix output volume, device routing, microphone gain, and live input meter."),
    );
    audio::silence_alsa_stderr();
    let status = make_status_banner();

    let cards = audio::parse_cards();
    let (outputs, captures) = audio::parse_pcm_devices(&cards);
    let (_has_mix, mix_target) = audio::read_mix_target();
    let mix_card = Rc::new(Cell::new(
        mix_target
            .map(|(c, _)| c)
            .or_else(|| outputs.first().map(|p| p.card)),
    ));
    let vol_state = Rc::new(Cell::new(audio::read_volume_state(mix_card.get())));

    // ---- Output ----
    let (g_out, w_out) = make_group("Output");

    let out_labels: Vec<String> = outputs
        .iter()
        .map(|p| format!("{} — {} ({},{})", p.card_name, p.pcm_name, p.card, p.device))
        .collect();
    let out_strs: Vec<&str> = out_labels.iter().map(|s| s.as_str()).collect();
    let cur_out_idx = mix_target
        .and_then(|(c, d)| outputs.iter().position(|p| p.card == c && p.device == d))
        .unwrap_or(0) as u32;
    let out_dd = if out_strs.is_empty() {
        make_dropdown(&["No playback devices"], 0)
    } else {
        make_dropdown(&out_strs, cur_out_idx)
    };
    let outputs_rc = Rc::new(outputs);
    let outs_c = outputs_rc.clone();
    let mc_c = mix_card.clone();
    let st_o = status.clone();
    out_dd.connect_selected_notify(move |dd| {
        if let Some(p) = outs_c.get(dd.selected() as usize) {
            if audio::set_mix_target(&p.spec()) {
                mc_c.set(Some(p.card));
                show_banner(&st_o, &format!("Output switched to {}", p.card_name), true);
            }
        }
    });
    append_row(&w_out, "Output Device", None, &out_dd, false);

    // Master volume + mute
    let vol_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    vol_box.set_valign(gtk4::Align::Center);
    let mute_btn = gtk4::ToggleButton::new();
    mute_btn.set_icon_name(if vol_state.get().muted {
        "ferrite-sound-muted-symbolic"
    } else {
        "ferrite-sound-symbolic"
    });
    mute_btn.add_css_class("flat");
    mute_btn.add_css_class("ferrite-tool-btn");
    mute_btn.set_valign(gtk4::Align::Center);
    mute_btn.set_active(vol_state.get().muted);

    let vol_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
    vol_scale.set_draw_value(false);
    vol_scale.set_size_request(260, -1);
    vol_scale.set_valign(gtk4::Align::Center);
    vol_scale.set_value(vol_state.get().pct as f64);

    let vol_lbl = gtk4::Label::new(Some(&format!("{}%", vol_state.get().pct)));
    vol_lbl.add_css_class("sh-slider-val");
    vol_lbl.set_xalign(1.0);
    vol_lbl.set_valign(gtk4::Align::Center);

    vol_box.append(&mute_btn);
    vol_box.append(&vol_scale);
    vol_box.append(&vol_lbl);
    append_row(&w_out, "Master Volume", None, &vol_box, true);

    let suppress_vol = Rc::new(Cell::new(false));
    {
        let vs = vol_state.clone();
        let mc = mix_card.clone();
        let vl = vol_lbl.clone();
        let mb = mute_btn.clone();
        let sup = suppress_vol.clone();
        vol_scale.connect_value_changed(move |s| {
            let pct = s.value().round() as u32;
            vl.set_text(&format!("{pct}%"));
            if sup.get() {
                return;
            }
            let muted = pct == 0;
            let mut v = vs.get();
            audio::apply_volume(v, mc.get(), pct, muted);
            v.pct = pct;
            v.muted = muted;
            vs.set(v);
            sup.set(true);
            mb.set_active(muted);
            mb.set_icon_name(if muted {
                "ferrite-sound-muted-symbolic"
            } else {
                "ferrite-sound-symbolic"
            });
            sup.set(false);
        });
    }
    {
        let vs = vol_state.clone();
        let mc = mix_card.clone();
        let sup = suppress_vol.clone();
        mute_btn.connect_toggled(move |b| {
            if sup.get() {
                return;
            }
            let muted = b.is_active();
            let mut v = vs.get();
            let pct = if !muted && v.pct == 0 { 50 } else { v.pct };
            audio::apply_volume(v, mc.get(), pct, muted);
            v.pct = pct;
            v.muted = muted;
            vs.set(v);
            b.set_icon_name(if muted {
                "ferrite-sound-muted-symbolic"
            } else {
                "ferrite-sound-symbolic"
            });
        });
    }

    let test_btn = make_icon_btn("audio-volume-high-symbolic", "Play L/R Test Chime");
    let test_busy = Rc::new(Cell::new(false));
    let tb_c = test_busy.clone();
    test_btn.connect_clicked(move |b| {
        if tb_c.replace(true) {
            return;
        }
        b.set_sensitive(false);
        let done = Arc::new(AtomicBool::new(false));
        let done_t = done.clone();
        audio::play_test_chime(move || done_t.store(true, Ordering::Release));
        let b_c = b.clone();
        let tb2 = tb_c.clone();
        glib::timeout_add_local(Duration::from_millis(80), move || {
            if done.load(Ordering::Acquire) {
                b_c.set_sensitive(true);
                tb2.set(false);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    });
    append_row(
        &w_out,
        "Speaker Test",
        Some("Plays a soft stereo chime on Left then Right channel."),
        &test_btn,
        true,
    );
    body.append(&g_out);

    // ---- Input / Microphone ----
    let (g_in, w_in) = make_group("Input & Microphone");
    let cap_target = audio::read_asound_capture_target();
    let cap_card = Rc::new(Cell::new(
        cap_target
            .map(|(c, _)| c)
            .or_else(|| captures.first().map(|p| p.card)),
    ));
    let mic_vol = Rc::new(Cell::new(audio::read_mic_volume_state(
        mix_card.get(),
        cap_card.get(),
    )));

    let cap_labels: Vec<String> = captures
        .iter()
        .map(|p| format!("{} — {} ({},{})", p.card_name, p.pcm_name, p.card, p.device))
        .collect();
    let cap_strs: Vec<&str> = cap_labels.iter().map(|s| s.as_str()).collect();
    let cur_cap_idx = cap_target
        .and_then(|(c, d)| captures.iter().position(|p| p.card == c && p.device == d))
        .unwrap_or(0) as u32;
    let cap_dd = if cap_strs.is_empty() {
        make_dropdown(&["No capture devices"], 0)
    } else {
        make_dropdown(&cap_strs, cur_cap_idx)
    };
    let captures_rc = Rc::new(captures);
    let cards_rc = Rc::new(cards);
    append_row(&w_in, "Input Device", None, &cap_dd, false);

    // Mic gain slider
    let mic_gain_packed = Arc::new(AtomicU32::new(audio::pack_mic_gain(
        mic_vol.get().pct,
        mic_vol.get().muted,
        mic_vol.get().available,
    )));
    let mic_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    mic_box.set_valign(gtk4::Align::Center);
    let mic_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
    mic_scale.set_draw_value(false);
    mic_scale.set_size_request(260, -1);
    mic_scale.set_valign(gtk4::Align::Center);
    mic_scale.set_value(mic_vol.get().pct as f64);
    let mic_lbl = gtk4::Label::new(Some(&format!("{}%", mic_vol.get().pct)));
    mic_lbl.add_css_class("sh-slider-val");
    mic_lbl.set_xalign(1.0);
    mic_lbl.set_valign(gtk4::Align::Center);
    mic_box.append(&mic_scale);
    mic_box.append(&mic_lbl);
    append_row(&w_in, "Input Gain", None, &mic_box, true);

    {
        let mv = mic_vol.clone();
        let mc = mix_card.clone();
        let cc = cap_card.clone();
        let ml = mic_lbl.clone();
        let gp = mic_gain_packed.clone();
        mic_scale.connect_value_changed(move |s| {
            let pct = s.value().round() as u32;
            ml.set_text(&format!("{pct}%"));
            let mut v = mv.get();
            let muted = pct == 0;
            audio::apply_mic_volume(v, mc.get(), cc.get(), pct, muted);
            v.pct = pct;
            v.muted = muted;
            mv.set(v);
            gp.store(audio::pack_mic_gain(pct, muted, v.available), Ordering::Release);
        });
    }

    // Live input level monitor
    let mon_stop: Rc<RefCell<Option<Arc<AtomicBool>>>> = Rc::new(RefCell::new(None));
    let mon_hear = Arc::new(AtomicBool::new(false));
    let mon_level = Arc::new(AtomicU32::new(0));
    let mon_status = Arc::new(Mutex::new(String::from("Idle")));

    let meter = gtk4::ProgressBar::new();
    meter.set_size_request(220, -1);
    meter.set_valign(gtk4::Align::Center);
    let mon_sw = gtk4::Switch::new();
    let hear_sw = gtk4::Switch::new();
    hear_sw.set_sensitive(false);

    let mon_ctrl = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    mon_ctrl.append(&meter);
    mon_ctrl.append(&mon_sw);
    append_row(
        &w_in,
        "Live Input Meter",
        Some("Monitor real-time microphone capture level."),
        &mon_ctrl,
        true,
    );
    append_row(
        &w_in,
        "Hear Myself (Loopback)",
        Some("Routes live mic input to output while meter is active."),
        &hear_sw,
        true,
    );

    let start_or_stop_mon = {
        let captures_rc = captures_rc.clone();
        let cap_dd = cap_dd.clone();
        let mon_stop = mon_stop.clone();
        let mon_hear = mon_hear.clone();
        let mon_level = mon_level.clone();
        let mon_status = mon_status.clone();
        let gp = mic_gain_packed.clone();
        let hear_sw = hear_sw.clone();
        let meter = meter.clone();
        Rc::new(move |enable: bool| {
            if let Some(old) = mon_stop.borrow_mut().take() {
                old.store(true, Ordering::Release);
            }
            mon_level.store(0, Ordering::Release);
            meter.set_fraction(0.0);
            hear_sw.set_sensitive(enable);
            if !enable {
                hear_sw.set_active(false);
                mon_hear.store(false, Ordering::Release);
                return;
            }
            if let Some(p) = captures_rc.get(cap_dd.selected() as usize) {
                let stop = Arc::new(AtomicBool::new(false));
                *mon_stop.borrow_mut() = Some(stop.clone());
                audio::spawn_mic_monitor(
                    p.card,
                    p.device,
                    stop,
                    mon_hear.clone(),
                    gp.clone(),
                    mon_level.clone(),
                    mon_status.clone(),
                );
            }
        })
    };

    let ssm_sw = start_or_stop_mon.clone();
    mon_sw.connect_state_set(move |_, active| {
        ssm_sw(active);
        glib::Propagation::Proceed
    });

    let mh_sw = mon_hear.clone();
    hear_sw.connect_state_set(move |_, active| {
        mh_sw.store(active, Ordering::Release);
        glib::Propagation::Proceed
    });

    {
        let caps = captures_rc.clone();
        let cards_c = cards_rc.clone();
        let cc = cap_card.clone();
        let st_i = status.clone();
        let mon_sw_c = mon_sw.clone();
        let ssm_c = start_or_stop_mon.clone();
        cap_dd.connect_selected_notify(move |dd| {
            if let Some(p) = caps.get(dd.selected() as usize) {
                audio::write_asound_capture_target(p.card, p.device, &cards_c);
                cc.set(Some(p.card));
                show_banner(&st_i, &format!("Input switched to {}", p.card_name), true);
                if mon_sw_c.is_active() {
                    ssm_c(true);
                }
            }
        });
    }

    // Stop mic thread automatically if page unmaps
    let ms_unmap = mon_stop.clone();
    let mon_sw_unmap = mon_sw.clone();
    scroll.connect_unmap(move |_| {
        if let Some(old) = ms_unmap.borrow_mut().take() {
            old.store(true, Ordering::Release);
        }
        mon_sw_unmap.set_active(false);
    });

    // Live poll: sync master volume from external changes + update mic meter bar
    let vs_poll = vol_state.clone();
    let mc_poll = mix_card.clone();
    let sup_poll = suppress_vol.clone();
    let vol_sc_poll = vol_scale.clone();
    let vol_lb_poll = vol_lbl.clone();
    let mb_poll = mute_btn.clone();
    let lvl_poll = mon_level.clone();
    let meter_poll = meter.clone();
    glib::timeout_add_local(Duration::from_millis(80), move || {
        let frac = (lvl_poll.load(Ordering::Relaxed) as f64 / 1000.0).clamp(0.0, 1.0);
        meter_poll.set_fraction(frac);
        let live = audio::read_volume_state(mc_poll.get());
        let cur = vs_poll.get();
        if live.pct != cur.pct || live.muted != cur.muted {
            vs_poll.set(live);
            sup_poll.set(true);
            vol_sc_poll.set_value(live.pct as f64);
            vol_lb_poll.set_text(&format!("{}%", live.pct));
            mb_poll.set_active(live.muted);
            mb_poll.set_icon_name(if live.muted {
                "ferrite-sound-muted-symbolic"
            } else {
                "ferrite-sound-symbolic"
            });
            sup_poll.set(false);
        }
        glib::ControlFlow::Continue
    });

    body.append(&g_in);
    body.append(&status);
    scroll
}

pub fn build_dictation_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Dictation",
        Some("YapYap push-to-talk speech-to-text daemon, local Whisper GPU, and remote endpoints."),
    );
    let cfg = Rc::new(RefCell::new(yapyap::load_config()));
    let status = make_status_banner();

    // ---- Daemon Status ----
    let (g_run, w_run) = make_group("YapYap Service");
    let state_pill = make_pill("Stopped", "neutral");
    let ctl_ico = gtk4::Image::from_icon_name("media-playback-start-symbolic");
    ctl_ico.set_pixel_size(14);
    ctl_ico.add_css_class("ferrite-btn-icon");
    let ctl_lbl = gtk4::Label::new(Some("Start"));
    let ctl_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    ctl_inner.set_halign(gtk4::Align::Center);
    ctl_inner.set_valign(gtk4::Align::Center);
    ctl_inner.append(&ctl_ico);
    ctl_inner.append(&ctl_lbl);
    let ctl_btn = gtk4::Button::new();
    ctl_btn.set_child(Some(&ctl_inner));
    ctl_btn.set_valign(gtk4::Align::Center);
    let is_running = Rc::new(Cell::new(false));
    append_row_with_badge(
        &w_run,
        "Dictation Daemon",
        Some("Hold your hotkey chord anywhere to dictate directly into the focused app."),
        &state_pill,
        &ctl_btn,
        false,
    );

    let last_lbl = gtk4::Label::new(Some("—"));
    last_lbl.add_css_class("sh-row-sub");
    last_lbl.set_ellipsize(pango::EllipsizeMode::End);
    last_lbl.set_max_width_chars(48);
    append_row(&w_run, "Last Transcript", None, &last_lbl, true);

    let autostart_sw = gtk4::Switch::new();
    autostart_sw.set_active(cfg.borrow().autostart);
    append_row(&w_run, "Start Automatically on Login", None, &autostart_sw, true);
    body.append(&g_run);

    let toggling = Arc::new(AtomicBool::new(false));
    {
        let tog = toggling.clone();
        let st_b = status.clone();
        let run_c = is_running.clone();
        ctl_btn.connect_clicked(move |b| {
            if tog.swap(true, Ordering::AcqRel) {
                return;
            }
            let want_stop = run_c.get();
            b.set_sensitive(false);
            let tog2 = tog.clone();
            let res_slot: Arc<Mutex<Option<(bool, String)>>> = Arc::new(Mutex::new(None));
            let res_t = res_slot.clone();
            thread::spawn(move || {
                let r = yapyap::run_ctl(&[if want_stop { "stop" } else { "start" }]);
                if let Ok(mut g) = res_t.lock() {
                    *g = Some(r);
                }
                tog2.store(false, Ordering::Release);
            });
            let b_c = b.clone();
            let st_c = st_b.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                if let Some((ok, msg)) = res_slot.lock().ok().and_then(|mut g| g.take()) {
                    b_c.set_sensitive(true);
                    if !msg.is_empty() {
                        show_banner(&st_c, &msg, ok);
                    }
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            });
        });
    }

    // ---- Hotkey & Behavior ----
    let (g_hk, w_hk) = make_group("Hotkey & Output");
    let chord_rc = Rc::new(RefCell::new(cfg.borrow().hotkey_chord.clone()));
    let ch_on_change = chord_rc.clone();
    let hotkey_btn = ferrite_ui::components::FerHotkeyButton::new(
        chord_rc.borrow().clone(),
        |kc| yapyap::evdev_key_from_xkb_keycode(kc).map(String::from),
        |keys| yapyap::format_chord_human(keys),
        move |keys| {
            *ch_on_change.borrow_mut() = keys.to_vec();
        },
    );
    append_row(
        &w_hk,
        "Push-to-Talk Chord",
        Some("Click to record a new key combination (Esc to cancel)."),
        &hotkey_btn.button,
        false,
    );

    let out_modes = ["type", "clipboard", "both"];
    let cur_om = out_modes
        .iter()
        .position(|m| *m == cfg.borrow().output_mode)
        .unwrap_or(0) as u32;
    let out_mode_dd = make_dropdown(&["Type into Focused App", "Copy to Clipboard", "Type & Copy"], cur_om);
    append_row(&w_hk, "Output Mode", None, &out_mode_dd, true);

    let duck_sw = gtk4::Switch::new();
    duck_sw.set_active(cfg.borrow().ducking_enabled);
    append_row(
        &w_hk,
        "Audio Ducking",
        Some("Lower system playback volume while recording."),
        &duck_sw,
        true,
    );
    body.append(&g_hk);

    // ---- Transcription Engine (Local vs Remote segmented toggle) ----
    let (g_eng, w_eng) = make_group("Transcription Engine");
    let is_local_rc = Rc::new(Cell::new(cfg.borrow().local_server_enabled));

    let model_labels: Vec<String> = WHISPER_MODELS
        .iter()
        .map(|m| {
            let inst = if yapyap::is_model_installed(m.id) {
                " ✓"
            } else {
                ""
            };
            format!("{}{inst}", m.label)
        })
        .collect();
    let model_strs: Vec<&str> = model_labels.iter().map(|s| s.as_str()).collect();
    let cur_m_idx = WHISPER_MODELS
        .iter()
        .position(|m| m.id == cfg.borrow().local_model)
        .unwrap_or(0) as u32;
    let model_dd = make_dropdown(&model_strs, cur_m_idx);
    let dl_btn = make_icon_btn("document-save-symbolic", "Download Model");
    let model_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    model_box.append(&model_dd);
    model_box.append(&dl_btn);

    let dl_bar = gtk4::ProgressBar::new();
    dl_bar.set_show_text(true);
    dl_bar.set_visible(false);
    let dl_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    dl_wrap.add_css_class("sh-well-row");
    dl_wrap.append(&dl_bar);
    dl_wrap.set_visible(false);

    let url_entry = gtk4::Entry::new();
    url_entry.set_text(&cfg.borrow().server_url);
    url_entry.set_size_request(340, -1);

    let tok_entry = gtk4::PasswordEntry::new();
    tok_entry.set_show_peek_icon(true);
    tok_entry.set_text(&cfg.borrow().server_token);
    tok_entry.set_size_request(340, -1);

    let lang_entry = gtk4::Entry::new();
    lang_entry.set_text(&cfg.borrow().server_language);
    lang_entry.set_size_request(120, -1);

    let act_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let test_btn = make_icon_btn("network-server-symbolic", "Test Connection");
    let save_btn = make_icon_btn("document-save-symbolic", "Save & Restart");
    save_btn.add_css_class("suggested-action");
    act_box.append(&test_btn);
    act_box.append(&save_btn);

    // Build rows first so the segmented toggle can show/hide Local vs Remote settings cleanly
    let mode_holder: Rc<RefCell<Option<gtk4::Box>>> = Rc::new(RefCell::new(None));
    let url_row_holder: Rc<RefCell<Option<gtk4::Box>>> = Rc::new(RefCell::new(None));
    let tok_row_holder: Rc<RefCell<Option<gtk4::Box>>> = Rc::new(RefCell::new(None));

    let init_mode_idx = if is_local_rc.get() { 0 } else { 1 };
    let is_local_cb = is_local_rc.clone();
    let mr_cb = mode_holder.clone();
    let ur_cb = url_row_holder.clone();
    let tr_cb = tok_row_holder.clone();
    let dl_cb = dl_wrap.clone();
    let tb_cb = test_btn.clone();
    let mode_seg = ferrite_ui::components::FerSegmentedControl::new(
        &["Local", "Remote"],
        init_mode_idx,
        move |idx| {
            let local = idx == 0;
            is_local_cb.set(local);
            if let Some(ref r) = *mr_cb.borrow() {
                r.set_visible(local);
            }
            if !local {
                dl_cb.set_visible(false);
            }
            if let Some(ref r) = *ur_cb.borrow() {
                r.set_visible(!local);
            }
            if let Some(ref r) = *tr_cb.borrow() {
                r.set_visible(!local);
            }
            tb_cb.set_visible(!local);
        },
    );

    append_row(&w_eng, "Engine Mode", None, &mode_seg.root, false);
    let model_row = append_row(&w_eng, "Local Whisper Model", None, &model_box, true);
    w_eng.append(&dl_wrap);
    let url_row = append_row(&w_eng, "Remote Server URL", None, &url_entry, true);
    let tok_row = append_row(&w_eng, "API Token", None, &tok_entry, true);
    append_row(&w_eng, "Language Code", Some("e.g. en, auto"), &lang_entry, true);
    append_row(&w_eng, "Configuration", None, &act_box, true);

    let init_local = is_local_rc.get();
    model_row.set_visible(init_local);
    url_row.set_visible(!init_local);
    tok_row.set_visible(!init_local);
    test_btn.set_visible(!init_local);
    *mode_holder.borrow_mut() = Some(model_row);
    *url_row_holder.borrow_mut() = Some(url_row);
    *tok_row_holder.borrow_mut() = Some(tok_row);

    let dl_prog = Arc::new(Mutex::new(DownloadProgress {
        active: false,
        fraction: 0.0,
        message: String::new(),
        done: None,
    }));
    {
        let prog = dl_prog.clone();
        let m_dd = model_dd.clone();
        let bar = dl_bar.clone();
        let wrap = dl_wrap.clone();
        let st_d = status.clone();
        dl_btn.connect_clicked(move |b| {
            let id = WHISPER_MODELS
                .get(m_dd.selected() as usize)
                .map(|m| m.id)
                .unwrap_or("base.en")
                .to_string();
            b.set_sensitive(false);
            wrap.set_visible(true);
            bar.set_visible(true);
            bar.set_text(Some("Starting download…"));
            let p_t = prog.clone();
            thread::spawn(move || yapyap::download_local_assets(&id, p_t));

            let p_p = prog.clone();
            let b_c = b.clone();
            let bar_c = bar.clone();
            let wrap_c = wrap.clone();
            let st_c = st_d.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                if let Ok(mut g) = p_p.lock() {
                    bar_c.set_fraction(g.fraction.clamp(0.0, 1.0));
                    bar_c.set_text(Some(&g.message));
                    if let Some(done) = g.done.take() {
                        b_c.set_sensitive(true);
                        wrap_c.set_visible(false);
                        match done {
                            Ok(m) => show_banner(&st_c, &m, true),
                            Err(e) => show_banner(&st_c, &e, false),
                        }
                        return glib::ControlFlow::Break;
                    }
                }
                glib::ControlFlow::Continue
            });
        });
    }

    {
        let u = url_entry.clone();
        let t = tok_entry.clone();
        let st_t = status.clone();
        test_btn.connect_clicked(move |b| {
            let url = u.text().to_string();
            let tok = t.text().to_string();
            b.set_sensitive(false);
            let res: Arc<Mutex<Option<Result<String, String>>>> = Arc::new(Mutex::new(None));
            let res_t = res.clone();
            thread::spawn(move || {
                let r = yapyap::test_server_connection(&url, &tok);
                if let Ok(mut g) = res_t.lock() {
                    *g = Some(r);
                }
            });
            let b_c = b.clone();
            let st_c = st_t.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                if let Some(r) = res.lock().ok().and_then(|mut g| g.take()) {
                    b_c.set_sensitive(true);
                    match r {
                        Ok(m) => show_banner(&st_c, &m, true),
                        Err(e) => show_banner(&st_c, &e, false),
                    }
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            });
        });
    }

    {
        let cfg_s = cfg.clone();
        let chord_s = chord_rc.clone();
        let st_s = status.clone();
        save_btn.connect_clicked(move |_| {
            let mut c = cfg_s.borrow_mut();
            c.autostart = autostart_sw.is_active();
            c.hotkey_chord = chord_s.borrow().clone();
            c.output_mode = out_modes
                .get(out_mode_dd.selected() as usize)
                .copied()
                .unwrap_or("type")
                .into();
            c.output_clipboard = c.output_mode != "type";
            c.ducking_enabled = duck_sw.is_active();
            c.local_server_enabled = is_local_rc.get();
            c.local_model = WHISPER_MODELS
                .get(model_dd.selected() as usize)
                .map(|m| m.id.to_string())
                .unwrap_or_else(|| "base.en".into());
            c.server_url = url_entry.text().trim().to_string();
            c.server_token = tok_entry.text().to_string();
            c.server_language = lang_entry.text().trim().to_string();
            match yapyap::save_config(&c) {
                Ok(()) => {
                    thread::spawn(|| {
                        let _ = yapyap::run_ctl(&["restart"]);
                    });
                    show_banner(&st_s, "Saved YapYap configuration and restarted daemon", true);
                }
                Err(e) => show_banner(&st_s, &e, false),
            }
        });
    }

    body.append(&g_eng);
    body.append(&status);

    // Poll daemon live status every 800ms
    glib::timeout_add_local(Duration::from_millis(800), move || {
        let live = yapyap::read_live_state();
        if live.recording {
            set_pill(&state_pill, "Recording", "err");
        } else if live.transcribing {
            set_pill(&state_pill, "Transcribing…", "warn");
        } else if live.running {
            set_pill(&state_pill, "Running", "ok");
        } else {
            set_pill(&state_pill, "Stopped", "neutral");
        }
        if !toggling.load(Ordering::Acquire) {
            is_running.set(live.running);
            ctl_ico.set_icon_name(Some(if live.running {
                "media-playback-stop-symbolic"
            } else {
                "media-playback-start-symbolic"
            }));
            ctl_lbl.set_text(if live.running { "Stop" } else { "Start" });
        }
        if !live.last_text.is_empty() {
            last_lbl.set_text(&live.last_text);
        } else if !live.last_error.is_empty() {
            last_lbl.set_text(&live.last_error);
        }
        glib::ControlFlow::Continue
    });

    scroll
}
