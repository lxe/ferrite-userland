//! Shared GTK4 building blocks for Ferrite Settings pages.

pub mod audio_voice;
pub mod display_appearance;
pub mod input_pages;
pub mod system_pages;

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
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("sh-section-title");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_margin_start(2);
    outer.append(&lbl);

    let well = ferrite_ui::make_well();
    outer.append(&well);
    (outer, well)
}

/// Append a standard horizontal setting row (title + optional subtitle on left, widget on right).
pub fn append_row(
    well: &gtk4::Box,
    title: &str,
    subtitle: Option<&str>,
    control: &impl IsA<gtk4::Widget>,
    sep: bool,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    row.add_css_class("sh-well-row");
    if sep {
        row.add_css_class("sh-well-row-sep");
    }

    let left = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    left.set_hexpand(true);
    left.set_valign(gtk4::Align::Center);
    let tl = gtk4::Label::new(Some(title));
    tl.add_css_class("sh-row-title");
    tl.set_halign(gtk4::Align::Start);
    left.append(&tl);
    if let Some(sub) = subtitle {
        let sl = gtk4::Label::new(Some(sub));
        sl.add_css_class("sh-row-sub");
        sl.set_halign(gtk4::Align::Start);
        sl.set_wrap(true);
        left.append(&sl);
    }

    control.set_valign(gtk4::Align::Center);
    row.append(&left);
    row.append(control);
    well.append(&row);
    row
}

pub fn make_pill(text: &str, variant: &str) -> gtk4::Label {
    let l = gtk4::Label::new(Some(text));
    l.add_css_class("sh-pill");
    set_pill(&l, text, variant);
    l.set_valign(gtk4::Align::Center);
    l
}

pub fn set_pill(l: &gtk4::Label, text: &str, variant: &str) {
    l.set_text(text);
    for cls in ["sh-pill-ok", "sh-pill-info", "sh-pill-warn", "sh-pill-err"] {
        l.remove_css_class(cls);
    }
    match variant {
        "ok" | "success" => l.add_css_class("sh-pill-ok"),
        "info" => l.add_css_class("sh-pill-info"),
        "warn" => l.add_css_class("sh-pill-warn"),
        "err" | "danger" => l.add_css_class("sh-pill-err"),
        _ => {}
    }
}

pub fn make_dropdown(items: &[&str], active: u32) -> gtk4::DropDown {
    let dd = gtk4::DropDown::from_strings(items);
    if !items.is_empty() {
        dd.set_selected(active.min((items.len() - 1) as u32));
    }
    dd
}

pub fn make_status_banner() -> gtk4::Label {
    let l = gtk4::Label::new(None);
    l.add_css_class("sh-row-sub");
    l.set_halign(gtk4::Align::Start);
    l.set_visible(false);
    l
}

pub fn show_banner(lbl: &gtk4::Label, msg: &str, ok: bool) {
    lbl.set_text(msg);
    lbl.remove_css_class("sh-text-ok");
    lbl.remove_css_class("sh-text-err");
    lbl.add_css_class(if ok { "sh-text-ok" } else { "sh-text-err" });
    lbl.set_visible(true);
}
