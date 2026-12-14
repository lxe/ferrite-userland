//! Shared Ferrite GTK4 visual component library (`ferrite-ui::components`).
//!
//! Provides consistent, monochrome Obsidian + Porcelain components shared across
//! `ferrite-files`, `ferrite-picker`, and `ferrite-settings`, along with automated
//! theme/component verification tests and an interactive showcase example.

use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Semantic pill color variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillVariant {
    Neutral,
    Ok,
    Info,
    Warn,
    Err,
}

impl PillVariant {
    pub fn from_str_name(s: &str) -> Self {
        match s {
            "ok" | "success" => Self::Ok,
            "info" => Self::Info,
            "warn" | "warning" => Self::Warn,
            "err" | "error" | "danger" => Self::Err,
            _ => Self::Neutral,
        }
    }
}

/// Resizable two-pane application shell (`sidebar | content`) using `gtk4::Paned`.
pub struct FerResizableShell {
    pub paned: gtk4::Paned,
}

impl FerResizableShell {
    pub fn new(
        sidebar: &impl IsA<gtk4::Widget>,
        content: &impl IsA<gtk4::Widget>,
        default_sidebar_width: i32,
        min_sidebar_width: i32,
    ) -> Self {
        sidebar.set_size_request(min_sidebar_width, -1);
        let paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        paned.add_css_class("ferrite-shell-paned");
        paned.set_hexpand(true);
        paned.set_vexpand(true);
        paned.set_start_child(Some(sidebar));
        paned.set_end_child(Some(content));
        paned.set_position(default_sidebar_width);
        paned.set_resize_start_child(false);
        paned.set_resize_end_child(true);
        paned.set_shrink_start_child(false);
        paned.set_shrink_end_child(false);
        Self { paned }
    }
}

/// Recessed search pill (`[🔍] [entry] /`) used in Ferrite Settings & dialogs.
pub struct FerSearchPill {
    pub root: gtk4::Box,
    pub entry: gtk4::Entry,
}

impl FerSearchPill {
    pub fn new(placeholder: &str, shortcut_hint: Option<&str>) -> Self {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        root.add_css_class("ferrite-search-pill");
        root.set_valign(gtk4::Align::Center);

        let ico = gtk4::Image::from_icon_name("ferrite-search-symbolic");
        ico.set_pixel_size(14);
        ico.set_valign(gtk4::Align::Center);
        ico.add_css_class("ferrite-search-icon");

        let entry = gtk4::Entry::new();
        entry.set_placeholder_text(Some(placeholder));
        entry.set_hexpand(true);
        entry.set_valign(gtk4::Align::Center);

        root.append(&ico);
        root.append(&entry);

        if let Some(hint) = shortcut_hint {
            let cap = gtk4::Label::new(Some(hint));
            cap.add_css_class("ferrite-search-hint");
            cap.set_valign(gtk4::Align::Center);
            root.append(&cap);
        }

        Self { root, entry }
    }
}

/// Titled section + recessed `.sh-well` card container.
pub fn make_section_group(title: &str) -> (gtk4::Box, gtk4::Box) {
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let lbl = gtk4::Label::new(Some(title));
    lbl.add_css_class("sh-section-title");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_margin_start(2);
    outer.append(&lbl);

    let well = crate::make_well();
    outer.append(&well);
    (outer, well)
}

/// Append a standard horizontal setting row inside a `.sh-well` card.
/// If `title_badge` is provided, it is placed inline directly to the right of the row title.
pub fn append_setting_row(
    well: &gtk4::Box,
    title: &str,
    subtitle: Option<&str>,
    title_badge: Option<&gtk4::Widget>,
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
    left.set_margin_end(8);

    let title_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    title_line.set_halign(gtk4::Align::Start);
    title_line.set_valign(gtk4::Align::Center);
    let tl = gtk4::Label::new(Some(title));
    tl.add_css_class("sh-row-title");
    tl.set_halign(gtk4::Align::Start);
    tl.set_valign(gtk4::Align::Center);
    title_line.append(&tl);
    if let Some(badge) = title_badge {
        badge.set_valign(gtk4::Align::Center);
        badge.add_css_class("sh-title-badge");
        title_line.append(badge);
    }
    left.append(&title_line);

    if let Some(sub) = subtitle {
        let sl = gtk4::Label::new(Some(sub));
        sl.add_css_class("sh-row-sub");
        sl.set_halign(gtk4::Align::Start);
        sl.set_xalign(0.0);
        sl.set_ellipsize(pango::EllipsizeMode::End);
        sl.set_tooltip_text(Some(sub));
        left.append(&sl);
    }

    control.set_valign(gtk4::Align::Center);
    row.append(&left);
    row.append(control);
    well.append(&row);
    row
}

/// Build a semantic pill badge (`.sh-pill`).
pub fn make_pill(text: &str, variant: PillVariant) -> gtk4::Label {
    let l = gtk4::Label::new(Some(text));
    l.add_css_class("sh-pill");
    set_pill_variant(&l, text, variant);
    l.set_valign(gtk4::Align::Center);
    l
}

/// Update an existing `.sh-pill` label's text and semantic variant.
pub fn set_pill_variant(l: &gtk4::Label, text: &str, variant: PillVariant) {
    l.set_text(text);
    for cls in ["sh-pill-ok", "sh-pill-info", "sh-pill-warn", "sh-pill-err"] {
        l.remove_css_class(cls);
    }
    match variant {
        PillVariant::Ok => l.add_css_class("sh-pill-ok"),
        PillVariant::Info => l.add_css_class("sh-pill-info"),
        PillVariant::Warn => l.add_css_class("sh-pill-warn"),
        PillVariant::Err => l.add_css_class("sh-pill-err"),
        PillVariant::Neutral => {}
    }
}

/// Build a wide, crisp monochrome slider paired with a right-aligned tabular value label.
pub fn make_slider_control(
    min: f64,
    max: f64,
    step: f64,
    initial: f64,
    initial_text: &str,
) -> (gtk4::Box, gtk4::Scale, gtk4::Label) {
    let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    h.set_valign(gtk4::Align::Center);

    let sc = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, min, max, step);
    sc.set_draw_value(false);
    sc.set_size_request(260, -1);
    sc.set_valign(gtk4::Align::Center);
    sc.set_value(initial.clamp(min, max));

    let val_lbl = gtk4::Label::new(Some(initial_text));
    val_lbl.add_css_class("sh-slider-val");
    val_lbl.set_xalign(1.0);
    val_lbl.set_valign(gtk4::Align::Center);

    h.append(&sc);
    h.append(&val_lbl);
    (h, sc, val_lbl)
}

/// Unified recessed-keycap hotkey recorder button.
///
/// Displays the current shortcut chord in monospace inside a tactile keycap button
/// matching static shortcut badges. Clicking enters live recording mode (rose ring +
/// recording dot); holding a chord and releasing commits automatically, clicking again
/// commits/cancels, and pressing `Esc` restores the previous chord.
pub struct FerHotkeyButton {
    pub button: gtk4::Button,
    label: gtk4::Label,
    keys: Rc<RefCell<Vec<String>>>,
    recording: Rc<Cell<bool>>,
    format_keys: Rc<dyn Fn(&[String]) -> String>,
}

impl FerHotkeyButton {
    pub fn new<FMap, FFmt, FChange>(
        initial_keys: Vec<String>,
        map_keycode: FMap,
        format_keys: FFmt,
        on_change: FChange,
    ) -> Self
    where
        FMap: Fn(u16) -> Option<String> + 'static,
        FFmt: Fn(&[String]) -> String + 'static,
        FChange: Fn(&[String]) + 'static,
    {
        let format_rc: Rc<dyn Fn(&[String]) -> String> = Rc::new(format_keys);
        let map_rc: Rc<dyn Fn(u16) -> Option<String>> = Rc::new(map_keycode);
        let change_rc: Rc<dyn Fn(&[String])> = Rc::new(on_change);

        let keys = Rc::new(RefCell::new(initial_keys));
        let recording = Rc::new(Cell::new(false));
        let captured: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let held: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

        let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 7);
        content.set_halign(gtk4::Align::Center);
        content.set_valign(gtk4::Align::Center);

        let dot = gtk4::Label::new(Some("●"));
        dot.add_css_class("ferrite-hotkey-dot");
        dot.set_valign(gtk4::Align::Center);
        dot.set_visible(false);

        let label = gtk4::Label::new(Some(&format_rc(&keys.borrow())));
        label.add_css_class("ferrite-hotkey-label");
        label.set_valign(gtk4::Align::Center);

        content.append(&dot);
        content.append(&label);

        let button = gtk4::Button::new();
        button.add_css_class("ferrite-hotkey-btn");
        button.set_valign(gtk4::Align::Center);
        button.set_tooltip_text(Some("Click to record hotkey"));
        button.set_child(Some(&content));

        let finish_recording = {
            let button = button.clone();
            let label = label.clone();
            let dot = dot.clone();
            let keys = keys.clone();
            let recording = recording.clone();
            let captured = captured.clone();
            let held = held.clone();
            let format_rc = format_rc.clone();
            let change_rc = change_rc.clone();
            Rc::new(move |commit: bool| {
                if !recording.replace(false) {
                    return;
                }
                button.remove_css_class("recording");
                dot.set_visible(false);
                held.borrow_mut().clear();
                let cap = captured.borrow().clone();
                captured.borrow_mut().clear();
                if commit && !cap.is_empty() {
                    *keys.borrow_mut() = cap;
                    let k = keys.borrow().clone();
                    change_rc(&k);
                }
                label.remove_css_class("placeholder");
                label.set_text(&format_rc(&keys.borrow()));
            })
        };

        // Click toggles recording mode
        {
            let recording = recording.clone();
            let captured = captured.clone();
            let held = held.clone();
            let label = label.clone();
            let dot = dot.clone();
            let finish = finish_recording.clone();
            button.connect_clicked(move |b| {
                if !recording.get() {
                    recording.set(true);
                    captured.borrow_mut().clear();
                    held.borrow_mut().clear();
                    b.add_css_class("recording");
                    dot.set_visible(true);
                    label.add_css_class("placeholder");
                    label.set_text("Press keys…");
                    b.grab_focus();
                } else {
                    finish(true);
                }
            });
        }

        // Capture-phase keyboard listener so modifiers, Space, Tab, and Esc are captured cleanly
        {
            let key_ctl = gtk4::EventControllerKey::new();
            key_ctl.set_propagation_phase(gtk4::PropagationPhase::Capture);

            let rec_p = recording.clone();
            let cap_p = captured.clone();
            let held_p = held.clone();
            let lbl_p = label.clone();
            let map_p = map_rc.clone();
            let fmt_p = format_rc.clone();
            let fin_p = finish_recording.clone();
            key_ctl.connect_key_pressed(move |_, key, keycode, _| {
                if !rec_p.get() {
                    return gtk4::glib::Propagation::Proceed;
                }
                if key == gtk4::gdk::Key::Escape && cap_p.borrow().is_empty() {
                    fin_p(false);
                    return gtk4::glib::Propagation::Stop;
                }
                if let Some(ev_name) = map_p(keycode as u16) {
                    {
                        let mut c = cap_p.borrow_mut();
                        if !c.iter().any(|k| k == &ev_name) {
                            c.push(ev_name.clone());
                        }
                    }
                    {
                        let mut h = held_p.borrow_mut();
                        if !h.iter().any(|k| k == &ev_name) {
                            h.push(ev_name);
                        }
                    }
                    lbl_p.remove_css_class("placeholder");
                    lbl_p.set_text(&fmt_p(&cap_p.borrow()));
                    return gtk4::glib::Propagation::Stop;
                }
                gtk4::glib::Propagation::Stop
            });

            let rec_r = recording.clone();
            let cap_r = captured.clone();
            let held_r = held.clone();
            let map_r = map_rc.clone();
            let fin_r = finish_recording.clone();
            key_ctl.connect_key_released(move |_, _, keycode, _| {
                if !rec_r.get() {
                    return;
                }
                if let Some(ev_name) = map_r(keycode as u16) {
                    held_r.borrow_mut().retain(|k| k != &ev_name);
                    if held_r.borrow().is_empty() && !cap_r.borrow().is_empty() {
                        fin_r(true);
                    }
                }
            });

            button.add_controller(key_ctl);
        }

        // Exit recording cleanly if focus leaves the button
        {
            let rec_f = recording.clone();
            let fin_f = finish_recording.clone();
            button.connect_has_focus_notify(move |b| {
                if rec_f.get() && !b.has_focus() {
                    fin_f(true);
                }
            });
        }

        Self {
            button,
            label,
            keys,
            recording,
            format_keys: format_rc,
        }
    }

    /// Programmatically update the displayed chord (e.g. reset to default).
    pub fn set_keys(&self, keys: Vec<String>) {
        *self.keys.borrow_mut() = keys;
        if !self.recording.get() {
            let txt = (self.format_keys)(&self.keys.borrow());
            self.label.remove_css_class("placeholder");
            self.label.set_text(&txt);
        }
    }

    pub fn keys(&self) -> Vec<String> {
        self.keys.borrow().clone()
    }

    pub fn is_recording(&self) -> bool {
        self.recording.get()
    }
}

/// Build a standard action button with a crisp 14px leading symbolic icon.
pub fn make_icon_button(icon_name: &str, label: &str) -> gtk4::Button {
    let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    h.set_halign(gtk4::Align::Center);
    h.set_valign(gtk4::Align::Center);
    let ico = gtk4::Image::from_icon_name(icon_name);
    ico.set_pixel_size(14);
    ico.add_css_class("ferrite-btn-icon");
    let lbl = gtk4::Label::new(Some(label));
    h.append(&ico);
    h.append(&lbl);
    let btn = gtk4::Button::new();
    btn.set_child(Some(&h));
    btn.set_valign(gtk4::Align::Center);
    btn
}

/// Column definition for [`FerTable`].
#[derive(Debug, Clone, Copy)]
pub struct FerTableCol {
    pub title: &'static str,
    pub halign: gtk4::Align,
    pub expand: bool,
}

impl FerTableCol {
    pub const fn new(title: &'static str, halign: gtk4::Align, expand: bool) -> Self {
        Self {
            title,
            halign,
            expand,
        }
    }
}

/// Aligned, embedded GTK4 table view (`GtkGrid`) for structured lists inside `.sh-well` cards.
/// Supports arbitrary interactive widgets inside cells with uniform row heights and clean column headers.
pub struct FerTable {
    pub grid: gtk4::Grid,
    cols: Vec<FerTableCol>,
    next_row: i32,
}

impl FerTable {
    pub fn new(cols: &[FerTableCol]) -> Self {
        let grid = gtk4::Grid::new();
        grid.add_css_class("ferrite-table");
        grid.set_hexpand(true);
        grid.set_column_spacing(0);
        grid.set_row_spacing(0);

        let last = cols.len().saturating_sub(1);
        for (i, col) in cols.iter().enumerate() {
            let cell = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            cell.add_css_class("ferrite-table-hdr-cell");
            if i == 0 {
                cell.add_css_class("ferrite-table-cell-first");
            }
            if i == last {
                cell.add_css_class("ferrite-table-cell-last");
            }
            cell.set_hexpand(col.expand);
            cell.set_valign(gtk4::Align::Fill);

            let lbl = gtk4::Label::new(Some(col.title));
            lbl.add_css_class("ferrite-table-hdr-label");
            lbl.set_halign(col.halign);
            lbl.set_hexpand(true);
            lbl.set_valign(gtk4::Align::Center);
            cell.append(&lbl);
            grid.attach(&cell, i as i32, 0, 1, 1);
        }

        Self {
            grid,
            cols: cols.to_vec(),
            next_row: 1,
        }
    }

    pub fn append_row(&mut self, widgets: &[&gtk4::Widget]) {
        let r = self.next_row;
        self.next_row += 1;
        let last = self.cols.len().saturating_sub(1);
        for (i, col) in self.cols.iter().enumerate() {
            let cell = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            cell.add_css_class("ferrite-table-cell");
            if i == 0 {
                cell.add_css_class("ferrite-table-cell-first");
            }
            if i == last {
                cell.add_css_class("ferrite-table-cell-last");
            }
            cell.set_hexpand(col.expand);
            cell.set_valign(gtk4::Align::Fill);

            if let Some(w) = widgets.get(i) {
                w.set_halign(col.halign);
                w.set_valign(gtk4::Align::Center);
                if col.halign == gtk4::Align::Start || col.halign == gtk4::Align::Fill {
                    w.set_hexpand(col.expand);
                } else {
                    w.set_hexpand(true);
                }
                cell.append(*w);
            }
            self.grid.attach(&cell, i as i32, r, 1, 1);
        }
    }
}

/// Build a labeled vertical form field (`label` above `input`) for modal dialogs.
pub fn make_form_field(label: &str, input: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    col.set_hexpand(true);
    let lbl = gtk4::Label::new(Some(label));
    lbl.add_css_class("ferrite-field-label");
    lbl.set_halign(gtk4::Align::Start);
    col.append(&lbl);
    col.append(input);
    col
}

/// Build a joined horizontal button group (`.ferrite-btn-group`) where buttons share
/// hairline dividers and only outer corners carry the squircle radius.
pub fn make_button_group(buttons: &[&gtk4::Button]) -> gtk4::Box {
    let g = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    g.add_css_class("ferrite-btn-group");
    g.set_valign(gtk4::Align::Center);
    for b in buttons {
        b.set_valign(gtk4::Align::Fill);
        g.append(*b);
    }
    g
}

/// Mutually-exclusive segmented toggle button group (e.g. `Local | Remote`).
pub struct FerSegmentedControl {
    pub root: gtk4::Box,
    buttons: Vec<gtk4::ToggleButton>,
    selected: Rc<Cell<usize>>,
}

impl FerSegmentedControl {
    pub fn new(labels: &[&str], initial: usize, on_change: impl Fn(usize) + 'static) -> Self {
        let root = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
        root.add_css_class("ferrite-seg-group");
        root.set_valign(gtk4::Align::Center);

        let init_idx = if labels.is_empty() {
            0
        } else {
            initial.min(labels.len() - 1)
        };
        let selected = Rc::new(Cell::new(init_idx));
        let cb: Rc<dyn Fn(usize)> = Rc::new(on_change);
        let mut buttons: Vec<gtk4::ToggleButton> = Vec::with_capacity(labels.len());

        for (i, label) in labels.iter().enumerate() {
            let btn = gtk4::ToggleButton::with_label(label);
            btn.add_css_class("ferrite-seg-btn");
            btn.set_valign(gtk4::Align::Center);
            btn.set_focus_on_click(false);
            if let Some(first) = buttons.first() {
                btn.set_group(Some(first));
            }
            if i == init_idx {
                btn.set_active(true);
            }
            let sel_c = selected.clone();
            let cb_c = cb.clone();
            btn.connect_toggled(move |b| {
                if b.is_active() && sel_c.get() != i {
                    sel_c.set(i);
                    cb_c(i);
                }
            });
            root.append(&btn);
            buttons.push(btn);
        }

        Self {
            root,
            buttons,
            selected,
        }
    }

    pub fn selected(&self) -> usize {
        self.selected.get()
    }

    pub fn set_selected(&self, idx: usize) {
        if let Some(btn) = self.buttons.get(idx) {
            self.selected.set(idx);
            btn.set_active(true);
        }
    }
}

/// Build a compact square icon-only action button (e.g. Delete / Eject).
pub fn make_icon_only_button(icon_name: &str, tooltip: &str) -> gtk4::Button {
    let ico = gtk4::Image::from_icon_name(icon_name);
    ico.set_pixel_size(14);
    ico.add_css_class("ferrite-btn-icon");
    let btn = gtk4::Button::new();
    btn.add_css_class("ferrite-icon-only-btn");
    btn.set_child(Some(&ico));
    btn.set_tooltip_text(Some(tooltip));
    btn.set_valign(gtk4::Align::Center);
    btn
}

/// Build a monochrome squircle `gtk4::DropDown` with right-aligned checkmarks in its popover.
pub fn make_dropdown(items: &[&str], active: u32) -> gtk4::DropDown {
    let dd = gtk4::DropDown::from_strings(items);

    // Button display factory: clean left-aligned text without embedded checkmark
    let btn_factory = gtk4::SignalListItemFactory::new();
    btn_factory.connect_setup(|_, obj| {
        if let Some(li) = obj.downcast_ref::<gtk4::ListItem>() {
            let lbl = gtk4::Label::new(None);
            lbl.set_halign(gtk4::Align::Start);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            li.set_child(Some(&lbl));
        }
    });
    btn_factory.connect_bind(|_, obj| {
        let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else { return };
        let Some(so) = li.item().and_downcast::<gtk4::StringObject>() else { return };
        if let Some(lbl) = li.child().and_downcast::<gtk4::Label>() {
            lbl.set_text(&so.string());
        }
    });
    dd.set_factory(Some(&btn_factory));

    // Popover list factory: left-aligned label + right-aligned checkmark on selected item
    let list_factory = gtk4::SignalListItemFactory::new();
    list_factory.connect_setup(|_, obj| {
        if let Some(li) = obj.downcast_ref::<gtk4::ListItem>() {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
            row.set_hexpand(true);
            let lbl = gtk4::Label::new(None);
            lbl.set_halign(gtk4::Align::Start);
            lbl.set_hexpand(true);
            lbl.set_xalign(0.0);
            let chk = gtk4::Image::from_icon_name("object-select-symbolic");
            chk.set_pixel_size(14);
            chk.set_halign(gtk4::Align::End);
            chk.set_valign(gtk4::Align::Center);
            chk.add_css_class("ferrite-dd-check");
            row.append(&lbl);
            row.append(&chk);
            li.set_child(Some(&row));
        }
    });
    let dd_weak = dd.downgrade();
    list_factory.connect_bind(move |_, obj| {
        let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else { return };
        let Some(so) = li.item().and_downcast::<gtk4::StringObject>() else { return };
        let Some(row) = li.child().and_downcast::<gtk4::Box>() else { return };
        let Some(lbl) = row.first_child().and_downcast::<gtk4::Label>() else { return };
        let Some(chk) = lbl.next_sibling().and_downcast::<gtk4::Image>() else { return };
        lbl.set_text(&so.string());

        if let Some(d) = dd_weak.upgrade() {
            unsafe {
                if let Some(old) = li.steal_data::<gtk4::glib::SignalHandlerId>("ferrite-dd-sig") {
                    d.disconnect(old);
                }
            }
            chk.set_opacity(if d.selected() == li.position() { 1.0 } else { 0.0 });
            let chk_c = chk.clone();
            let li_weak = li.downgrade();
            let handler_id = d.connect_selected_notify(move |dd| {
                if let Some(item) = li_weak.upgrade() {
                    chk_c.set_opacity(if dd.selected() == item.position() { 1.0 } else { 0.0 });
                }
            });
            unsafe {
                li.set_data("ferrite-dd-sig", handler_id);
            }
        }
    });
    let dd_weak_u = dd.downgrade();
    list_factory.connect_unbind(move |_, obj| {
        let Some(li) = obj.downcast_ref::<gtk4::ListItem>() else { return };
        if let Some(d) = dd_weak_u.upgrade() {
            unsafe {
                if let Some(sig) = li.steal_data::<gtk4::glib::SignalHandlerId>("ferrite-dd-sig") {
                    d.disconnect(sig);
                }
            }
        }
    });
    dd.set_list_factory(Some(&list_factory));

    if !items.is_empty() {
        dd.set_selected(active.min((items.len() - 1) as u32));
    }
    dd
}

/// Inline status feedback label (`ok` jade / `err` rose).
pub fn make_status_banner() -> gtk4::Label {
    let l = gtk4::Label::new(None);
    l.add_css_class("sh-row-sub");
    l.set_halign(gtk4::Align::Start);
    l.set_visible(false);
    l
}

pub fn show_status_banner(lbl: &gtk4::Label, msg: &str, ok: bool) {
    lbl.set_text(msg);
    lbl.remove_css_class("sh-text-ok");
    lbl.remove_css_class("sh-text-err");
    lbl.add_css_class(if ok { "sh-text-ok" } else { "sh-text-err" });
    lbl.set_visible(true);
}

/// Standard popover menu row matching Thunar GTK3 menu styling.
pub fn make_menu_row(label: &str, shortcut: &str, on_click: impl Fn() + 'static) -> gtk4::Button {
    let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    let l = gtk4::Label::new(Some(label));
    l.set_halign(gtk4::Align::Start);
    l.set_hexpand(true);
    h.append(&l);
    if !shortcut.is_empty() {
        let s = gtk4::Label::new(Some(shortcut));
        s.add_css_class("ferrite-menu-shortcut");
        s.set_halign(gtk4::Align::End);
        h.append(&s);
    }
    let btn = gtk4::Button::new();
    btn.add_css_class("ferrite-menu-item");
    btn.set_focusable(false);
    btn.set_focus_on_click(false);
    btn.set_child(Some(&h));
    btn.connect_clicked(move |_| on_click());
    btn
}

/// Popover menu row with a checkmark toggle indicator (`✓`) and optional right-aligned shortcut.
pub struct FerToggleMenuItem {
    pub button: gtk4::Button,
    check_lbl: gtk4::Label,
    state: Rc<Cell<bool>>,
}

impl FerToggleMenuItem {
    pub fn new(
        label: &str,
        shortcut: &str,
        initial: bool,
        on_toggle: impl Fn(bool) + 'static,
    ) -> Self {
        let h = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let check_lbl = gtk4::Label::new(Some("✓"));
        apply_check_style(&check_lbl, initial);
        check_lbl.set_halign(gtk4::Align::Center);

        let l = gtk4::Label::new(Some(label));
        l.set_halign(gtk4::Align::Start);
        l.set_hexpand(true);

        h.append(&check_lbl);
        h.append(&l);
        if !shortcut.is_empty() {
            let s = gtk4::Label::new(Some(shortcut));
            s.add_css_class("ferrite-menu-shortcut");
            s.set_halign(gtk4::Align::End);
            h.append(&s);
        }

        let button = gtk4::Button::new();
        button.add_css_class("ferrite-menu-item");
        button.set_focusable(false);
        button.set_focus_on_click(false);
        button.set_child(Some(&h));

        let state = Rc::new(Cell::new(initial));
        let st_c = state.clone();
        let chk_c = check_lbl.clone();
        button.connect_clicked(move |_| {
            let next = !st_c.get();
            st_c.set(next);
            apply_check_style(&chk_c, next);
            on_toggle(next);
        });

        Self {
            button,
            check_lbl,
            state,
        }
    }

    pub fn set_active(&self, v: bool) {
        self.state.set(v);
        apply_check_style(&self.check_lbl, v);
    }

    pub fn is_active(&self) -> bool {
        self.state.get()
    }
}

fn apply_check_style(lbl: &gtk4::Label, active: bool) {
    lbl.remove_css_class("ferrite-menu-check");
    lbl.remove_css_class("ferrite-menu-check-off");
    lbl.add_css_class(if active {
        "ferrite-menu-check"
    } else {
        "ferrite-menu-check-off"
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{format_size, FERRITE_GTK4_CSS};

    #[test]
    fn theme_has_zero_orange_accents() {
        let lower = FERRITE_GTK4_CSS.to_ascii_lowercase();
        assert!(
            !lower.contains("#f06a35"),
            "GTK4 theme must not contain orange #f06a35 anywhere"
        );
        assert!(
            !lower.contains("240, 106, 53"),
            "GTK4 theme must not contain rgba orange anywhere"
        );
        assert!(
            !lower.contains("#f67c4b"),
            "GTK4 theme must not contain hover orange #f67c4b anywhere"
        );
        assert!(
            !lower.contains("sh_ember"),
            "GTK4 theme must not define or reference sh_ember"
        );
    }

    #[test]
    fn theme_defines_monochrome_controls_and_menu_parity() {
        assert!(FERRITE_GTK4_CSS.contains("switch:checked"));
        assert!(FERRITE_GTK4_CSS.contains("button.suggested-action"));
        assert!(FERRITE_GTK4_CSS.contains("button.ferrite-menu-item"));
        assert!(FERRITE_GTK4_CSS.contains(".ferrite-search-pill"));
        assert!(FERRITE_GTK4_CSS.contains("paned.ferrite-shell-paned"));
        assert!(FERRITE_GTK4_CSS.contains(".ferrite-preview-frame"));
        assert!(FERRITE_GTK4_CSS.contains(".ferrite-rail-sub-right"));
        assert!(FERRITE_GTK4_CSS.contains("button.ferrite-hotkey-btn"));
        assert!(FERRITE_GTK4_CSS.contains(".ferrite-btn-group"));
        assert!(FERRITE_GTK4_CSS.contains(".ferrite-seg-group"));
        assert!(FERRITE_GTK4_CSS.contains(".ferrite-table"));
        assert!(FERRITE_GTK4_CSS.contains(".ferrite-hidden-item"));
        assert!(FERRITE_GTK4_CSS.contains(".ferrite-search-hint"));
    }

    #[test]
    fn format_size_matches_iec_units() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KiB");
        assert_eq!(format_size(2 * 1024 * 1024), "2.0 MiB");
    }

    #[test]
    fn gtk4_theme_has_sleek_horizontal_scrollbars() {
        let css = include_str!("../../../theme/gtk-4.0/gtk.css");
        assert!(
            css.contains("scrollbar.horizontal slider"),
            "theme/gtk-4.0/gtk.css must style scrollbar.horizontal slider separately"
        );
        assert!(
            css.contains("scrollbar.vertical slider"),
            "theme/gtk-4.0/gtk.css must style scrollbar.vertical slider separately"
        );
    }

    #[test]
    fn gtk_components_construct_and_toggle_cleanly() {
        // Initialize GTK only if a display is available (Wayland/X11)
        if gtk4::init().is_err() {
            return;
        }
        crate::init_ferrite_theme();

        let sp = FerSearchPill::new("Search settings", Some("/"));
        assert!(sp.root.has_css_class("ferrite-search-pill"));

        let (grp, well) = make_section_group("General");
        assert!(grp.first_child().is_some());

        let badge = make_pill("Running", PillVariant::Ok);
        assert!(badge.has_css_class("sh-pill-ok"));
        set_pill_variant(&badge, "Recording", PillVariant::Err);
        assert!(!badge.has_css_class("sh-pill-ok"));
        assert!(badge.has_css_class("sh-pill-err"));

        let sw = gtk4::Switch::new();
        let row = append_setting_row(
            &well,
            "Dictation Daemon",
            Some("Hold hotkey to dictate"),
            Some(badge.upcast_ref()),
            &sw,
            false,
        );
        assert!(row.has_css_class("sh-well-row"));

        let toggled = Rc::new(Cell::new(false));
        let t_c = toggled.clone();
        let mi = FerToggleMenuItem::new("Split View", "F3", false, move |v| t_c.set(v));
        assert!(!mi.is_active());
        mi.button.emit_clicked();
        assert!(mi.is_active());
        assert!(toggled.get());

        let ib = make_icon_button("view-refresh-symbolic", "Scan LAN");
        assert!(ib.child().is_some());
        let iob = make_icon_only_button("edit-delete-symbolic", "Delete");
        assert!(iob.has_css_class("ferrite-icon-only-btn"));

        let bgrp = make_button_group(&[&ib, &iob]);
        assert!(bgrp.has_css_class("ferrite-btn-group"));

        let mut tbl = FerTable::new(&[
            FerTableCol::new("Share", gtk4::Align::Start, true),
            FerTableCol::new("Status", gtk4::Align::Start, false),
        ]);
        let l1 = gtk4::Label::new(Some("art"));
        let l2 = make_pill("Mounted", PillVariant::Ok);
        tbl.append_row(&[l1.upcast_ref(), l2.upcast_ref()]);
        assert!(tbl.grid.has_css_class("ferrite-table"));

        let seg_val = Rc::new(Cell::new(0usize));
        let sv_c = seg_val.clone();
        let seg = FerSegmentedControl::new(&["Local", "Remote"], 0, move |i| sv_c.set(i));
        assert!(seg.root.has_css_class("ferrite-seg-group"));
        assert_eq!(seg.selected(), 0);
        seg.set_selected(1);
        assert_eq!(seg.selected(), 1);

        let mrow = make_menu_row("Open", "Enter", || {});
        assert!(!mrow.is_focusable(), "context menu rows must not grab focus on popup");
        assert!(!mi.button.is_focusable(), "toggle menu rows must not grab focus on popup");

        let dd = make_dropdown(&["UTC", "America/Los_Angeles", "America/New_York"], 0);
        dd.set_enable_search(true);
        dd.set_selected(1);
        assert_eq!(dd.selected(), 1);

        let hk = FerHotkeyButton::new(
            vec!["KEY_LEFTCTRL".into(), "KEY_LEFTALT".into()],
            |kc| Some(format!("KEY_{kc}")),
            |ks| ks.join(" + "),
            |_| {},
        );
        assert!(hk.button.has_css_class("ferrite-hotkey-btn"));
        assert!(!hk.is_recording());
        hk.button.emit_clicked();
        assert!(hk.is_recording());
        assert!(hk.button.has_css_class("recording"));
        hk.button.emit_clicked();
        assert!(!hk.is_recording());
        assert!(!hk.button.has_css_class("recording"));

        let left = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let right = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let shell = FerResizableShell::new(&left, &right, 220, 160);
        assert_eq!(shell.paned.position(), 220);

        // Verify FilePane defaults to folders_first = false (intermingled date groups)
        let cfg = crate::file_pane::FilePaneConfig::default();
        assert!(!cfg.folders_first, "folders_first must default to false");
        let pane_left = crate::file_pane::FilePane::new(cfg);
        let pane_right = crate::file_pane::FilePane::new(crate::file_pane::FilePaneConfig::default());
        pane_left.load_dir(std::path::Path::new("/tmp"));
        pane_left.set_show_preview(true);
        assert!(
            pane_left.is_preview_visible(),
            "Preview pane must stay visible even when nothing is selected"
        );

        // Verify Split View attach/detach lifecycle on GtkPaned never panics
        let split = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        split.set_start_child(Some(&pane_left.root));
        split.set_end_child(None::<&gtk4::Widget>);
        pane_right.load_dir(std::path::Path::new("/tmp"));
        pane_right.root.set_visible(true);
        split.set_end_child(Some(&pane_right.root));
        assert!(split.end_child().is_some());
        split.set_end_child(None::<&gtk4::Widget>);
        pane_right.root.set_visible(false);
        assert!(split.end_child().is_none());
    }
}
