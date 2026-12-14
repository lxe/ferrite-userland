//! Shared GTK4 UI foundation for Ferrite OS desktop applications (`ferrite-files`,
//! `ferrite-picker`, `ferrite-settings`).

pub mod components;
pub mod file_item;
pub mod file_pane;
pub mod file_ops;
pub mod places;

use gtk4::prelude::*;
use gtk4::{gdk, CssProvider, IconTheme};

pub const FERRITE_GTK4_CSS: &str = include_str!("../../../theme/gtk-4.0/gtk.css");

/// Configure safe, hardware-accelerated GTK4 environment defaults before `gtk4::Application::run`.
///
/// - `GLYCIN_DISABLE_SANDBOX=1`: Ferrite OS does not use Linux user/mount namespaces for `bwrap`.
/// - `GSK_RENDERER=gl`: Selects GTK 4.14+'s modern unified GPU renderer (`GskGpuRenderer` / OpenGL
///   via `egl-wayland` on NVIDIA RTX 5090), matching `labwc` (`WLR_RENDERER=gles2`) and avoiding
///   NVIDIA Vulkan WSI `VK_SUBOPTIMAL_KHR` scanline tearing under fractional scaling (`4/3`).
pub fn init_ferrite_env() {
    if std::env::var_os("GLYCIN_DISABLE_SANDBOX").is_none() {
        unsafe { std::env::set_var("GLYCIN_DISABLE_SANDBOX", "1") };
    }
    if std::env::var_os("GSK_RENDERER").is_none() {
        unsafe { std::env::set_var("GSK_RENDERER", "gl") };
    }
}

/// Load the unified Ferrite-Dark GTK4 stylesheet and ensure our custom icon theme
/// (`Ferrite-Icons` / `Ferrite-Icons-Mono`) is active on the default GDK display.
pub fn init_ferrite_theme() {
    let Some(display) = gdk::Display::default() else {
        return;
    };

    if let Some(settings) = gtk4::Settings::default() {
        // Respect user's active icon theme from GTK4 or GTK3 settings.ini
        let active_icons = detect_active_icon_theme();
        settings.set_gtk_icon_theme_name(Some(&active_icons));
        settings.set_gtk_font_name(Some("Inter 10"));
    }

    let theme = IconTheme::for_display(&display);
    if let Ok(home) = std::env::var("HOME") {
        theme.add_search_path(format!("{home}/.local/share/icons"));
    }
    theme.add_search_path("/usr/share/icons");

    let provider = CssProvider::new();
    provider.load_from_string(FERRITE_GTK4_CSS);
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

/// Detect whether the user currently prefers `Ferrite-Icons` or `Ferrite-Icons-Mono`.
pub fn detect_active_icon_theme() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let candidates = [
        format!("{home}/.config/gtk-4.0/settings.ini"),
        format!("{home}/.config/gtk-3.0/settings.ini"),
        "/etc/gtk-4.0/settings.ini".to_string(),
        "/etc/gtk-3.0/settings.ini".to_string(),
    ];
    for p in &candidates {
        if let Ok(txt) = std::fs::read_to_string(p) {
            for line in txt.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("gtk-icon-theme-name=") {
                    let v = rest.trim();
                    if !v.is_empty() {
                        return v.to_string();
                    }
                }
            }
        }
    }
    "Ferrite-Icons".to_string()
}

/// Configure a frameless CSD GTK4 window that integrates cleanly with `ferrite-labwc`'s
/// GPU-accelerated quartic squircle clips and multi-layer shadows.
pub fn configure_window(window: &impl IsA<gtk4::Window>, title: &str, width: i32, height: i32) {
    window.set_title(Some(title));
    window.set_default_size(width, height);
    window.set_decorated(false);
}

/// Configure a frameless modal dialog with Escape-to-close keyboard dismissal.
pub fn configure_modal_dialog(dlg: &gtk4::Window) {
    let key = gtk4::EventControllerKey::new();
    let d = dlg.clone();
    key.connect_key_pressed(move |_, k, _, _| {
        if k == gdk::Key::Escape {
            d.close();
            gtk4::glib::Propagation::Stop
        } else {
            gtk4::glib::Propagation::Proceed
        }
    });
    dlg.add_controller(key);
}

/// Build a draggable modal dialog header row with a title and close button.
pub fn make_modal_header(dlg: &gtk4::Window, title: &str) -> gtk4::WindowHandle {
    let handle = gtk4::WindowHandle::new();
    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let t = gtk4::Label::new(Some(title));
    t.add_css_class("sh-page-title");
    t.set_halign(gtk4::Align::Start);
    t.set_hexpand(true);
    t.set_ellipsize(pango::EllipsizeMode::Middle);
    let close = make_close_button();
    let d = dlg.clone();
    close.connect_clicked(move |_| d.close());
    hdr.append(&t);
    hdr.append(&close);
    handle.set_child(Some(&hdr));
    handle
}

/// Build a flat icon toolbar button with tooltip.
pub fn make_tool_button(icon_name: &str, tooltip: &str) -> gtk4::Button {
    let btn = gtk4::Button::from_icon_name(icon_name);
    btn.add_css_class("flat");
    btn.add_css_class("ferrite-tool-btn");
    btn.set_tooltip_text(Some(tooltip));
    btn.set_valign(gtk4::Align::Center);
    btn.set_focusable(false);
    btn
}

/// Build a compact window close button styled for Ferrite topbars.
pub fn make_close_button() -> gtk4::Button {
    let btn = gtk4::Button::from_icon_name("window-close-symbolic");
    btn.add_css_class("ferrite-close-btn");
    btn.set_tooltip_text(Some("Close"));
    btn.set_valign(gtk4::Align::Center);
    btn.set_focusable(false);
    btn
}

/// Build a recessed Ferrite settings/properties well card (`.sh-well`).
pub fn make_well() -> gtk4::Box {
    let b = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    b.add_css_class("sh-well");
    b
}

/// Append a key-value row inside a `.sh-well`.
pub fn append_well_kv(well: &gtk4::Box, key: &str, value: &str, with_sep: bool) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    row.add_css_class("sh-well-row");
    if with_sep {
        row.add_css_class("sh-well-row-sep");
    }
    let k = gtk4::Label::new(Some(key));
    k.add_css_class("ferrite-cell-muted");
    k.set_halign(gtk4::Align::Start);
    k.set_hexpand(true);

    let v = gtk4::Label::new(Some(value));
    v.add_css_class("ferrite-cell-name");
    v.set_halign(gtk4::Align::End);
    v.set_selectable(true);
    v.set_ellipsize(pango::EllipsizeMode::Middle);
    v.set_max_width_chars(44);

    row.append(&k);
    row.append(&v);
    well.append(&row);
}

/// Format byte sizes in crisp IEC units matching Thunar (`11.3 KiB`, `2.7 MiB`, `895.7 GiB`).
pub fn format_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < GIB {
        format!("{:.1} MiB", b / MIB)
    } else if b < TIB {
        format!("{:.1} GiB", b / GIB)
    } else {
        format!("{:.2} TiB", b / TIB)
    }
}

/// Query free disk space (bytes) for the filesystem containing `path`.
pub fn free_space_bytes(path: &std::path::Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let cpath = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut st) };
    if rc == 0 {
        Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
    } else {
        None
    }
}
