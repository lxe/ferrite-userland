//! System pages: Network & Drives (NIC + ferrite-netfs), Printers (ferrite-printd),
//! Time & Date (NTP + GeoIP + Timezone), Sensors (CPU/GPU/NVMe/Fans/Watts), and About.

use super::{
    append_row, append_row_with_badge, make_dropdown, make_group, make_icon_btn,
    make_icon_only_btn, make_pill, make_status_banner, set_pill, show_banner, wrap_page,
};
use crate::netfs::{self, DiscoveredHost, MountEntry};
use crate::network;
use crate::printd::{self, PrintSnapshot};
use crate::system::{self, RaplTracker};
use crate::time_ntp;
use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// =========================================================================
// Network & Drives
// =========================================================================

pub fn build_network_page(parent_win: &gtk4::ApplicationWindow) -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Network & Drives",
        Some("Wired Ethernet telemetry, LAN discovery, and SMB/CIFS network shares."),
    );
    let status = make_status_banner();

    // ---- Live Interface ----
    let (g_nic, w_nic) = make_group("Wired Connection");
    let nic_pill = make_pill("Checking…", "neutral");
    let ip_lbl = gtk4::Label::new(Some("—"));
    ip_lbl.add_css_class("fp-mono");
    ip_lbl.set_selectable(true);
    let dns_lbl = gtk4::Label::new(Some("—"));
    dns_lbl.add_css_class("fp-mono");
    dns_lbl.set_selectable(true);

    // Equal-width right-aligned RX / TX throughput readouts so arrows never jitter
    let rate_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    rate_box.set_valign(gtk4::Align::Center);
    let rx_lbl = gtk4::Label::new(Some("↓ 0 B/s"));
    rx_lbl.add_css_class("fp-mono");
    rx_lbl.set_width_chars(12);
    rx_lbl.set_xalign(1.0);
    let tx_lbl = gtk4::Label::new(Some("↑ 0 B/s"));
    tx_lbl.add_css_class("fp-mono");
    tx_lbl.set_width_chars(12);
    tx_lbl.set_xalign(1.0);
    rate_box.append(&rx_lbl);
    rate_box.append(&tx_lbl);

    append_row(&w_nic, "Status", None, &nic_pill, false);
    append_row(&w_nic, "IPv4 Address", None, &ip_lbl, true);
    append_row(&w_nic, "DNS Servers", None, &dns_lbl, true);
    append_row(&w_nic, "Live Throughput", None, &rate_box, true);
    body.append(&g_nic);

    let last_net: Rc<Cell<Option<(Instant, u64, u64)>>> = Rc::new(Cell::new(None));
    let refresh_nic = {
        let nic_pill = nic_pill.clone();
        let ip_lbl = ip_lbl.clone();
        let dns_lbl = dns_lbl.clone();
        let rx_lbl = rx_lbl.clone();
        let tx_lbl = tx_lbl.clone();
        let last_net = last_net.clone();
        move || {
            let info = network::read_primary_network();
            let sp = match info.speed_mbps {
                Some(s) if s >= 1000 && s % 1000 == 0 => format!("{} · {} Gb/s", info.iface, s / 1000),
                Some(s) => format!("{} · {} Mb/s", info.iface, s),
                None => format!("{} · {}", info.iface, info.operstate),
            };
            set_pill(&nic_pill, &sp, if info.connected { "ok" } else { "err" });
            ip_lbl.set_text(if info.ipv4.is_empty() { "—" } else { &info.ipv4 });
            dns_lbl.set_text(&if info.dns.is_empty() {
                "—".into()
            } else {
                info.dns.join(", ")
            });
            let now = Instant::now();
            if let Some((pt, prx, ptx)) = last_net.get() {
                let dt = now.duration_since(pt).as_secs_f64().max(0.1);
                let rx = info.rx_bytes.saturating_sub(prx) as f64 / dt;
                let tx = info.tx_bytes.saturating_sub(ptx) as f64 / dt;
                rx_lbl.set_text(&format!("↓ {}", network::format_rate(rx)));
                tx_lbl.set_text(&format!("↑ {}", network::format_rate(tx)));
            }
            last_net.set(Some((now, info.rx_bytes, info.tx_bytes)));
        }
    };
    refresh_nic();
    glib::timeout_add_local(Duration::from_secs(1), move || {
        refresh_nic();
        glib::ControlFlow::Continue
    });

    // ---- Network Drives (ferrite-netfs) ----
    let (g_smb, w_smb) = make_group("Network Drives (SMB / CIFS)");
    let connect_btn = make_icon_btn("list-add-symbolic", "Connect Server…");
    connect_btn.add_css_class("suggested-action");
    append_row(
        &w_smb,
        "Mounted & Saved Shares",
        Some("Mounted shares appear automatically under Network in Ferrite Files."),
        &connect_btn,
        false,
    );

    let mounts_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    w_smb.append(&mounts_box);
    body.append(&g_smb);

    let (g_lan, w_lan) = make_group("Discovered LAN Servers");
    let scan_btn = make_icon_btn("view-refresh-symbolic", "Scan LAN");
    append_row(
        &w_lan,
        "Local Network Discovery",
        Some("mDNS and SMB file servers available on your local network."),
        &scan_btn,
        false,
    );
    let hosts_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    w_lan.append(&hosts_box);
    body.append(&g_lan);
    body.append(&status);

    let mounts_res: Arc<Mutex<Option<Result<Vec<MountEntry>, String>>>> = Arc::new(Mutex::new(None));
    let hosts_res: Arc<Mutex<Option<Result<Vec<DiscoveredHost>, String>>>> =
        Arc::new(Mutex::new(None));

    let trigger_mounts = {
        let mr = mounts_res.clone();
        Rc::new(move || {
            let r = mr.clone();
            thread::spawn(move || {
                let res = netfs::list_mounts();
                if let Ok(mut g) = r.lock() {
                    *g = Some(res);
                }
            });
        })
    };
    let trigger_hosts = {
        let hr = hosts_res.clone();
        Rc::new(move |active: bool| {
            let r = hr.clone();
            thread::spawn(move || {
                let res = netfs::discover(active);
                if let Ok(mut g) = r.lock() {
                    *g = Some(res);
                }
            });
        })
    };

    let open_connect_modal: Rc<dyn Fn(Option<String>)> = {
        let win = parent_win.clone();
        let st_m = status.clone();
        let trig_m = trigger_mounts.clone();
        Rc::new(move |prefill: Option<String>| {
            let dlg = gtk4::Window::builder()
                .transient_for(&win)
                .modal(true)
                .decorated(false)
                .default_width(440)
                .title("Connect to SMB Server")
                .build();
            ferrite_ui::configure_modal_dialog(&dlg);
            let v = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
            v.set_margin_top(20);
            v.set_margin_bottom(20);
            v.set_margin_start(22);
            v.set_margin_end(22);

            v.append(&ferrite_ui::make_modal_header(&dlg, "Connect to SMB Server"));

            let host_e = gtk4::Entry::new();
            host_e.set_placeholder_text(Some("e.g. 192.168.1.10 or nas.local"));
            if let Some(h) = prefill {
                host_e.set_text(&h);
            }
            let share_e = gtk4::Entry::new();
            share_e.set_placeholder_text(Some("e.g. media"));
            let user_e = gtk4::Entry::new();
            user_e.set_placeholder_text(Some("Leave blank for Guest"));
            let pass_e = gtk4::PasswordEntry::new();
            pass_e.set_show_peek_icon(true);
            pass_e.set_placeholder_text(Some("Optional"));
            let auto_chk = gtk4::CheckButton::with_label("Remember & mount on start");
            auto_chk.set_active(true);
            auto_chk.set_margin_top(2);

            v.append(&ferrite_ui::components::make_form_field("Host or IP", &host_e));
            v.append(&ferrite_ui::components::make_form_field("Share Name", &share_e));
            v.append(&ferrite_ui::components::make_form_field("Username", &user_e));
            v.append(&ferrite_ui::components::make_form_field("Password", &pass_e));
            v.append(&auto_chk);

            let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            btns.set_halign(gtk4::Align::End);
            btns.set_margin_top(4);
            let cancel = gtk4::Button::with_label("Cancel");
            let mount_b = gtk4::Button::with_label("Connect & Mount");
            mount_b.add_css_class("suggested-action");
            btns.append(&cancel);
            btns.append(&mount_b);
            v.append(&btns);
            dlg.set_child(Some(&v));

            let d1 = dlg.clone();
            cancel.connect_clicked(move |_| d1.close());
            let d2 = dlg.clone();
            let st_c = st_m.clone();
            let tm_c = trig_m.clone();
            mount_b.connect_clicked(move |_| {
                let host = host_e.text().trim().to_string();
                let share = share_e.text().trim().trim_start_matches('/').to_string();
                let user = user_e.text().trim().to_string();
                let pass = pass_e.text().to_string();
                let guest = user.is_empty();
                let save = auto_chk.is_active();
                if host.is_empty() || share.is_empty() {
                    return;
                }
                d2.close();
                let res: Arc<Mutex<Option<Result<MountEntry, String>>>> = Arc::new(Mutex::new(None));
                let res_t = res.clone();
                thread::spawn(move || {
                    let r = netfs::mount_share(&host, 445, &share, &user, &pass, guest, save, save);
                    if let Ok(mut g) = res_t.lock() {
                        *g = Some(r);
                    }
                });
                let st2 = st_c.clone();
                let tm2 = tm_c.clone();
                glib::timeout_add_local(Duration::from_millis(120), move || {
                    if let Some(r) = res.lock().ok().and_then(|mut g| g.take()) {
                        match r {
                            Ok(m) => {
                                show_banner(&st2, &format!("Mounted {}", m.mount_point), true);
                                tm2();
                            }
                            Err(e) => show_banner(&st2, &e, false),
                        }
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                });
            });
            dlg.present();
        })
    };

    let ocm_b = open_connect_modal.clone();
    connect_btn.connect_clicked(move |_| ocm_b(None));

    let th_s = trigger_hosts.clone();
    let tm_s = trigger_mounts.clone();
    scan_btn.connect_clicked(move |_| {
        tm_s();
        th_s(true);
    });

    trigger_mounts();
    trigger_hosts(false);

    // Poll async netfs results
    let tm_poll = trigger_mounts.clone();
    let st_poll = status.clone();
    let ocm_poll = open_connect_modal.clone();
    glib::timeout_add_local(Duration::from_millis(150), move || {
        if let Some(res) = mounts_res.lock().ok().and_then(|mut g| g.take()) {
            while let Some(c) = mounts_box.first_child() {
                mounts_box.remove(&c);
            }
            match res {
                Ok(list) if !list.is_empty() => {
                    let mut table = ferrite_ui::components::FerTable::new(&[
                        ferrite_ui::components::FerTableCol::new("Share", gtk4::Align::Start, true),
                        ferrite_ui::components::FerTableCol::new("Host", gtk4::Align::Start, false),
                        ferrite_ui::components::FerTableCol::new("Status", gtk4::Align::Start, false),
                        ferrite_ui::components::FerTableCol::new("Mount on Start", gtk4::Align::Start, false),
                        ferrite_ui::components::FerTableCol::new("Actions", gtk4::Align::End, false),
                    ]);

                    for m in list {
                        let share_name = if !m.share.is_empty() {
                            m.share.clone()
                        } else {
                            m.label.clone()
                        };
                        let share_lbl = gtk4::Label::new(Some(&share_name));
                        share_lbl.add_css_class("sh-row-title");
                        share_lbl.set_xalign(0.0);
                        share_lbl.set_ellipsize(pango::EllipsizeMode::End);

                        let host_lbl = gtk4::Label::new(Some(&m.host));
                        host_lbl.add_css_class("fp-mono-dim");
                        host_lbl.set_xalign(0.0);

                        let pill = make_pill(
                            if m.mounted { "Mounted" } else { "Saved" },
                            if m.mounted { "ok" } else { "neutral" },
                        );

                        let auto_sw = gtk4::Switch::new();
                        auto_sw.set_valign(gtk4::Align::Center);
                        auto_sw.set_tooltip_text(Some("Automatically mount this share on login"));
                        auto_sw.set_active(m.auto_mount);
                        {
                            let id_a = m.id.clone();
                            let st_a = st_poll.clone();
                            auto_sw.connect_state_set(move |_, active| {
                                let id_t = id_a.clone();
                                let res: Arc<Mutex<Option<Result<(), String>>>> =
                                    Arc::new(Mutex::new(None));
                                let rt = res.clone();
                                thread::spawn(move || {
                                    let r = netfs::set_auto_mount(&id_t, active);
                                    if let Ok(mut g) = rt.lock() {
                                        *g = Some(r);
                                    }
                                });
                                let st2 = st_a.clone();
                                glib::timeout_add_local(Duration::from_millis(120), move || {
                                    if let Some(r) = res.lock().ok().and_then(|mut g| g.take()) {
                                        match r {
                                            Ok(()) => show_banner(
                                                &st2,
                                                if active {
                                                    "Enabled mount on startup"
                                                } else {
                                                    "Disabled mount on startup"
                                                },
                                                true,
                                            ),
                                            Err(e) => show_banner(&st2, &e, false),
                                        }
                                        return glib::ControlFlow::Break;
                                    }
                                    glib::ControlFlow::Continue
                                });
                                glib::Propagation::Proceed
                            });
                        }

                        // Delete / Forget share button (placed in joined button group)
                        let del_b = make_icon_only_btn("edit-delete-symbolic", "Delete & forget saved share");
                        del_b.add_css_class("destructive-action");
                        {
                            let id_d = m.id.clone();
                            let tm2 = tm_poll.clone();
                            let st2 = st_poll.clone();
                            del_b.connect_clicked(move |_| {
                                let id_t = id_d.clone();
                                let res: Arc<Mutex<Option<Result<String, String>>>> =
                                    Arc::new(Mutex::new(None));
                                let rt = res.clone();
                                thread::spawn(move || {
                                    let r = netfs::forget_share(&id_t);
                                    if let Ok(mut g) = rt.lock() {
                                        *g = Some(r);
                                    }
                                });
                                let tm3 = tm2.clone();
                                let st3 = st2.clone();
                                glib::timeout_add_local(Duration::from_millis(120), move || {
                                    if let Some(r) = res.lock().ok().and_then(|mut g| g.take()) {
                                        match r {
                                            Ok(msg) => {
                                                show_banner(&st3, &msg, true);
                                                tm3();
                                            }
                                            Err(e) => show_banner(&st3, &e, false),
                                        }
                                        return glib::ControlFlow::Break;
                                    }
                                    glib::ControlFlow::Continue
                                });
                            });
                        }

                        let grp = if m.mounted {
                            let open_b = make_icon_btn("document-open-symbolic", "Open");
                            let mp = m.mount_point.clone();
                            open_b.connect_clicked(move |_| {
                                let _ = Command::new("ferrite-files")
                                    .arg(&mp)
                                    .stdin(Stdio::null())
                                    .stdout(Stdio::null())
                                    .stderr(Stdio::null())
                                    .spawn();
                            });
                            let um_b = make_icon_btn("media-eject-symbolic", "Unmount");
                            let mp2 = m.mount_point.clone();
                            let tm2 = tm_poll.clone();
                            let st2 = st_poll.clone();
                            um_b.connect_clicked(move |_| {
                                let mp_t = mp2.clone();
                                let res: Arc<Mutex<Option<Result<String, String>>>> =
                                    Arc::new(Mutex::new(None));
                                let rt = res.clone();
                                thread::spawn(move || {
                                    let r = netfs::unmount_share(&mp_t);
                                    if let Ok(mut g) = rt.lock() {
                                        *g = Some(r);
                                    }
                                });
                                let tm3 = tm2.clone();
                                let st3 = st2.clone();
                                glib::timeout_add_local(Duration::from_millis(120), move || {
                                    if let Some(r) = res.lock().ok().and_then(|mut g| g.take()) {
                                        match r {
                                            Ok(msg) => {
                                                show_banner(&st3, &msg, true);
                                                tm3();
                                            }
                                            Err(e) => show_banner(&st3, &e, false),
                                        }
                                        return glib::ControlFlow::Break;
                                    }
                                    glib::ControlFlow::Continue
                                });
                            });
                            ferrite_ui::components::make_button_group(&[&open_b, &um_b, &del_b])
                        } else {
                            let mnt_b = make_icon_btn("media-playback-start-symbolic", "Mount");
                            let host_m = m.host.clone();
                            let port_m = m.port;
                            let share_m = m.share.clone();
                            let user_m = m.username.clone();
                            let guest_m = m.guest;
                            let auto_m = m.auto_mount;
                            let tm2 = tm_poll.clone();
                            let st2 = st_poll.clone();
                            mnt_b.connect_clicked(move |b| {
                                b.set_sensitive(false);
                                let h = host_m.clone();
                                let sh = share_m.clone();
                                let u = user_m.clone();
                                let res: Arc<Mutex<Option<Result<MountEntry, String>>>> =
                                    Arc::new(Mutex::new(None));
                                let rt = res.clone();
                                thread::spawn(move || {
                                    let r = netfs::mount_share(
                                        &h, port_m, &sh, &u, "", guest_m, true, auto_m,
                                    );
                                    if let Ok(mut g) = rt.lock() {
                                        *g = Some(r);
                                    }
                                });
                                let b_c = b.clone();
                                let tm3 = tm2.clone();
                                let st3 = st2.clone();
                                glib::timeout_add_local(Duration::from_millis(120), move || {
                                    if let Some(r) = res.lock().ok().and_then(|mut g| g.take()) {
                                        b_c.set_sensitive(true);
                                        match r {
                                            Ok(me) => {
                                                show_banner(&st3, &format!("Mounted {}", me.mount_point), true);
                                                tm3();
                                            }
                                            Err(e) => show_banner(&st3, &e, false),
                                        }
                                        return glib::ControlFlow::Break;
                                    }
                                    glib::ControlFlow::Continue
                                });
                            });
                            ferrite_ui::components::make_button_group(&[&mnt_b, &del_b])
                        };

                        table.append_row(&[
                            share_lbl.upcast_ref(),
                            host_lbl.upcast_ref(),
                            pill.upcast_ref(),
                            auto_sw.upcast_ref(),
                            grp.upcast_ref(),
                        ]);
                    }
                    mounts_box.append(&table.grid);
                }
                Ok(_) => {
                    let lbl = gtk4::Label::new(Some("No network drives mounted yet."));
                    lbl.add_css_class("sh-row-sub");
                    append_row(&mounts_box, "Empty", None, &lbl, true);
                }
                Err(e) => {
                    let p = make_pill(&e, "warn");
                    append_row(&mounts_box, "ferrite-netfs", None, &p, true);
                }
            }
        }
        if let Some(res) = hosts_res.lock().ok().and_then(|mut g| g.take()) {
            while let Some(c) = hosts_box.first_child() {
                hosts_box.remove(&c);
            }
            match res {
                Ok(hosts) if !hosts.is_empty() => {
                    let mut table = ferrite_ui::components::FerTable::new(&[
                        ferrite_ui::components::FerTableCol::new("Server", gtk4::Align::Start, true),
                        ferrite_ui::components::FerTableCol::new("Address", gtk4::Align::Start, false),
                        ferrite_ui::components::FerTableCol::new("Protocol", gtk4::Align::Start, false),
                        ferrite_ui::components::FerTableCol::new("Action", gtk4::Align::End, false),
                    ]);
                    for h in hosts {
                        let name_lbl = gtk4::Label::new(Some(&h.name));
                        name_lbl.add_css_class("sh-row-title");
                        name_lbl.set_xalign(0.0);
                        name_lbl.set_ellipsize(pango::EllipsizeMode::End);

                        let addr_lbl = gtk4::Label::new(Some(&h.address));
                        addr_lbl.add_css_class("fp-mono-dim");
                        addr_lbl.set_xalign(0.0);

                        let proto_txt = h.protocols.join(", ").to_ascii_uppercase();
                        let proto_pill = make_pill(
                            if proto_txt.is_empty() { "SMB" } else { &proto_txt },
                            "neutral",
                        );

                        let btn = make_icon_btn("network-server-symbolic", "Connect…");
                        let addr = h.address.clone();
                        let ocm = ocm_poll.clone();
                        btn.connect_clicked(move |_| ocm(Some(addr.clone())));

                        table.append_row(&[
                            name_lbl.upcast_ref(),
                            addr_lbl.upcast_ref(),
                            proto_pill.upcast_ref(),
                            btn.upcast_ref(),
                        ]);
                    }
                    hosts_box.append(&table.grid);
                }
                _ => {
                    let lbl = gtk4::Label::new(Some("Click Scan LAN to search for SMB servers."));
                    lbl.add_css_class("sh-row-sub");
                    append_row(&hosts_box, "No servers discovered", None, &lbl, true);
                }
            }
        }
        glib::ControlFlow::Continue
    });

    scroll
}

// =========================================================================
// Printers (ferrite-printd)
// =========================================================================

pub fn build_printers_page(parent_win: &gtk4::ApplicationWindow) -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Printers",
        Some("Manage IPP/PDF/PCL network printers and active print jobs via ferrite-printd."),
    );
    let status = make_status_banner();

    let (g_top, w_top) = make_group("Print Service");
    let daemon_pill = make_pill("Checking…", "neutral");
    let top_btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let disc_btn = make_icon_btn("view-refresh-symbolic", "Discover");
    let add_btn = make_icon_btn("list-add-symbolic", "Add Printer…");
    add_btn.add_css_class("suggested-action");
    top_btns.append(&disc_btn);
    top_btns.append(&add_btn);
    append_row_with_badge(&w_top, "ferrite-printd", None, &daemon_pill, &top_btns, false);
    body.append(&g_top);

    let (g_pr, w_pr) = make_group("Configured Printers");
    let printers_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    w_pr.append(&printers_box);
    body.append(&g_pr);

    let (g_q, w_q) = make_group("Active Print Queue");
    let jobs_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    w_q.append(&jobs_box);
    body.append(&g_q);
    body.append(&status);

    let snap_slot: Arc<Mutex<Option<PrintSnapshot>>> = Arc::new(Mutex::new(None));
    let spawn_snap = {
        let slot = snap_slot.clone();
        Rc::new(move |f: Box<dyn FnOnce() -> PrintSnapshot + Send>| {
            let s = slot.clone();
            thread::spawn(move || {
                let snap = f();
                if let Ok(mut g) = s.lock() {
                    *g = Some(snap);
                }
            });
        })
    };

    spawn_snap(Box::new(printd::fetch_status));
    let ss_d = spawn_snap.clone();
    disc_btn.connect_clicked(move |_| ss_d(Box::new(printd::discover)));

    {
        let win = parent_win.clone();
        let ss_a = spawn_snap.clone();
        add_btn.connect_clicked(move |_| {
            let dlg = gtk4::Window::builder()
                .transient_for(&win)
                .modal(true)
                .decorated(false)
                .default_width(390)
                .title("Add Network Printer")
                .build();
            ferrite_ui::configure_modal_dialog(&dlg);
            let v = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
            v.set_margin_top(18);
            v.set_margin_bottom(18);
            v.set_margin_start(20);
            v.set_margin_end(20);
            v.append(&ferrite_ui::make_modal_header(&dlg, "Add Network Printer"));
            let host_e = gtk4::Entry::new();
            host_e.set_placeholder_text(Some("e.g. 192.168.1.50 or printer.local"));
            let name_e = gtk4::Entry::new();
            name_e.set_placeholder_text(Some("Optional display name"));
            let btns = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            btns.set_halign(gtk4::Align::End);
            btns.set_margin_top(4);
            let c = gtk4::Button::with_label("Cancel");
            let ok = gtk4::Button::with_label("Add Printer");
            ok.add_css_class("suggested-action");
            btns.append(&c);
            btns.append(&ok);
            v.append(&ferrite_ui::components::make_form_field("Printer Host or IP", &host_e));
            v.append(&ferrite_ui::components::make_form_field("Display Name", &name_e));
            v.append(&btns);
            dlg.set_child(Some(&v));
            let d1 = dlg.clone();
            c.connect_clicked(move |_| d1.close());
            let d2 = dlg.clone();
            let ss2 = ss_a.clone();
            ok.connect_clicked(move |_| {
                let h = host_e.text().trim().to_string();
                let n = name_e.text().trim().to_string();
                if !h.is_empty() {
                    d2.close();
                    ss2(Box::new(move || printd::add_printer(&h, &n)));
                }
            });
            dlg.present();
        });
    }

    let ss_poll = spawn_snap.clone();
    glib::timeout_add_local(Duration::from_millis(160), move || {
        if let Some(snap) = snap_slot.lock().ok().and_then(|mut g| g.take()) {
            set_pill(
                &daemon_pill,
                if snap.daemon_online { "Online" } else { "Offline" },
                if snap.daemon_online { "ok" } else { "err" },
            );
            if let Some(err) = snap.error {
                show_banner(&status, &err, false);
            }
            while let Some(c) = printers_box.first_child() {
                printers_box.remove(&c);
            }
            if snap.printers.is_empty() {
                let l = gtk4::Label::new(Some("No printers configured."));
                l.add_css_class("sh-row-sub");
                append_row(&printers_box, "Empty", None, &l, false);
            } else {
                for (i, p) in snap.printers.into_iter().enumerate() {
                    let row_b = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    row_b.set_valign(gtk4::Align::Center);
                    if !p.is_default {
                        let def_b = make_icon_btn("object-select-symbolic", "Set Default");
                        let id = p.id.clone();
                        let ss = ss_poll.clone();
                        def_b.connect_clicked(move |_| {
                            let id_t = id.clone();
                            ss(Box::new(move || printd::set_default(&id_t)));
                        });
                        row_b.append(&def_b);
                    }
                    let test_b = make_icon_btn("document-print-symbolic", "Test Page");
                    let id2 = p.id.clone();
                    let ss2 = ss_poll.clone();
                    test_b.connect_clicked(move |_| {
                        let id_t = id2.clone();
                        ss2(Box::new(move || printd::print_test_page(&id_t)));
                    });
                    let rem_b = make_icon_btn("edit-delete-symbolic", "Remove");
                    rem_b.add_css_class("destructive-action");
                    let id3 = p.id.clone();
                    let ss3 = ss_poll.clone();
                    rem_b.connect_clicked(move |_| {
                        let id_t = id3.clone();
                        ss3(Box::new(move || printd::remove_printer(&id_t)));
                    });
                    row_b.append(&test_b);
                    row_b.append(&rem_b);

                    let sub = if p.make_model.trim().eq_ignore_ascii_case(p.display_name.trim())
                        || p.make_model.trim().is_empty()
                    {
                        format!("{}  ·  {} ({} DPI)", p.host, p.paper, p.dpi)
                    } else {
                        format!(
                            "{}  ·  {}  ·  {} ({} DPI)",
                            p.host, p.make_model, p.paper, p.dpi
                        )
                    };
                    if p.is_default {
                        let def_pill = make_pill("Default", "info");
                        append_row_with_badge(&printers_box, &p.display_name, Some(&sub), &def_pill, &row_b, i > 0);
                    } else {
                        append_row(&printers_box, &p.display_name, Some(&sub), &row_b, i > 0);
                    }
                }
            }

            while let Some(c) = jobs_box.first_child() {
                jobs_box.remove(&c);
            }
            if snap.jobs.is_empty() {
                let l = gtk4::Label::new(Some("No active print jobs."));
                l.add_css_class("sh-row-sub");
                append_row(&jobs_box, "Queue Clear", None, &l, false);
            } else {
                for (i, j) in snap.jobs.into_iter().enumerate() {
                    let st_pill = make_pill(&j.state, "info");
                    let can = gtk4::Button::with_label("Cancel");
                    let jid = j.id;
                    let ss = ss_poll.clone();
                    can.connect_clicked(move |_| ss(Box::new(move || printd::cancel_job(jid))));
                    let sub = format!("{}  ·  {} copies", j.printer_name, j.copies);
                    append_row_with_badge(&jobs_box, &j.title, Some(&sub), &st_pill, &can, i > 0);
                }
            }
        }
        glib::ControlFlow::Continue
    });

    scroll
}

// =========================================================================
// Time & Date
// =========================================================================

pub fn build_time_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Time & Date",
        Some("Live system clock, NTP network time synchronization, and timezone selection."),
    );
    let cfg = Rc::new(RefCell::new(time_ntp::load_config()));
    let status = make_status_banner();

    // Hero live clock card
    let clock_well = ferrite_ui::make_well();
    let clock_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    clock_row.add_css_class("sh-well-row");
    let clock_ico = gtk4::Image::from_icon_name("ferrite-clock-symbolic");
    clock_ico.set_pixel_size(28);
    let clock_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let time_lbl = gtk4::Label::new(None);
    time_lbl.add_css_class("sh-clock-hero");
    time_lbl.set_halign(gtk4::Align::Start);
    let date_lbl = gtk4::Label::new(None);
    date_lbl.add_css_class("sh-row-sub");
    date_lbl.set_halign(gtk4::Align::Start);
    clock_col.append(&time_lbl);
    clock_col.append(&date_lbl);
    clock_row.append(&clock_ico);
    clock_row.append(&clock_col);
    clock_well.append(&clock_row);
    body.append(&clock_well);

    let (g_tz, w_tz) = make_group("Location & Timezone");
    let tzs = time_ntp::list_timezones();
    let cur_tz = time_ntp::current_timezone();
    let tz_strs: Vec<&str> = tzs.iter().map(|s| s.as_str()).collect();
    let tz_idx = tzs.iter().position(|t| t == &cur_tz).unwrap_or(0) as u32;
    let tz_dd = if tz_strs.is_empty() {
        make_dropdown(&[&cur_tz], 0)
    } else {
        make_dropdown(&tz_strs, tz_idx)
    };
    tz_dd.set_enable_search(true);

    let geo_btn = make_icon_btn("find-location-symbolic", "Detect Location");
    let tz_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    tz_box.append(&tz_dd);
    tz_box.append(&geo_btn);
    append_row(&w_tz, "Timezone", None, &tz_box, false);

    let use24_sw = gtk4::Switch::new();
    use24_sw.set_active(cfg.borrow().use_24h);
    append_row(&w_tz, "24-Hour Clock", None, &use24_sw, true);
    body.append(&g_tz);

    let (g_ntp, w_ntp) = make_group("Network Time (NTP)");
    let ntp_sw = gtk4::Switch::new();
    ntp_sw.set_active(cfg.borrow().ntp_enabled);
    append_row(&w_ntp, "Automatic NTP Sync", None, &ntp_sw, false);

    let srv_entry = gtk4::Entry::new();
    srv_entry.set_text(&cfg.borrow().ntp_server);
    srv_entry.set_size_request(220, -1);
    let sync_btn = make_icon_btn("view-refresh-symbolic", "Sync Now");
    let ntp_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    ntp_box.append(&srv_entry);
    ntp_box.append(&sync_btn);
    append_row(&w_ntp, "NTP Server", None, &ntp_box, true);

    let save_btn = make_icon_btn("document-save-symbolic", "Save Time Settings");
    save_btn.add_css_class("suggested-action");
    append_row(&w_ntp, "Apply Changes", None, &save_btn, true);
    body.append(&g_ntp);
    body.append(&status);

    // Handlers
    {
        let srv = srv_entry.clone();
        let st_n = status.clone();
        sync_btn.connect_clicked(move |b| {
            let server = srv.text().trim().to_string();
            b.set_sensitive(false);
            let res: Arc<Mutex<Option<Result<time_ntp::NtpResult, String>>>> =
                Arc::new(Mutex::new(None));
            let rt = res.clone();
            thread::spawn(move || {
                let r = time_ntp::sync_ntp(&server);
                if let Ok(mut g) = rt.lock() {
                    *g = Some(r);
                }
            });
            let b_c = b.clone();
            let st_c = st_n.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                if let Some(r) = res.lock().ok().and_then(|mut g| g.take()) {
                    b_c.set_sensitive(true);
                    match r {
                        Ok(nr) => show_banner(
                            &st_c,
                            &format!("Synced with {} (offset {:+.1} ms)", nr.server, nr.offset_ms),
                            true,
                        ),
                        Err(e) => show_banner(&st_c, &e, false),
                    }
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            });
        });
    }

    let tzs_rc = Rc::new(tzs);
    {
        let tzs_g = tzs_rc.clone();
        let dd_g = tz_dd.clone();
        let st_g = status.clone();
        geo_btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            let res: Arc<Mutex<Option<Result<time_ntp::GeoLocation, String>>>> =
                Arc::new(Mutex::new(None));
            let rt = res.clone();
            thread::spawn(move || {
                let r = time_ntp::detect_location().map(|geo| {
                    let _ = time_ntp::set_timezone(&geo.timezone);
                    geo
                });
                if let Ok(mut g) = rt.lock() {
                    *g = Some(r);
                }
            });
            let b_c = b.clone();
            let dd_c = dd_g.clone();
            let tzs_c = tzs_g.clone();
            let st_c = st_g.clone();
            glib::timeout_add_local(Duration::from_millis(120), move || {
                if let Some(r) = res.lock().ok().and_then(|mut g| g.take()) {
                    b_c.set_sensitive(true);
                    match r {
                        Ok(geo) => {
                            if let Some(idx) = tzs_c.iter().position(|t| t == &geo.timezone) {
                                dd_c.set_selected(idx as u32);
                            }
                            show_banner(
                                &st_c,
                                &format!("Detected {} ({})", geo.label, geo.timezone),
                                true,
                            );
                        }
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
        let tzs_s = tzs_rc.clone();
        let st_s = status.clone();
        let u24 = use24_sw.clone();
        save_btn.connect_clicked(move |_| {
            if let Some(tz) = tzs_s.get(tz_dd.selected() as usize) {
                let _ = time_ntp::set_timezone(tz);
            }
            let mut c = cfg_s.borrow_mut();
            c.use_24h = u24.is_active();
            c.ntp_enabled = ntp_sw.is_active();
            c.ntp_server = srv_entry.text().trim().to_string();
            match time_ntp::save_config(&c) {
                Ok(()) => show_banner(&st_s, "Saved time and timezone settings", true),
                Err(e) => show_banner(&st_s, &e, false),
            }
        });
    }

    // Live 500ms clock updater (`format_local_now` returns `(date, time, tz)`)
    let update_clock = {
        let tl = time_lbl.clone();
        let dl = date_lbl.clone();
        let u24 = use24_sw.clone();
        move || {
            let (d_str, t_str, tz_str) = time_ntp::format_local_now(u24.is_active());
            tl.set_text(&t_str);
            dl.set_text(&format!("{d_str}  ·  {tz_str}"));
        }
    };
    update_clock();
    glib::timeout_add_local(Duration::from_millis(500), move || {
        update_clock();
        glib::ControlFlow::Continue
    });

    scroll
}

// =========================================================================
// Sensors & Telemetry
// =========================================================================

pub fn build_sensors_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page(
        "Sensors",
        Some("Real-time CPU, GPU, NVMe, fan, power (RAPL), and memory telemetry."),
    );

    let (g_cpu, w_cpu) = make_group("Processor & Memory");
    let cpu_temp_lbl = gtk4::Label::new(Some("—"));
    cpu_temp_lbl.add_css_class("fp-mono");
    let cpu_pwr_lbl = gtk4::Label::new(Some("—"));
    cpu_pwr_lbl.add_css_class("fp-mono");
    let cpu_freq_lbl = gtk4::Label::new(Some("—"));
    cpu_freq_lbl.add_css_class("fp-mono");
    let mem_lbl = gtk4::Label::new(Some("—"));
    mem_lbl.add_css_class("fp-mono");
    let mem_bar = gtk4::ProgressBar::new();
    mem_bar.set_size_request(200, -1);
    mem_bar.set_valign(gtk4::Align::Center);
    let mem_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    mem_box.append(&mem_bar);
    mem_box.append(&mem_lbl);

    let has_rapl = system::has_rapl_energy();
    append_row(&w_cpu, "CPU Package Temperature", None, &cpu_temp_lbl, false);
    if has_rapl {
        append_row(&w_cpu, "CPU Power Draw (RAPL)", None, &cpu_pwr_lbl, true);
    }
    append_row(&w_cpu, "CPU Clock", None, &cpu_freq_lbl, true);
    append_row(&w_cpu, "Memory Usage", None, &mem_box, true);
    body.append(&g_cpu);

    // ---- Graphics (GPU) ----
    let (g_gpu, w_gpu) = make_group("Graphics (GPU)");
    let gpu_name_lbl = gtk4::Label::new(Some("Detecting…"));
    gpu_name_lbl.add_css_class("ferrite-cell-name");
    let gpu_temp_lbl = gtk4::Label::new(Some("—"));
    gpu_temp_lbl.add_css_class("fp-mono");
    let gpu_pwr_lbl = gtk4::Label::new(Some("—"));
    gpu_pwr_lbl.add_css_class("fp-mono");
    let gpu_vram_lbl = gtk4::Label::new(Some("—"));
    gpu_vram_lbl.add_css_class("fp-mono");
    let gpu_vram_bar = gtk4::ProgressBar::new();
    gpu_vram_bar.set_size_request(200, -1);
    gpu_vram_bar.set_valign(gtk4::Align::Center);
    let gpu_vram_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    gpu_vram_box.append(&gpu_vram_bar);
    gpu_vram_box.append(&gpu_vram_lbl);
    append_row(&w_gpu, "GPU Model", None, &gpu_name_lbl, false);
    append_row(&w_gpu, "GPU Temperature", None, &gpu_temp_lbl, true);
    append_row(&w_gpu, "GPU Power Draw", None, &gpu_pwr_lbl, true);
    append_row(&w_gpu, "VRAM Usage", None, &gpu_vram_box, true);
    g_gpu.set_visible(false);
    body.append(&g_gpu);

    let (g_extra, w_extra) = make_group("Storage, Board & Cooling");
    let extra_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    w_extra.append(&extra_box);
    body.append(&g_extra);

    let gpu_slot: Arc<Mutex<Option<Option<system::GpuTelemetry>>>> = Arc::new(Mutex::new(None));
    let gpu_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let spawn_gpu_poll = {
        let slot = gpu_slot.clone();
        let busy = gpu_busy.clone();
        move || {
            if busy.swap(true, std::sync::atomic::Ordering::AcqRel) {
                return;
            }
            let s = slot.clone();
            let b = busy.clone();
            thread::spawn(move || {
                let res = system::read_gpu_telemetry();
                if let Ok(mut g) = s.lock() {
                    *g = Some(res);
                }
                b.store(false, std::sync::atomic::Ordering::Release);
            });
        }
    };
    spawn_gpu_poll();

    let rapl = Rc::new(RefCell::new(RaplTracker::new()));
    let refresh = Rc::new(move || {
        let snap = system::read_sensors(&mut rapl.borrow_mut());
        if let Some(gpu_opt) = gpu_slot.lock().ok().and_then(|mut g| g.take()) {
            if let Some(gpu) = gpu_opt {
                g_gpu.set_visible(true);
                gpu_name_lbl.set_text(&gpu.name);
                if let Some(t) = gpu.temp_c {
                    gpu_temp_lbl.set_text(&format!("{t:.1} °C"));
                }
                if let Some(w) = gpu.power_watts {
                    gpu_pwr_lbl.set_text(&format!("{w:.1} W"));
                }
                if let (Some(used), Some(tot)) = (gpu.vram_used_mb, gpu.vram_total_mb) {
                    let frac = if tot > 0.0 { (used / tot).clamp(0.0, 1.0) } else { 0.0 };
                    gpu_vram_bar.set_fraction(frac);
                    gpu_vram_lbl.set_text(&format!("{:.1} / {:.1} GiB", used / 1024.0, tot / 1024.0));
                }
            }
        }
        spawn_gpu_poll();
        if let Some(t) = snap.pkg_temp_c.or(snap.max_core_temp_c) {
            cpu_temp_lbl.set_text(&format!("{t:.1} °C"));
        } else {
            cpu_temp_lbl.set_text("—");
        }
        if let Some(w) = snap.cpu_watts {
            cpu_pwr_lbl.set_text(&format!("{w:.1} W"));
        }
        if let Some(mhz) = snap.cpu_freq_mhz {
            cpu_freq_lbl.set_text(&format!("{:.2} GHz", mhz as f64 / 1000.0));
        } else {
            cpu_freq_lbl.set_text("—");
        }
        let frac = if snap.mem_total_gb > 0.0 {
            (snap.mem_used_gb / snap.mem_total_gb).clamp(0.0, 1.0)
        } else {
            0.0
        };
        mem_bar.set_fraction(frac);
        mem_lbl.set_text(&format!("{:.1} / {:.1} GiB", snap.mem_used_gb, snap.mem_total_gb));

        while let Some(c) = extra_box.first_child() {
            extra_box.remove(&c);
        }
        let mut idx = 0usize;
        for (name, temp) in snap.nvme_temps.iter().chain(snap.board_temps.iter()) {
            let v = gtk4::Label::new(Some(&format!("{temp:.1} °C")));
            v.add_css_class("fp-mono");
            append_row(&extra_box, name, None, &v, idx > 0);
            idx += 1;
        }
        for (name, rpm) in &snap.fans {
            let v = gtk4::Label::new(Some(&format!("{rpm} RPM")));
            v.add_css_class("fp-mono");
            append_row(&extra_box, name, None, &v, idx > 0);
            idx += 1;
        }
        for (name, volts) in snap.voltages.iter().take(4) {
            let v = gtk4::Label::new(Some(&format!("{volts:.3} V")));
            v.add_css_class("fp-mono");
            append_row(&extra_box, name, None, &v, idx > 0);
            idx += 1;
        }
        if idx == 0 {
            let l = gtk4::Label::new(Some("No additional hwmon sensors reported."));
            l.add_css_class("sh-row-sub");
            append_row(&extra_box, "Sensors", None, &l, false);
        }
    });

    refresh();
    // Fast initial tick at 200ms so GPU telemetry & RAPL wattage populate immediately on page open
    let r_init = refresh.clone();
    glib::timeout_add_local_once(Duration::from_millis(200), move || {
        r_init();
    });
    glib::timeout_add_local(Duration::from_secs(1), move || {
        refresh();
        glib::ControlFlow::Continue
    });

    scroll
}

// =========================================================================
// About
// =========================================================================

pub fn build_about_page() -> gtk4::ScrolledWindow {
    let (scroll, body) = wrap_page("About", Some("Ferrite OS system hardware and desktop stack."));

    let mut rapl = RaplTracker::new();
    let snap = system::read_sensors(&mut rapl);

    let hero = ferrite_ui::make_well();
    let hrow = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    hrow.add_css_class("sh-well-row");
    let logo = gtk4::Image::from_icon_name("ferrite-os");
    logo.set_pixel_size(48);
    let hcol = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    let htitle_txt = if snap.os_name.trim().eq_ignore_ascii_case("ferrite") {
        "Ferrite OS".to_string()
    } else {
        snap.os_name.clone()
    };
    let htitle = gtk4::Label::new(Some(&htitle_txt));
    htitle.add_css_class("sh-page-title");
    htitle.set_halign(gtk4::Align::Start);
    let hsub = gtk4::Label::new(Some("Rust x86-64 Kernel · Wayland (labwc) · Native GTK4 Desktop"));
    hsub.add_css_class("sh-row-sub");
    hsub.set_halign(gtk4::Align::Start);
    hcol.append(&htitle);
    hcol.append(&hsub);
    hrow.append(&logo);
    hrow.append(&hcol);
    hero.append(&hrow);
    body.append(&hero);

    let (g_sys, w_sys) = make_group("System Details");
    let kv = |well: &gtk4::Box, k: &str, v: &str, mono: bool, sep: bool| {
        let lbl = gtk4::Label::new(Some(v));
        lbl.add_css_class(if mono { "fp-mono" } else { "ferrite-cell-name" });
        lbl.set_selectable(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        append_row(well, k, None, &lbl, sep);
    };
    kv(&w_sys, "Kernel", &snap.kernel_ver, true, false);
    kv(
        &w_sys,
        "Processor",
        &format!("{} ({} threads)", snap.cpu_model, snap.cpu_cores),
        false,
        true,
    );
    let gpu_about_lbl = gtk4::Label::new(Some("Detecting…"));
    gpu_about_lbl.add_css_class("ferrite-cell-name");
    gpu_about_lbl.set_selectable(true);
    gpu_about_lbl.set_ellipsize(pango::EllipsizeMode::End);
    append_row(&w_sys, "Graphics", None, &gpu_about_lbl, true);
    {
        let slot: Arc<Mutex<Option<Option<system::GpuTelemetry>>>> = Arc::new(Mutex::new(None));
        let s_t = slot.clone();
        thread::spawn(move || {
            let res = system::read_gpu_telemetry();
            if let Ok(mut g) = s_t.lock() {
                *g = Some(res);
            }
        });
        let lbl = gpu_about_lbl.clone();
        glib::timeout_add_local(Duration::from_millis(80), move || {
            if let Some(res) = slot.lock().ok().and_then(|mut g| g.take()) {
                if let Some(gpu) = res {
                    if let Some(tot) = gpu.vram_total_mb {
                        lbl.set_text(&format!("{} ({:.0} GiB)", gpu.name, tot / 1024.0));
                    } else {
                        lbl.set_text(&gpu.name);
                    }
                } else {
                    lbl.set_text("Integrated / DRM");
                }
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
    kv(&w_sys, "Memory", &format!("{:.1} GiB", snap.mem_total_gb), true, true);
    kv(&w_sys, "Uptime", &snap.uptime_str, true, true);
    kv(&w_sys, "Desktop Toolkit", "GTK4 · Native Rust", false, true);
    body.append(&g_sys);

    scroll
}
