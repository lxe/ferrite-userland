//! Keyboard, Mouse, and Shortcuts pages.

use super::{append_row, make_dropdown, make_group, make_status_banner, show_banner, wrap_page};
use crate::input::{self, InputSettings, CAPS_OPTIONS, XKB_LAYOUTS, XKB_VARIANTS};
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

pub fn build_keyboard_page(shared_input: Rc<RefCell<InputSettings>>) -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Keyboard",
        Some("XKB layout, modifier remapping, and key repeat timing for labwc."),
    );
    let status = make_status_banner();
    let init = shared_input.borrow().clone();

    let (g_lay, w_lay) = make_group("Layout & Modifiers");
    let layout_labels: Vec<&str> = XKB_LAYOUTS.iter().map(|(_, l)| *l).collect();
    let lay_idx = XKB_LAYOUTS
        .iter()
        .position(|(c, _)| *c == init.xkb_layout)
        .unwrap_or(0) as u32;
    let layout_dd = make_dropdown(&layout_labels, lay_idx);
    append_row(&w_lay, "Keyboard Layout", None, &layout_dd, false);

    let var_labels: Vec<&str> = XKB_VARIANTS.iter().map(|(_, l)| *l).collect();
    let var_idx = XKB_VARIANTS
        .iter()
        .position(|(c, _)| *c == init.xkb_variant)
        .unwrap_or(0) as u32;
    let var_dd = make_dropdown(&var_labels, var_idx);
    append_row(&w_lay, "Variant", None, &var_dd, true);

    let caps_labels: Vec<&str> = CAPS_OPTIONS.iter().map(|(_, l)| *l).collect();
    let caps_idx = CAPS_OPTIONS
        .iter()
        .position(|(c, _)| *c == init.caps_option)
        .unwrap_or(0) as u32;
    let caps_dd = make_dropdown(&caps_labels, caps_idx);
    append_row(&w_lay, "Caps Lock Behavior", None, &caps_dd, true);

    let swap_alt_win = gtk4::Switch::new();
    swap_alt_win.set_active(init.swap_lalt_lwin);
    append_row(
        &w_lay,
        "Swap Left Alt & Super",
        Some("macOS-style Command / Option modifier order."),
        &swap_alt_win,
        true,
    );

    let swap_alt_ctl = gtk4::Switch::new();
    swap_alt_ctl.set_active(init.swap_lalt_lctl);
    append_row(&w_lay, "Swap Left Alt & Ctrl", None, &swap_alt_ctl, true);
    body.append(&g_lay);

    let (g_rep, w_rep) = make_group("Typing & Repeat");
    let rate_spin = gtk4::SpinButton::with_range(5.0, 120.0, 1.0);
    rate_spin.set_value(init.repeat_rate as f64);
    append_row(&w_rep, "Repeat Rate (keys/sec)", None, &rate_spin, false);

    let delay_spin = gtk4::SpinButton::with_range(100.0, 1200.0, 25.0);
    delay_spin.set_value(init.repeat_delay as f64);
    append_row(&w_rep, "Repeat Delay (ms)", None, &delay_spin, true);

    let numlock_sw = gtk4::Switch::new();
    numlock_sw.set_active(init.numlock);
    append_row(&w_rep, "NumLock on Login", None, &numlock_sw, true);

    let apply_btn = gtk4::Button::with_label("Apply Keyboard Settings");
    apply_btn.add_css_class("suggested-action");
    let st = status.clone();
    apply_btn.connect_clicked(move |_| {
        let mut s = shared_input.borrow_mut();
        s.xkb_layout = XKB_LAYOUTS
            .get(layout_dd.selected() as usize)
            .map(|(c, _)| (*c).to_string())
            .unwrap_or_else(|| "us".into());
        s.xkb_variant = XKB_VARIANTS
            .get(var_dd.selected() as usize)
            .map(|(c, _)| (*c).to_string())
            .unwrap_or_default();
        s.caps_option = CAPS_OPTIONS
            .get(caps_dd.selected() as usize)
            .map(|(c, _)| (*c).to_string())
            .unwrap_or_default();
        s.swap_lalt_lwin = swap_alt_win.is_active();
        s.swap_lalt_lctl = swap_alt_ctl.is_active();
        s.repeat_rate = rate_spin.value() as i32;
        s.repeat_delay = delay_spin.value() as i32;
        s.numlock = numlock_sw.is_active();
        match input::apply_settings(&s) {
            Ok(msg) => show_banner(&st, &msg, true),
            Err(e) => show_banner(&st, &e, false),
        }
    });
    append_row(&w_rep, "Save & Reconfigure labwc", None, &apply_btn, true);
    body.append(&g_rep);
    body.append(&status);

    scroll
}

pub fn build_mouse_page(shared_input: Rc<RefCell<InputSettings>>) -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Mouse",
        Some("Pointer acceleration, speed, scrolling, and detected input devices."),
    );
    let status = make_status_banner();
    let init = shared_input.borrow().clone();

    let (g_ptr, w_ptr) = make_group("Pointer & Scrolling");
    let accel_dd = make_dropdown(
        &["Flat (Raw 1:1)", "Adaptive"],
        if init.accel_profile == "adaptive" { 1 } else { 0 },
    );
    append_row(&w_ptr, "Acceleration Profile", None, &accel_dd, false);

    let speed_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let speed_sc = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, -1.0, 1.0, 0.05);
    speed_sc.set_draw_value(false);
    speed_sc.set_size_request(170, -1);
    speed_sc.set_value(init.pointer_speed);
    let speed_lbl = gtk4::Label::new(Some(&format!("{:+.2}", init.pointer_speed)));
    speed_lbl.add_css_class("ferrite-cell-muted");
    speed_lbl.set_size_request(44, -1);
    speed_lbl.set_xalign(1.0);
    let sl_c = speed_lbl.clone();
    speed_sc.connect_value_changed(move |s| sl_c.set_text(&format!("{:+.2}", s.value())));
    speed_box.append(&speed_sc);
    speed_box.append(&speed_lbl);
    append_row(&w_ptr, "Pointer Speed", None, &speed_box, true);

    let scr_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let scr_sc = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.2, 5.0, 0.1);
    scr_sc.set_draw_value(false);
    scr_sc.set_size_request(170, -1);
    scr_sc.set_value(init.scroll_factor);
    let scr_lbl = gtk4::Label::new(Some(&format!("{:.1}×", init.scroll_factor)));
    scr_lbl.add_css_class("ferrite-cell-muted");
    scr_lbl.set_size_request(44, -1);
    scr_lbl.set_xalign(1.0);
    let scl_c = scr_lbl.clone();
    scr_sc.connect_value_changed(move |s| scl_c.set_text(&format!("{:.1}×", s.value())));
    scr_box.append(&scr_sc);
    scr_box.append(&scr_lbl);
    append_row(&w_ptr, "Scroll Speed", None, &scr_box, true);

    let nat_sw = gtk4::Switch::new();
    nat_sw.set_active(init.natural_scroll);
    append_row(&w_ptr, "Natural Scrolling", None, &nat_sw, true);

    let left_sw = gtk4::Switch::new();
    left_sw.set_active(init.left_handed);
    append_row(&w_ptr, "Left-Handed Buttons", None, &left_sw, true);

    let mid_sw = gtk4::Switch::new();
    mid_sw.set_active(init.middle_emulation);
    append_row(&w_ptr, "Middle-Click Emulation", None, &mid_sw, true);

    let dc_spin = gtk4::SpinButton::with_range(150.0, 1000.0, 25.0);
    dc_spin.set_value(init.double_click_time as f64);
    append_row(&w_ptr, "Double-Click Interval (ms)", None, &dc_spin, true);

    let apply_btn = gtk4::Button::with_label("Apply Mouse Settings");
    apply_btn.add_css_class("suggested-action");
    let st = status.clone();
    apply_btn.connect_clicked(move |_| {
        let mut s = shared_input.borrow_mut();
        s.accel_profile = if accel_dd.selected() == 1 {
            "adaptive".into()
        } else {
            "flat".into()
        };
        s.pointer_speed = speed_sc.value();
        s.scroll_factor = scr_sc.value();
        s.natural_scroll = nat_sw.is_active();
        s.left_handed = left_sw.is_active();
        s.middle_emulation = mid_sw.is_active();
        s.double_click_time = dc_spin.value() as i32;
        match input::apply_settings(&s) {
            Ok(msg) => show_banner(&st, &msg, true),
            Err(e) => show_banner(&st, &e, false),
        }
    });
    append_row(&w_ptr, "Save & Reconfigure labwc", None, &apply_btn, true);
    body.append(&g_ptr);

    // Detected input devices
    let devices = input::list_input_devices();
    if !devices.is_empty() {
        let (g_dev, w_dev) = make_group("Detected Input Devices");
        for (i, (name, path, kind)) in devices.iter().enumerate() {
            let badge = super::make_pill(kind, "neutral");
            append_row(&w_dev, name, Some(path), &badge, i > 0);
        }
        body.append(&g_dev);
    }

    body.append(&status);
    scroll
}

pub fn build_shortcuts_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Shortcuts",
        Some("System-wide labwc desktop keybindings and window controls."),
    );

    let groups: &[(&str, &[(&str, &str)])] = &[
        (
            "Applications",
            &[
                ("App Launcher", "Super + Space"),
                ("Terminal (foot)", "Super + Enter"),
                ("File Manager (Ferrite Files)", "Super + E"),
                ("Browser (Helium)", "Super + B"),
                ("Antigravity CLI", "Super + A"),
                ("Settings", "Super + ,"),
                ("Screenshot Region / Window", "Super + Shift + S"),
            ],
        ),
        (
            "Windows & Tiling",
            &[
                ("Mission Control Overview", "Super + O / F3"),
                ("Switch Windows", "Alt + Tab / Super + Tab"),
                ("Snap Left / Right", "Super + Left / Right"),
                ("Maximize / Unsnap", "Super + Up / Down"),
                ("Toggle Fullscreen", "Super + F"),
                ("Close Tab / Window", "Super + W"),
                ("Quit Application", "Super + Q"),
            ],
        ),
        (
            "System",
            &[
                ("Toggle Status Bar", "Super + /"),
                ("Reload labwc Config", "Super + Shift + C"),
                ("Exit Desktop Session", "Super + Shift + E"),
            ],
        ),
    ];

    for (title, items) in groups {
        let (g, w) = make_group(title);
        for (i, (label, keys)) in items.iter().enumerate() {
            let cap = gtk4::Label::new(Some(keys));
            cap.add_css_class("sh-keycap");
            append_row(&w, label, None, &cap, i > 0);
        }
        body.append(&g);
    }

    scroll
}
