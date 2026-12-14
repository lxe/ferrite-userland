#![allow(dead_code)]
//! `ferrite-settings` — Unified GTK4 System Settings, App Launcher, and Tray Popovers for Ferrite OS.

mod audio;
mod ddc;
mod fonts;
mod input;
mod launcher;
mod netfs;
mod network;
mod pages;
mod popover;
mod printd;
mod system;
mod time_ntp;
mod yapyap;

use ferrite_ui::components::{FerResizableShell, FerSearchPill};
use ferrite_ui::{configure_window, init_ferrite_env, init_ferrite_theme, make_close_button};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

const SETTINGS_CSS: &str = r#"
.sh-rail-search {
  margin: 10px 10px 6px 10px;
}

.sh-keycap {
  padding: 4px 10px;
  border-radius: 7px;
  background-color: #101218;
  border: 1px solid rgba(255, 255, 255, 0.10);
  color: #d5d8e2;
  font-family: "JetBrains Mono", "Adwaita Mono", monospace;
  font-size: 11.5px;
  font-weight: 500;
}

.sh-clock-hero {
  color: #eef0f6;
  font-size: 26px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

.fp-mono {
  color: #eef0f6;
  font-family: "JetBrains Mono", "Adwaita Mono", monospace;
  font-size: 12px;
  font-weight: 500;
}

.fp-mono-dim {
  color: #8d919e;
  font-family: "JetBrains Mono", "Adwaita Mono", monospace;
  font-size: 11.5px;
}

.sh-wp-preview {
  border-radius: 8px;
  border: 1px solid rgba(255, 255, 255, 0.08);
}

.sh-settings-topbar {
  min-height: 40px;
  padding: 4px 10px;
  background-color: #15171e;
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
        icon: "ferrite-network-symbolic",
        section: "System",
        keywords: "network smb cifs bonjour mdns ws-discovery nas share drive mount remote files lan",
    },
    NavPage {
        id: "printers",
        title: "Printers",
        icon: "ferrite-printer-symbolic",
        section: "System",
        keywords: "printer printers print cups ipp brother laser duplex queue test page pcl paper",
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

fn normalize_page_id(raw: &str) -> &'static str {
    let low = raw.to_ascii_lowercase();
    match low.as_str() {
        "input" => "keyboard",
        "wallpaper" | "theme" | "icons" => "appearance",
        "volume" | "audio" => "sound",
        "yapyap" | "voice" => "dictation",
        "drives" | "smb" => "network",
        "clock" | "date" => "time",
        _ => PAGES
            .iter()
            .find(|p| p.id == low)
            .map(|p| p.id)
            .unwrap_or(PAGES[0].id),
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
    init_ferrite_env();

    let raw_args: Vec<String> = env::args().skip(1).collect();
    let mut initial_page = String::from(PAGES[0].id);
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
    let mut toggle_icon_theme_mode = false;
    let mut ddc_probe_mode = false;
    let mut ddc_bump_arg: Option<i32> = None;
    let mut ddc_set_arg: Option<u16> = None;
    let mut set_output_arg: Option<String> = None;
    let mut standalone_mode = false;

    let mut i = 0;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "--page" | "-p" if i + 1 < raw_args.len() => {
                i += 1;
                initial_page = raw_args[i].to_ascii_lowercase();
            }
            "--popover" if i + 1 < raw_args.len() => {
                i += 1;
                popover_arg = Some(raw_args[i].clone());
            }
            "--menu" if i + 1 < raw_args.len() => {
                i += 1;
                menu_arg = Some(raw_args[i].clone());
            }
            "--hover" => popover_mode = popover::PopoverMode::Hover,
            "--hud" => popover_mode = popover::PopoverMode::Hud,
            "--anchor-right" if i + 1 < raw_args.len() => {
                i += 1;
                if let Ok(v) = raw_args[i].parse::<i32>() {
                    anchor_right = v;
                }
            }
            "--launcher" => launcher_mode = true,
            "--standalone" => standalone_mode = true,
            "--wallpaper-picker" => wallpaper_picker_mode = true,
            "--file-picker" => file_picker_mode = true,
            "--toggle-icon-theme" => toggle_icon_theme_mode = true,
            "--ddc-probe" => ddc_probe_mode = true,
            "--ddc-bump" if i + 1 < raw_args.len() => {
                i += 1;
                ddc_bump_arg = raw_args[i].parse::<i32>().ok();
            }
            "--ddc-set" if i + 1 < raw_args.len() => {
                i += 1;
                ddc_set_arg = raw_args[i].parse::<u16>().ok();
            }
            "--set-output" if i + 1 < raw_args.len() => {
                i += 1;
                set_output_arg = Some(raw_args[i].clone());
            }
            "--set-time" if i + 1 < raw_args.len() => {
                i += 1;
                set_time_arg = Some(raw_args[i].clone());
            }
            "--ntp-sync" => {
                ntp_sync_mode = true;
                if i + 1 < raw_args.len() && !raw_args[i + 1].starts_with('-') {
                    i += 1;
                    ntp_server_arg = Some(raw_args[i].clone());
                }
            }
            _ => {}
        }
        i += 1;
    }

    // ---- Headless / Helper CLI Modes ----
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
    if let Some(pct) = ddc_set_arg {
        if let Err(e) = ddc::set_brightness_pct(pct) {
            eprintln!("ferrite-settings --ddc-set: {e}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(spec) = set_output_arg {
        if !audio::set_mix_target(&spec) {
            eprintln!("ferrite-settings --set-output: failed to set target {spec}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(ts) = set_time_arg {
        let parts: Vec<&str> = ts.split_whitespace().collect();
        let res = if parts.len() == 2 {
            time_ntp::set_manual_local_datetime(parts[0], parts[1])
        } else if let Ok(sec) = ts.trim().parse::<u64>() {
            time_ntp::apply_system_time(sec, 0)
        } else {
            Err("expected UNIX epoch seconds or 'YYYY-MM-DD HH:MM:SS'".into())
        };
        if let Err(e) = res {
            eprintln!("ferrite-settings --set-time: {e}");
            std::process::exit(1);
        }
        return;
    }
    if ntp_sync_mode {
        let cfg = time_ntp::load_config();
        let srv = ntp_server_arg.unwrap_or(cfg.ntp_server);
        if let Err(e) = time_ntp::sync_ntp(&srv) {
            eprintln!("ferrite-settings --ntp-sync: {e}");
            std::process::exit(1);
        }
        return;
    }
    if toggle_icon_theme_mode {
        launcher::toggle_icon_theme();
        return;
    }
    if wallpaper_picker_mode {
        launcher::run_wallpaper_picker();
        return;
    }
    if file_picker_mode {
        // Forward all picker arguments directly to native GTK4 `ferrite-files --picker`
        let mut forward: Vec<String> = vec!["--picker".into()];
        for a in raw_args {
            if a != "--file-picker" {
                forward.push(a);
            }
        }
        let code = Command::new("ferrite-files")
            .args(&forward)
            .status()
            .ok()
            .and_then(|s| s.code())
            .unwrap_or(1);
        std::process::exit(code);
    }
    if launcher_mode {
        launcher::run_launcher();
        return;
    }
    if let Some(kind) = menu_arg {
        popover::run_popover(&kind, true, anchor_right, popover::PopoverMode::Click);
        return;
    }
    if let Some(kind) = popover_arg {
        popover::run_popover(&kind, false, anchor_right, popover_mode);
        return;
    }

    // ---- Main Settings Window (Single-instance unless --standalone) ----
    let target_page = normalize_page_id(&initial_page);
    let sock_path = single_instance_socket_path();
    let (ipc_listener, my_sock_ino) = if standalone_mode {
        (None, None)
    } else {
        if let Ok(mut stream) = UnixStream::connect(&sock_path) {
            let _ = stream.write_all(target_page.as_bytes());
            return;
        }
        let _ = fs::remove_file(&sock_path);
        let l = UnixListener::bind(&sock_path).ok().map(|l| {
            let _ = l.set_nonblocking(true);
            l
        });
        let ino = {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(&sock_path).ok().map(|m| m.ino())
        };
        (l, ino)
    };
    let ipc_cell = Rc::new(RefCell::new(ipc_listener));

    let app = gtk4::Application::builder()
        .application_id("org.ferrite.Settings")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_startup(|_| {
        init_ferrite_theme();
        if let Some(display) = gdk::Display::default() {
            let prov = gtk4::CssProvider::new();
            prov.load_from_string(SETTINGS_CSS);
            gtk4::style_context_add_provider_for_display(
                &display,
                &prov,
                gtk4::STYLE_PROVIDER_PRIORITY_USER,
            );
        }
    });

    let ipc_act = ipc_cell.clone();
    app.connect_activate(move |app| {
        let window = gtk4::ApplicationWindow::new(app);
        configure_window(&window, "Ferrite Settings", 960, 680);

        // ---- Left Navigation Rail (Resizable via FerResizableShell) ----
        let rail_v = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        rail_v.add_css_class("ferrite-rail");

        let search_pill = FerSearchPill::new("Search settings", Some("/"));
        search_pill.root.add_css_class("sh-rail-search");
        let search_entry = search_pill.entry.clone();
        rail_v.append(&search_pill.root);

        let nav_list = gtk4::ListBox::new();
        nav_list.add_css_class("ferrite-rail-list");
        nav_list.set_selection_mode(gtk4::SelectionMode::Single);
        nav_list.set_activate_on_single_click(true);

        let nav_scroll = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .vexpand(true)
            .child(&nav_list)
            .build();
        rail_v.append(&nav_scroll);

        let rail_footer = gtk4::Label::new(Some("Ferrite OS"));
        rail_footer.add_css_class("ferrite-rail-footer");
        rail_footer.set_halign(gtk4::Align::Fill);
        rail_footer.set_xalign(0.0);
        rail_v.append(&rail_footer);

        // ---- Right Content Pane ----
        let right_v = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        right_v.set_hexpand(true);
        right_v.set_vexpand(true);

        let handle = gtk4::WindowHandle::new();
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        top.add_css_class("sh-settings-topbar");
        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        let close_btn = make_close_button();
        let w_cl = window.clone();
        close_btn.connect_clicked(move |_| w_cl.close());
        top.append(&spacer);
        top.append(&close_btn);
        handle.set_child(Some(&top));
        right_v.append(&handle);

        let stack = gtk4::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        stack.set_transition_duration(90);

        let shared_input: Rc<RefCell<Option<Rc<RefCell<input::InputSettings>>>>> =
            Rc::new(RefCell::new(None));
        let built_pages: Rc<RefCell<std::collections::HashSet<&'static str>>> =
            Rc::new(RefCell::new(std::collections::HashSet::new()));

        let ensure_page = {
            let stack = stack.clone();
            let win = window.clone();
            let shared_input = shared_input.clone();
            let built_pages = built_pages.clone();
            Rc::new(move |id: &'static str| {
                if !built_pages.borrow_mut().insert(id) {
                    return;
                }
                let get_input = || {
                    let mut slot = shared_input.borrow_mut();
                    slot.get_or_insert_with(|| Rc::new(RefCell::new(input::load_settings())))
                        .clone()
                };
                let page: gtk4::ScrolledWindow = match id {
                    "display" => pages::display_appearance::build_display_page(),
                    "appearance" => pages::display_appearance::build_appearance_page(),
                    "fonts" => pages::display_appearance::build_fonts_page(),
                    "sound" => pages::audio_voice::build_sound_page(),
                    "dictation" => pages::audio_voice::build_dictation_page(),
                    "keyboard" => pages::input_pages::build_keyboard_page(get_input()),
                    "mouse" => pages::input_pages::build_mouse_page(get_input()),
                    "shortcuts" => pages::input_pages::build_shortcuts_page(),
                    "network" => pages::system_pages::build_network_page(&win),
                    "printers" => pages::system_pages::build_printers_page(&win),
                    "time" => pages::system_pages::build_time_page(),
                    "sensors" => pages::system_pages::build_sensors_page(),
                    _ => pages::system_pages::build_about_page(),
                };
                stack.add_named(&page, Some(id));
            })
        };

        right_v.append(&stack);
        let shell = FerResizableShell::new(&rail_v, &right_v, 224, 176);
        window.set_child(Some(&shell.paned));

        // Build sidebar items & live search filter
        let row_map: Rc<RefCell<Vec<(&'static str, gtk4::ListBoxRow, Option<gtk4::ListBoxRow>)>>> =
            Rc::new(RefCell::new(Vec::new()));
        let mut last_sec = "";
        let mut sec_rows: Vec<(&'static str, gtk4::ListBoxRow)> = Vec::new();
        for (idx, p) in PAGES.iter().enumerate() {
            if p.section != last_sec {
                last_sec = p.section;
                let srow = gtk4::ListBoxRow::new();
                srow.set_selectable(false);
                srow.set_activatable(false);
                srow.set_focusable(false);
                srow.add_css_class("ferrite-rail-section");
                if idx == 0 {
                    srow.add_css_class("ferrite-rail-section-first");
                }
                let slbl = gtk4::Label::new(Some(p.section));
                slbl.add_css_class("ferrite-rail-section-label");
                slbl.set_halign(gtk4::Align::Start);
                srow.set_child(Some(&slbl));
                nav_list.append(&srow);
                sec_rows.push((p.section, srow));
            }
            let row = gtk4::ListBoxRow::new();
            let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 9);
            h.add_css_class("ferrite-rail-row-box");
            let ico = gtk4::Image::from_icon_name(p.icon);
            ico.set_pixel_size(15);
            let lbl = gtk4::Label::new(Some(p.title));
            lbl.add_css_class("ferrite-rail-label");
            lbl.set_halign(gtk4::Align::Start);
            h.append(&ico);
            h.append(&lbl);
            row.set_child(Some(&h));
            nav_list.append(&row);
            row_map.borrow_mut().push((p.id, row, None));
        }

        let select_page = {
            let stack = stack.clone();
            let nav_list = nav_list.clone();
            let row_map = row_map.clone();
            let ensure = ensure_page.clone();
            Rc::new(move |id: &str| {
                let norm = normalize_page_id(id);
                ensure(norm);
                stack.set_visible_child_name(norm);
                for (pid, row, _) in row_map.borrow().iter() {
                    if *pid == norm {
                        nav_list.select_row(Some(row));
                        break;
                    }
                }
            })
        };

        let stack_sel = stack.clone();
        let rm_sel = row_map.clone();
        let ensure_sel = ensure_page.clone();
        nav_list.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            for (pid, r, _) in rm_sel.borrow().iter() {
                if r == row {
                    ensure_sel(pid);
                    stack_sel.set_visible_child_name(pid);
                    break;
                }
            }
        });

        let rm_flt = row_map.clone();
        search_entry.connect_changed(move |e| {
            let q = e.text().trim().to_ascii_lowercase();
            for (i, p) in PAGES.iter().enumerate() {
                let vis = q.is_empty()
                    || p.title.to_ascii_lowercase().contains(&q)
                    || p.keywords.contains(&q)
                    || p.section.to_ascii_lowercase().contains(&q);
                if let Some((_, row, _)) = rm_flt.borrow().get(i) {
                    row.set_visible(vis);
                }
            }
            for (sec, srow) in &sec_rows {
                let any_vis = PAGES.iter().enumerate().any(|(i, p)| {
                    p.section == *sec
                        && rm_flt
                            .borrow()
                            .get(i)
                            .is_some_and(|(_, r, _)| r.is_visible())
                });
                srow.set_visible(any_vis);
            }
        });

        // `/` focuses search; Ctrl+Q closes
        let key_ctl = gtk4::EventControllerKey::new();
        let se_k = search_entry.clone();
        let w_k = window.clone();
        key_ctl.connect_key_pressed(move |_, key, _, mods| {
            if mods.contains(gdk::ModifierType::CONTROL_MASK) && key == gdk::Key::q {
                w_k.close();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::slash && !se_k.has_focus() {
                se_k.grab_focus();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Escape && se_k.has_focus() {
                se_k.set_text("");
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(key_ctl);

        // Poll single-instance socket to switch page & raise window
        let ipc_t = ipc_act.clone();
        let sp_t = select_page.clone();
        let w_t = window.clone();
        glib::timeout_add_local(Duration::from_millis(80), move || {
            if let Some(ref listener) = *ipc_t.borrow() {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(60)));
                    let mut buf = [0u8; 64];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let page = String::from_utf8_lossy(&buf[..n]).trim().to_string();
                    if !page.is_empty() {
                        sp_t(&page);
                    }
                    w_t.present();
                }
            }
            glib::ControlFlow::Continue
        });

        select_page(target_page);
        gtk4::prelude::GtkWindowExt::set_focus(&window, Some(&nav_list));
        window.present();
    });

    app.run_with_args::<&str>(&[]);

    {
        use std::os::unix::fs::MetadataExt;
        let cur_ino = fs::metadata(&sock_path).ok().map(|m| m.ino());
        if cur_ino.is_some() && cur_ino == my_sock_ino {
            let _ = fs::remove_file(&sock_path);
        }
    }
}
