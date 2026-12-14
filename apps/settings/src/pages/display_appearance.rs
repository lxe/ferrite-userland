//! Display (wlr-randr + DDC/CI), Appearance (Icons + Wallpaper), and Fonts pages.

use super::{
    append_row, append_row_with_badge, make_dropdown, make_group, make_icon_btn, make_pill,
    make_slider, make_status_banner, set_pill, show_banner, wrap_page,
};
use crate::ddc::{self, DdcMonitor};
use crate::fonts::{self, FontSmoothingConfig};
use crate::launcher;
use crate::system;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const SCALE_CHOICES: &[(&str, &str)] = &[
    ("1.0", "100% (1.0×)"),
    ("1.25", "125% (1.25×)"),
    ("1.3333334", "133% (4:3 Native)"),
    ("1.5", "150% (1.5×)"),
    ("1.75", "175% (1.75×)"),
    ("2.0", "200% (2.0×)"),
];

/// Format monitor description concisely (omits verbose vendor boilerplate and raw EDID serials).
fn clean_monitor_name(raw_model: &str, output_name: &str) -> String {
    let trimmed = raw_model
        .trim()
        .trim_end_matches(&format!("({output_name})"))
        .trim()
        .replace("Samsung Electric Company ", "Samsung ");
    // Drop a trailing all-uppercase/digit hardware serial token (e.g. "HNTY100046")
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let clean = if tokens.len() >= 3 {
        let last = tokens[tokens.len() - 1];
        let looks_like_serial = last.len() >= 8
            && last.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && last.chars().filter(|c| c.is_ascii_digit()).count() >= 4;
        if looks_like_serial {
            tokens[..tokens.len() - 1].join(" ")
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    if output_name.is_empty() || clean.contains(output_name) {
        clean
    } else {
        format!("{clean}  ·  {output_name}")
    }
}

pub fn build_display_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Display",
        Some("Resolution, HiDPI scaling, and hardware DDC/CI monitor controls."),
    );

    let info = system::query_display();
    let status = make_status_banner();

    // ---- Output & Scaling ----
    let (g_out, w_out) = make_group("Output & Scaling");
    let display_model = clean_monitor_name(&info.model, &info.output_name);
    let out_lbl = gtk4::Label::new(Some(&display_model));
    out_lbl.add_css_class("ferrite-cell-name");
    out_lbl.set_ellipsize(pango::EllipsizeMode::End);
    out_lbl.set_max_width_chars(46);
    let backend_pill = make_pill(&info.backend, "neutral");
    append_row_with_badge(&w_out, "Monitor", None, &backend_pill, &out_lbl, false);

    let mode_ids: Vec<String> = info.modes.iter().map(|(id, _)| id.clone()).collect();
    let mode_labels: Vec<&str> = info.modes.iter().map(|(_, lbl)| lbl.as_str()).collect();
    let cur_mode_idx = mode_ids
        .iter()
        .position(|id| id == &info.current_mode)
        .unwrap_or(0) as u32;
    let mode_dd = if mode_labels.is_empty() {
        make_dropdown(&[&info.current_mode], 0)
    } else {
        make_dropdown(&mode_labels, cur_mode_idx)
    };
    append_row(&w_out, "Resolution & Refresh", None, &mode_dd, true);

    let scale_labels: Vec<&str> = SCALE_CHOICES.iter().map(|(_, l)| *l).collect();
    let cur_scale_f: f64 = info.current_scale.parse().unwrap_or(1.0);
    let cur_scale_idx = SCALE_CHOICES
        .iter()
        .enumerate()
        .min_by(|(_, (a, _)), (_, (b, _))| {
            let da = (a.parse::<f64>().unwrap_or(1.0) - cur_scale_f).abs();
            let db = (b.parse::<f64>().unwrap_or(1.0) - cur_scale_f).abs();
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i as u32)
        .unwrap_or(0);
    let scale_dd = make_dropdown(&scale_labels, cur_scale_idx);
    append_row(
        &w_out,
        "Display Scale",
        Some("Fractional scaling applied live via wlr-randr and persisted for next boot."),
        &scale_dd,
        true,
    );

    let apply_btn = make_icon_btn("document-save-symbolic", "Apply Display Settings");
    apply_btn.add_css_class("suggested-action");
    let out_name = info.output_name.clone();
    let m_dd = mode_dd.clone();
    let s_dd = scale_dd.clone();
    let st_disp = status.clone();
    apply_btn.connect_clicked(move |_| {
        let mode = mode_ids.get(m_dd.selected() as usize).map(|s| s.as_str());
        let scale = SCALE_CHOICES
            .get(s_dd.selected() as usize)
            .map(|(c, _)| *c)
            .unwrap_or("1.0");
        match system::apply_display_scale(&out_name, mode, scale) {
            Ok(msg) => show_banner(&st_disp, &msg, true),
            Err(e) => show_banner(&st_disp, &e, false),
        }
    });
    append_row(&w_out, "Apply Changes", None, &apply_btn, true);
    body.append(&g_out);

    // ---- Hardware Monitor Controls (DDC/CI) ----
    let (g_ddc, w_ddc) = make_group("Hardware Monitor Controls (DDC/CI)");
    let ddc_pill = make_pill("Scanning…", "info");
    let rescan_btn = make_icon_btn("view-refresh-symbolic", "Rescan");
    append_row_with_badge(&w_ddc, "DDC/CI Bus", None, &ddc_pill, &rescan_btn, false);

    let ddc_bus = Rc::new(RefCell::new(String::new()));
    let ddc_name = Rc::new(RefCell::new(String::new()));
    let ddc_max_b = Rc::new(Cell::new(100u16));
    let suppress = Rc::new(Cell::new(true));

    let make_vcp_slider = |vcp: u8, label: &str, max_cell: Rc<Cell<u16>>| -> (gtk4::Scale, gtk4::Label) {
        let (h, sc, val_lbl) = make_slider(0.0, 100.0, 1.0, 0.0, "—");
        sc.set_sensitive(false);
        append_row(&w_ddc, label, None, &h, true);

        let bus_c = ddc_bus.clone();
        let name_c = ddc_name.clone();
        let sup_c = suppress.clone();
        let vl_c = val_lbl.clone();
        let pending: Arc<Mutex<Option<(String, String, u16, u16)>>> = Arc::new(Mutex::new(None));
        let running = Arc::new(AtomicBool::new(false));
        sc.connect_value_changed(move |s| {
            let pct = s.value().round() as u32;
            vl_c.set_text(&format!("{pct}%"));
            if sup_c.get() {
                return;
            }
            let bus = bus_c.borrow().clone();
            if bus.is_empty() {
                return;
            }
            let name = name_c.borrow().clone();
            let max = max_cell.get().max(1);
            let raw = ((pct * max as u32 + 50) / 100).min(max as u32) as u16;
            if vcp == ddc::VCP_BRIGHTNESS {
                ddc::write_state_cache(&bus, &name, raw, max);
            }
            if let Ok(mut g) = pending.lock() {
                *g = Some((bus, name, raw, max));
            }
            if !running.swap(true, Ordering::AcqRel) {
                let pend = pending.clone();
                let run = running.clone();
                thread::spawn(move || loop {
                    if let Some((b, n, v, m)) = pend.lock().ok().and_then(|mut g| g.take()) {
                        if ddc::set_vcp(&b, vcp, v).is_ok() && vcp == ddc::VCP_BRIGHTNESS {
                            ddc::write_state_cache(&b, &n, v, m);
                        }
                    } else {
                        thread::sleep(Duration::from_millis(45));
                        if !pend.lock().map(|g| g.is_some()).unwrap_or(false) {
                            run.store(false, Ordering::Release);
                            break;
                        }
                    }
                });
            }
        });
        (sc, val_lbl)
    };

    let (b_scale, b_lbl) = make_vcp_slider(ddc::VCP_BRIGHTNESS, "Brightness", ddc_max_b.clone());
    let ddc_max_c = Rc::new(Cell::new(100u16));
    let (c_scale, c_lbl) = make_vcp_slider(ddc::VCP_CONTRAST, "Contrast", ddc_max_c.clone());
    let ddc_max_s = Rc::new(Cell::new(100u16));
    let (s_scale, s_lbl) = make_vcp_slider(ddc::VCP_SHARPNESS, "Sharpness", ddc_max_s.clone());

    let color_choices = ddc::color_preset_choices();
    let color_labels: Vec<&str> = color_choices.iter().map(|(_, l)| *l).collect();
    let color_dd = make_dropdown(&color_labels, 0);
    color_dd.set_sensitive(false);
    append_row(&w_ddc, "Color Preset", None, &color_dd, true);

    let input_choices = ddc::input_source_choices();
    let input_labels: Vec<&str> = input_choices.iter().map(|(_, l)| *l).collect();
    let input_dd = make_dropdown(&input_labels, 0);
    input_dd.set_sensitive(false);
    append_row(&w_ddc, "Input Source", None, &input_dd, true);

    let bus_col = ddc_bus.clone();
    let sup_col = suppress.clone();
    color_dd.connect_selected_notify(move |dd| {
        if sup_col.get() {
            return;
        }
        let bus = bus_col.borrow().clone();
        if let Some(&(code, _)) = color_choices.get(dd.selected() as usize) {
            if !bus.is_empty() {
                thread::spawn(move || {
                    let _ = ddc::set_vcp(&bus, ddc::VCP_COLOR_PRESET, code);
                });
            }
        }
    });

    let bus_in = ddc_bus.clone();
    let sup_in = suppress.clone();
    input_dd.connect_selected_notify(move |dd| {
        if sup_in.get() {
            return;
        }
        let bus = bus_in.borrow().clone();
        if let Some(&(code, _)) = input_choices.get(dd.selected() as usize) {
            if !bus.is_empty() {
                thread::spawn(move || {
                    let _ = ddc::set_vcp(&bus, ddc::VCP_INPUT_SOURCE, code);
                });
            }
        }
    });

    body.append(&g_ddc);
    body.append(&status);

    // Async DDC probe helper
    let probe_res: Arc<Mutex<Option<Option<DdcMonitor>>>> = Arc::new(Mutex::new(None));
    let probe_busy = Arc::new(AtomicBool::new(false));
    let start_probe = {
        let res = probe_res.clone();
        let busy = probe_busy.clone();
        let pill = ddc_pill.clone();
        Rc::new(move || {
            if busy.swap(true, Ordering::AcqRel) {
                return;
            }
            set_pill(&pill, "Scanning…", "info");
            let r = res.clone();
            let b = busy.clone();
            thread::spawn(move || {
                let mon = ddc::probe_primary_monitor();
                if let Ok(mut g) = r.lock() {
                    *g = Some(mon);
                }
                b.store(false, Ordering::Release);
            });
        })
    };

    // Instant cached brightness while async probe runs
    if let Some((bus, name, cur, max)) = ddc::read_state_cache() {
        *ddc_bus.borrow_mut() = bus;
        *ddc_name.borrow_mut() = name.clone();
        ddc_max_b.set(max.max(1));
        let pct = ((cur as u32 * 100 + max.max(1) as u32 / 2) / max.max(1) as u32).min(100);
        suppress.set(true);
        b_scale.set_value(pct as f64);
        b_scale.set_sensitive(true);
        b_lbl.set_text(&format!("{pct}%"));
        suppress.set(false);
        set_pill(&ddc_pill, &format!("Connected ({name})"), "ok");
    }
    start_probe();

    let sp_btn = start_probe.clone();
    rescan_btn.connect_clicked(move |_| sp_btn());

    let pr_poll = probe_res.clone();
    glib::timeout_add_local(Duration::from_millis(120), move || {
        if let Some(mon_opt) = pr_poll.lock().ok().and_then(|mut g| g.take()) {
            suppress.set(true);
            if let Some(mon) = mon_opt {
                set_pill(&ddc_pill, &format!("Connected ({})", mon.bus_name), "ok");
                *ddc_bus.borrow_mut() = mon.bus_path;
                *ddc_name.borrow_mut() = mon.bus_name;
                if let Some(v) = mon.brightness {
                    ddc_max_b.set(v.max.max(1));
                    let pct = ((v.current as u32 * 100 + v.max.max(1) as u32 / 2) / v.max.max(1) as u32).min(100);
                    b_scale.set_value(pct as f64);
                    b_scale.set_sensitive(true);
                    b_lbl.set_text(&format!("{pct}%"));
                }
                if let Some(v) = mon.contrast {
                    ddc_max_c.set(v.max.max(1));
                    let pct = ((v.current as u32 * 100 + v.max.max(1) as u32 / 2) / v.max.max(1) as u32).min(100);
                    c_scale.set_value(pct as f64);
                    c_scale.set_sensitive(true);
                    c_lbl.set_text(&format!("{pct}%"));
                }
                if let Some(v) = mon.sharpness {
                    ddc_max_s.set(v.max.max(1));
                    let pct = ((v.current as u32 * 100 + v.max.max(1) as u32 / 2) / v.max.max(1) as u32).min(100);
                    s_scale.set_value(pct as f64);
                    s_scale.set_sensitive(true);
                    s_lbl.set_text(&format!("{pct}%"));
                }
                if let Some(v) = mon.color_preset {
                    if let Some(i) = color_choices.iter().position(|(c, _)| *c == v.current) {
                        color_dd.set_selected(i as u32);
                    }
                    color_dd.set_sensitive(true);
                }
                if let Some(v) = mon.input_source {
                    if let Some(i) = input_choices.iter().position(|(c, _)| *c == v.current) {
                        input_dd.set_selected(i as u32);
                    }
                    input_dd.set_sensitive(true);
                }
            } else if ddc_bus.borrow().is_empty() {
                set_pill(&ddc_pill, "No DDC/CI monitor", "warn");
            }
            suppress.set(false);
        }
        glib::ControlFlow::Continue
    });

    scroll
}

pub fn build_appearance_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Appearance",
        Some("Ferrite-Obsidian desktop styling, iconography, and native 7680×2160 wallpapers."),
    );
    let status = make_status_banner();

    // ---- Icon Style ----
    let (g_ico, w_ico) = make_group("Iconography");
    let mono_active = launcher::is_mono_icon_theme();
    let ico_dd = make_dropdown(
        &["Color (Ferrite-Icons)", "Monochrome (Ferrite-Icons-Mono)"],
        if mono_active { 1 } else { 0 },
    );
    let st_ico = status.clone();
    ico_dd.connect_selected_notify(move |dd| {
        let mono = dd.selected() == 1;
        let theme_name = launcher::set_icon_theme(mono);
        if let Some(settings) = gtk4::Settings::default() {
            settings.set_gtk_icon_theme_name(Some(theme_name));
        }
        show_banner(&st_ico, &format!("Icon theme switched to {theme_name}"), true);
    });
    append_row(
        &w_ico,
        "Icon Theme",
        Some("Applied live across GTK4, GTK3, GSettings, and labwc."),
        &ico_dd,
        false,
    );
    body.append(&g_ico);

    // ---- Wallpaper ----
    let (g_wp, w_wp) = make_group("Desktop Wallpaper");
    let preview = gtk4::Picture::new();
    preview.set_can_shrink(true);
    preview.set_content_fit(gtk4::ContentFit::Cover);
    preview.set_size_request(540, 152);
    preview.add_css_class("sh-wp-preview");

    let wp_meta = gtk4::Label::new(Some("Active desktop wallpaper"));
    wp_meta.add_css_class("sh-row-sub");
    wp_meta.set_halign(gtk4::Align::Start);

    let load_wallpaper_thumb = {
        let pv = preview.clone();
        let meta = wp_meta.clone();
        Rc::new(move || {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
            let candidates = [
                PathBuf::from(format!("{home}/.local/share/ferrite/wallpaper.png")),
                PathBuf::from("/usr/share/ferrite/wallpaper.png"),
            ];
            for p in &candidates {
                if p.is_file() {
                    if let Ok(pb) = gdk_pixbuf::Pixbuf::from_file_at_scale(p, 768, 216, true) {
                        pv.set_paintable(Some(&gtk4::gdk::Texture::for_pixbuf(&pb)));
                    }
                    if let Some((_, w, h)) = gdk_pixbuf::Pixbuf::file_info(p) {
                        meta.set_text(&format!("{}  ·  {} × {}", p.display(), w, h));
                    } else {
                        meta.set_text(&p.display().to_string());
                    }
                    break;
                }
            }
        })
    };
    load_wallpaper_thumb();

    let pv_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    pv_box.add_css_class("sh-well-row");
    pv_box.append(&preview);
    pv_box.append(&wp_meta);
    w_wp.append(&pv_box);

    let choose_btn = make_icon_btn("document-open-symbolic", "Choose Wallpaper…");
    choose_btn.add_css_class("suggested-action");
    let lwt = load_wallpaper_thumb.clone();
    choose_btn.connect_clicked(move |_| {
        let _ = Command::new("ferrite-files")
            .arg("--wallpaper-picker")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let lwt2 = lwt.clone();
        glib::timeout_add_local_once(Duration::from_secs(3), move || lwt2());
    });
    append_row(
        &w_wp,
        "Change Wallpaper",
        Some("Preview wallpapers in Ferrite Picker before applying via swaybg."),
        &choose_btn,
        true,
    );
    body.append(&g_wp);
    body.append(&status);
    scroll
}

pub fn build_fonts_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Fonts",
        Some("Fontconfig antialiasing, hinting, subpixel rendering, and FreeType interpreter."),
    );
    let cfg = Rc::new(RefCell::new(fonts::load_config()));
    let status = make_status_banner();

    let (g_pre, w_pre) = make_group("Smoothing Profile");
    let preset_ids = ["crisp", "smooth", "subpixel", "sharp", "custom"];
    let preset_labels = [
        "Ferrite Crisp (HiDPI Grayscale)",
        "Smooth (Unhinted)",
        "Subpixel RGB (LCD)",
        "Sharp Classic (Full Hinting)",
        "Custom",
    ];
    let cur_pre = fonts::detect_preset(&cfg.borrow());
    let cur_pre_idx = preset_ids.iter().position(|p| *p == cur_pre).unwrap_or(4) as u32;
    let pre_dd = make_dropdown(&preset_labels, cur_pre_idx);
    append_row(&w_pre, "Preset", None, &pre_dd, false);
    body.append(&g_pre);

    let (g_det, w_det) = make_group("Rendering Details");
    let aa_sw = gtk4::Switch::new();
    let hint_sw = gtk4::Switch::new();
    let autohint_sw = gtk4::Switch::new();
    let bitmap_sw = gtk4::Switch::new();

    let hs_ids = ["hintnone", "hintslight", "hintmedium", "hintfull"];
    let hs_dd = make_dropdown(&["None", "Slight", "Medium", "Full"], 1);
    let rgba_ids = ["none", "rgb", "bgr", "vrgb", "vbgr"];
    let rgba_dd = make_dropdown(&["Grayscale (None)", "RGB", "BGR", "V-RGB", "V-BGR"], 0);
    let lcd_ids = ["lcdnone", "lcddefault", "lcdlight", "lcdlegacy"];
    let lcd_dd = make_dropdown(&["None", "Default", "Light", "Legacy"], 0);
    let ft_vals = [40u32, 38, 35];
    let ft_dd = make_dropdown(&["v40 (Modern)", "v38 (Infinality)", "v35 (Classic)"], 0);

    let sync_ui = {
        let cfg = cfg.clone();
        let aa_sw = aa_sw.clone();
        let hint_sw = hint_sw.clone();
        let autohint_sw = autohint_sw.clone();
        let bitmap_sw = bitmap_sw.clone();
        let hs_dd = hs_dd.clone();
        let rgba_dd = rgba_dd.clone();
        let lcd_dd = lcd_dd.clone();
        let ft_dd = ft_dd.clone();
        Rc::new(move || {
            let c = cfg.borrow();
            aa_sw.set_active(c.antialias);
            hint_sw.set_active(c.hinting);
            autohint_sw.set_active(c.autohint);
            bitmap_sw.set_active(c.embeddedbitmap);
            hs_dd.set_selected(hs_ids.iter().position(|x| *x == c.hintstyle).unwrap_or(1) as u32);
            rgba_dd.set_selected(rgba_ids.iter().position(|x| *x == c.rgba).unwrap_or(0) as u32);
            lcd_dd.set_selected(lcd_ids.iter().position(|x| *x == c.lcdfilter).unwrap_or(0) as u32);
            ft_dd.set_selected(ft_vals.iter().position(|x| *x == c.ft_interpreter).unwrap_or(0) as u32);
        })
    };
    sync_ui();

    let cfg_p = cfg.clone();
    let sync_p = sync_ui.clone();
    pre_dd.connect_selected_notify(move |dd| {
        let idx = dd.selected() as usize;
        if idx < 4 {
            *cfg_p.borrow_mut() = fonts::preset_config(preset_ids[idx]);
            sync_p();
        }
    });

    append_row(&w_det, "Antialiasing", None, &aa_sw, false);
    append_row(&w_det, "Hinting", None, &hint_sw, true);
    append_row(&w_det, "Hint Style", None, &hs_dd, true);
    append_row(&w_det, "Subpixel Order", None, &rgba_dd, true);
    append_row(&w_det, "LCD Filter", None, &lcd_dd, true);
    append_row(&w_det, "FreeType Interpreter", None, &ft_dd, true);
    append_row(&w_det, "Autohint", None, &autohint_sw, true);
    append_row(&w_det, "Embedded Bitmaps", None, &bitmap_sw, true);

    let apply_btn = make_icon_btn("document-save-symbolic", "Apply Font Settings");
    apply_btn.add_css_class("suggested-action");
    let st_f = status.clone();
    apply_btn.connect_clicked(move |_| {
        let next = FontSmoothingConfig {
            antialias: aa_sw.is_active(),
            hinting: hint_sw.is_active(),
            hintstyle: hs_ids
                .get(hs_dd.selected() as usize)
                .copied()
                .unwrap_or("hintslight")
                .into(),
            rgba: rgba_ids
                .get(rgba_dd.selected() as usize)
                .copied()
                .unwrap_or("none")
                .into(),
            lcdfilter: lcd_ids
                .get(lcd_dd.selected() as usize)
                .copied()
                .unwrap_or("lcdnone")
                .into(),
            autohint: autohint_sw.is_active(),
            embeddedbitmap: bitmap_sw.is_active(),
            ft_interpreter: ft_vals.get(ft_dd.selected() as usize).copied().unwrap_or(40),
        };
        *cfg.borrow_mut() = next.clone();
        match fonts::apply_config(&next) {
            Ok(msg) => show_banner(&st_f, &msg, true),
            Err(e) => show_banner(&st_f, &e, false),
        }
    });
    append_row(&w_det, "Save & Refresh Font Cache", None, &apply_btn, true);
    body.append(&g_det);

    // Live Specimen
    let (g_sp, w_sp) = make_group("Specimen");
    let sp_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    sp_box.add_css_class("sh-well-row");
    let sp1 = gtk4::Label::new(Some("The quick brown fox jumps over the lazy dog — 0123456789"));
    sp1.add_css_class("sh-row-title");
    sp1.set_halign(gtk4::Align::Start);
    let sp2 = gtk4::Label::new(Some("fn main() -> Result<(), Error> { println!(\"Ferrite OS\"); }"));
    sp2.add_css_class("fp-mono");
    sp2.set_halign(gtk4::Align::Start);
    sp_box.append(&sp1);
    sp_box.append(&sp2);
    w_sp.append(&sp_box);
    body.append(&g_sp);
    body.append(&status);

    scroll
}
