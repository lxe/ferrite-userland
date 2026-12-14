//! Interactive visual component gallery for `ferrite-ui` (Ferrite-Dark GTK4).
//!
//! Run with: `cargo run -p ferrite-ui --example showcase`

use ferrite_ui::components::{
    append_setting_row, make_dropdown, make_menu_row, make_pill, make_section_group,
    FerHotkeyButton, FerResizableShell, FerSearchPill, FerToggleMenuItem, PillVariant,
};
use ferrite_ui::{configure_window, init_ferrite_env, init_ferrite_theme, make_close_button, make_tool_button};
use gtk4::gio;
use gtk4::prelude::*;

fn main() {
    init_ferrite_env();
    let app = gtk4::Application::builder()
        .application_id("org.ferrite.UiShowcase")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| init_ferrite_theme());

    app.connect_activate(|app| {
        let win = gtk4::ApplicationWindow::new(app);
        configure_window(&win, "Ferrite UI Component Gallery", 900, 640);

        // Left sidebar
        let rail = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        rail.add_css_class("ferrite-rail");
        let sp = FerSearchPill::new("Search components", Some("/"));
        sp.root.set_margin_top(10);
        sp.root.set_margin_start(10);
        sp.root.set_margin_end(10);
        rail.append(&sp.root);

        let list = gtk4::ListBox::new();
        list.add_css_class("ferrite-rail-list");
        for label in ["Buttons & Actions", "Switches & Sliders", "Menus & Popovers", "Pills & Rows"] {
            let row = gtk4::ListBoxRow::new();
            let b = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            b.add_css_class("ferrite-rail-row-box");
            let l = gtk4::Label::new(Some(label));
            l.add_css_class("ferrite-rail-label");
            l.set_halign(gtk4::Align::Start);
            b.append(&l);
            row.set_child(Some(&b));
            list.append(&row);
        }
        if let Some(first) = list.row_at_index(0) {
            list.select_row(Some(&first));
        }
        let sc_rail = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .child(&list)
            .build();
        rail.append(&sc_rail);

        let footer = gtk4::Label::new(Some("Ferrite OS · UI Kit"));
        footer.add_css_class("ferrite-rail-footer");
        footer.set_halign(gtk4::Align::Start);
        rail.append(&footer);

        // Right content
        let right = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let handle = gtk4::WindowHandle::new();
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        top.add_css_class("ferrite-topbar");
        let b1 = make_tool_button("go-previous-symbolic", "Back");
        let b2 = make_tool_button("go-next-symbolic", "Forward");
        let path = gtk4::Entry::new();
        path.add_css_class("ferrite-path-entry");
        path.set_text("/home/lxe/ferrite-userland/");
        path.set_icon_from_icon_name(gtk4::EntryIconPosition::Primary, Some("folder-symbolic"));
        path.set_hexpand(true);
        path.set_valign(gtk4::Align::Center);
        path.set_margin_start(32);
        path.set_margin_end(32);

        let menu_btn = gtk4::MenuButton::new();
        menu_btn.set_icon_name("open-menu-symbolic");
        menu_btn.add_css_class("ferrite-menu-btn");
        menu_btn.set_valign(gtk4::Align::Center);
        let pop = gtk4::Popover::new();
        pop.set_has_arrow(false);
        let mbox = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        mbox.append(&make_menu_row("New Tab", "Ctrl+T", || {}));
        mbox.append(&make_menu_row("New Folder…", "Ctrl+Shift+N", || {}));
        mbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        let t1 = FerToggleMenuItem::new("Split View", "F3", true, |_| {});
        let t2 = FerToggleMenuItem::new("Image Preview", "Ctrl+P", false, |_| {});
        mbox.append(&t1.button);
        mbox.append(&t2.button);
        pop.set_child(Some(&mbox));
        menu_btn.set_popover(Some(&pop));

        let close_btn = make_close_button();
        let w_c = win.clone();
        close_btn.connect_clicked(move |_| w_c.close());

        top.append(&b1);
        top.append(&b2);
        top.append(&path);
        top.append(&menu_btn);
        top.append(&close_btn);
        handle.set_child(Some(&top));
        right.append(&handle);

        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 18);
        body.set_margin_top(16);
        body.set_margin_bottom(24);
        body.set_margin_start(28);
        body.set_margin_end(28);

        let (g1, w1) = make_section_group("Monochrome Obsidian + Porcelain Controls");
        let badge = make_pill("Running", PillVariant::Ok);
        let stop_btn = gtk4::Button::with_label("Stop");
        append_setting_row(
            &w1,
            "Dictation Daemon",
            Some("Inline status badge directly next to the title label."),
            Some(badge.upcast_ref()),
            &stop_btn,
            false,
        );

        let sw_on = gtk4::Switch::new();
        sw_on.set_active(true);
        append_setting_row(
            &w1,
            "Monochrome Porcelain Switch (ON)",
            Some("Zero orange — porcelain track with obsidian slider."),
            None,
            &sw_on,
            true,
        );

        let sw_off = gtk4::Switch::new();
        append_setting_row(&w1, "Monochrome Switch (OFF)", None, None, &sw_off, true);

        let scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 100.0, 1.0);
        scale.set_draw_value(false);
        scale.set_size_request(180, -1);
        scale.set_value(68.0);
        append_setting_row(&w1, "Porcelain Slider", None, None, &scale, true);

        let dd = make_dropdown(&["Color (Ferrite-Icons)", "Monochrome (Ferrite-Icons-Mono)", "System Default"], 0);
        append_setting_row(&w1, "Squircle Dropdown", None, None, &dd, true);
        if std::env::args().any(|a| a == "--open-dropdown") {
            let dd_c = dd.clone();
            gtk4::glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
                if let Some(btn) = dd_c.first_child().and_downcast::<gtk4::ToggleButton>() {
                    btn.set_active(true);
                }
            });
        }

        let hk = FerHotkeyButton::new(
            vec!["Left Ctrl".into(), "Left Alt".into()],
            |kc| Some(format!("Key {kc}")),
            |ks| ks.join(" + "),
            |_| {},
        );
        append_setting_row(
            &w1,
            "Push-to-Talk Hotkey",
            Some("Click the recessed monospace keycap to record a new chord."),
            None,
            &hk.button,
            true,
        );

        let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let b_sec = gtk4::Button::with_label("Cancel");
        let b_pri = gtk4::Button::with_label("Save & Restart");
        b_pri.add_css_class("suggested-action");
        let b_del = gtk4::Button::with_label("Delete");
        b_del.add_css_class("destructive-action");
        btns.append(&b_sec);
        btns.append(&b_pri);
        btns.append(&b_del);
        append_setting_row(&w1, "Squircle Action Buttons", None, None, &btns, true);

        body.append(&g1);

        let sc = gtk4::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&body)
            .build();
        right.append(&sc);

        let shell = FerResizableShell::new(&rail, &right, 210, 160);
        win.set_child(Some(&shell.paned));
        win.present();
    });

    app.run_with_args::<&str>(&[]);
}
