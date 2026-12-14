//! Shared GTK4 building blocks for Ferrite Settings pages (backed by `ferrite_ui::components`).

pub mod audio_voice;
pub mod display_appearance;
pub mod input_pages;
pub mod system_pages;

use ferrite_ui::components::{self, PillVariant};
use gtk4::prelude::*;

/// Wrap a page content box inside a clean vertically-scrollable container.
pub fn wrap_page(title: &str, subtitle: Option<&str>) -> (gtk4::ScrolledWindow, gtk4::Box) {
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 18);
    body.add_css_class("sh-page-body");
    body.set_margin_top(6);
    body.set_margin_bottom(24);
    body.set_margin_start(28);
    body.set_margin_end(28);

    let hdr = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    let t = gtk4::Label::new(Some(title));
    t.add_css_class("sh-page-title");
    t.set_halign(gtk4::Align::Start);
    hdr.append(&t);
    if let Some(sub) = subtitle {
        let s = gtk4::Label::new(Some(sub));
        s.add_css_class("sh-page-sub");
        s.set_halign(gtk4::Align::Start);
        s.set_wrap(true);
        hdr.append(&s);
    }
    body.append(&hdr);

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .child(&body)
        .build();
    (scroll, body)
}

/// Create a titled section containing a recessed `.sh-well` card.
pub fn make_group(title: &str) -> (gtk4::Box, gtk4::Box) {
    components::make_section_group(title)
}

/// Append a standard horizontal setting row (title + optional subtitle on left, widget on right).
pub fn append_row(
    well: &gtk4::Box,
    title: &str,
    subtitle: Option<&str>,
    control: &impl IsA<gtk4::Widget>,
    sep: bool,
) -> gtk4::Box {
    components::append_setting_row(well, title, subtitle, None, control, sep)
}

/// Append a horizontal setting row with an inline badge placed directly to the right of `title`.
pub fn append_row_with_badge(
    well: &gtk4::Box,
    title: &str,
    subtitle: Option<&str>,
    badge: &impl IsA<gtk4::Widget>,
    control: &impl IsA<gtk4::Widget>,
    sep: bool,
) -> gtk4::Box {
    components::append_setting_row(well, title, subtitle, Some(badge.upcast_ref()), control, sep)
}

pub fn make_pill(text: &str, variant: &str) -> gtk4::Label {
    components::make_pill(text, PillVariant::from_str_name(variant))
}

pub fn set_pill(l: &gtk4::Label, text: &str, variant: &str) {
    components::set_pill_variant(l, text, PillVariant::from_str_name(variant));
}

pub fn make_slider(
    min: f64,
    max: f64,
    step: f64,
    initial: f64,
    initial_text: &str,
) -> (gtk4::Box, gtk4::Scale, gtk4::Label) {
    components::make_slider_control(min, max, step, initial, initial_text)
}

pub fn make_dropdown(items: &[&str], active: u32) -> gtk4::DropDown {
    components::make_dropdown(items, active)
}

pub fn make_icon_btn(icon_name: &str, label: &str) -> gtk4::Button {
    components::make_icon_button(icon_name, label)
}

pub fn make_icon_only_btn(icon_name: &str, tooltip: &str) -> gtk4::Button {
    components::make_icon_only_button(icon_name, tooltip)
}

pub fn make_status_banner() -> gtk4::Label {
    components::make_status_banner()
}

pub fn show_banner(lbl: &gtk4::Label, msg: &str, ok: bool) {
    components::show_status_banner(lbl, msg, ok);
}
