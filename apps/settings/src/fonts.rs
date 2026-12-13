//! Font smoothing, hinting, subpixel rendering, and FreeType interpreter configuration.
//!
//! Writes user fontconfig (`~/.config/fontconfig/conf.d/10-ferrite-fonts.conf`),
//! system `/etc/fonts/local.conf` (when writable/sudo), GTK3 `~/.config/gtk-3.0/settings.ini`,
//! and `~/.config/ferrite/font-smoothing.env` (sourced by `desktop` & `autostart`), then
//! refreshes the fontconfig cache.

use crate::audio::write_system_file;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub struct FontSmoothingConfig {
    pub antialias: bool,
    pub hinting: bool,
    pub hintstyle: String,     // hintnone | hintslight | hintmedium | hintfull
    pub rgba: String,          // none | rgb | bgr | vrgb | vbgr
    pub lcdfilter: String,     // lcdnone | lcddefault | lcdlight | lcdlegacy
    pub autohint: bool,
    pub embeddedbitmap: bool,
    pub ft_interpreter: u32,   // 40 (Modern), 38 (Infinality), 35 (Classic)
}

impl Default for FontSmoothingConfig {
    fn default() -> Self {
        Self {
            antialias: true,
            hinting: true,
            hintstyle: "hintslight".into(),
            rgba: "none".into(),
            lcdfilter: "lcdnone".into(),
            autohint: false,
            embeddedbitmap: false,
            ft_interpreter: 40,
        }
    }
}

pub fn env_path() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
    format!("{home}/.config/ferrite/font-smoothing.env")
}

pub fn user_fontconfig_path() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
    format!("{home}/.config/fontconfig/conf.d/10-ferrite-fonts.conf")
}

pub fn gtk_settings_path() -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
    format!("{home}/.config/gtk-3.0/settings.ini")
}

pub fn load_config() -> FontSmoothingConfig {
    let mut c = FontSmoothingConfig::default();
    if let Ok(text) = fs::read_to_string(env_path()) {
        for line in text.lines() {
            let line = line.trim().strip_prefix("export ").unwrap_or(line.trim());
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim().trim_matches('"').trim_matches('\'');
            match k.trim() {
                "FC_ANTIALIAS" => c.antialias = v != "false" && v != "0",
                "FC_HINTING" => c.hinting = v != "false" && v != "0",
                "FC_HINTSTYLE" if !v.is_empty() => c.hintstyle = v.to_string(),
                "FC_RGBA" if !v.is_empty() => c.rgba = v.to_string(),
                "FC_LCDFILTER" if !v.is_empty() => c.lcdfilter = v.to_string(),
                "FC_AUTOHINT" => c.autohint = v == "true" || v == "1",
                "FC_EMBEDDEDBITMAP" => c.embeddedbitmap = v == "true" || v == "1",
                "FREETYPE_PROPERTIES" => {
                    if let Some(idx) = v.find("interpreter-version=") {
                        let num_s: String = v[idx + "interpreter-version=".len()..]
                            .chars()
                            .take_while(|ch| ch.is_ascii_digit())
                            .collect();
                        if let Ok(n) = num_s.parse::<u32>() {
                            c.ft_interpreter = n;
                        }
                    }
                }
                _ => {}
            }
        }
        return c;
    }

    // Fall back to reading ~/.config/fontconfig/conf.d/10-ferrite-fonts.conf or /etc/fonts/local.conf
    for cand in [user_fontconfig_path(), "/etc/fonts/local.conf".into()] {
        if let Ok(xml) = fs::read_to_string(&cand) {
            if xml.contains("name=\"antialias\"") && xml.contains("<bool>false</bool>") {
                c.antialias = false;
            }
            for hs in ["hintnone", "hintslight", "hintmedium", "hintfull"] {
                if xml.contains(&format!("<const>{hs}</const>")) {
                    c.hintstyle = hs.into();
                }
            }
            for rg in ["none", "rgb", "bgr", "vrgb", "vbgr"] {
                if xml.contains(&format!("name=\"rgba\"")) && xml.contains(&format!("<const>{rg}</const>")) {
                    c.rgba = rg.into();
                }
            }
            for lf in ["lcdnone", "lcddefault", "lcdlight", "lcdlegacy"] {
                if xml.contains(&format!("<const>{lf}</const>")) {
                    c.lcdfilter = lf.into();
                }
            }
            break;
        }
    }
    c
}

pub fn preset_config(id: &str) -> FontSmoothingConfig {
    match id {
        "smooth" => FontSmoothingConfig {
            antialias: true,
            hinting: false,
            hintstyle: "hintnone".into(),
            rgba: "none".into(),
            lcdfilter: "lcdnone".into(),
            autohint: false,
            embeddedbitmap: false,
            ft_interpreter: 40,
        },
        "subpixel" => FontSmoothingConfig {
            antialias: true,
            hinting: true,
            hintstyle: "hintslight".into(),
            rgba: "rgb".into(),
            lcdfilter: "lcddefault".into(),
            autohint: false,
            embeddedbitmap: false,
            ft_interpreter: 40,
        },
        "sharp" => FontSmoothingConfig {
            antialias: true,
            hinting: true,
            hintstyle: "hintfull".into(),
            rgba: "none".into(),
            lcdfilter: "lcdnone".into(),
            autohint: false,
            embeddedbitmap: false,
            ft_interpreter: 35,
        },
        _ => FontSmoothingConfig::default(), // "crisp" (Ferrite Crisp HiDPI)
    }
}

pub fn detect_preset(c: &FontSmoothingConfig) -> &'static str {
    if c.antialias && c.hinting && c.hintstyle == "hintslight" && c.rgba == "none" && !c.autohint && c.ft_interpreter == 40 {
        "crisp"
    } else if c.antialias && (!c.hinting || c.hintstyle == "hintnone") && c.rgba == "none" {
        "smooth"
    } else if c.antialias && c.hinting && c.hintstyle == "hintslight" && c.rgba == "rgb" && c.lcdfilter == "lcddefault" {
        "subpixel"
    } else if c.antialias && c.hinting && c.hintstyle == "hintfull" && c.rgba == "none" && c.ft_interpreter == 35 {
        "sharp"
    } else {
        "custom"
    }
}

pub fn apply_config(c: &FontSmoothingConfig) -> Result<String, String> {
    let eff_hintstyle = if c.hinting { c.hintstyle.as_str() } else { "hintnone" };
    let cairo_aa = if !c.antialias {
        "none"
    } else if c.rgba == "none" {
        "gray"
    } else {
        "subpixel"
    };

    let xml = format!(
        "<?xml version=\"1.0\"?>\n\
         <!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n\
         <fontconfig>\n\
           <!-- Managed by Ferrite Settings -->\n\
           <match target=\"font\">\n\
             <edit name=\"antialias\" mode=\"assign\" binding=\"strong\"><bool>{aa}</bool></edit>\n\
             <edit name=\"hinting\" mode=\"assign\" binding=\"strong\"><bool>{hi}</bool></edit>\n\
             <edit name=\"hintstyle\" mode=\"assign\" binding=\"strong\"><const>{hs}</const></edit>\n\
             <edit name=\"autohint\" mode=\"assign\" binding=\"strong\"><bool>{ah}</bool></edit>\n\
             <edit name=\"rgba\" mode=\"assign\" binding=\"strong\"><const>{rg}</const></edit>\n\
             <edit name=\"lcdfilter\" mode=\"assign\" binding=\"strong\"><const>{lf}</const></edit>\n\
             <edit name=\"embeddedbitmap\" mode=\"assign\" binding=\"strong\"><bool>{eb}</bool></edit>\n\
           </match>\n\
           <match target=\"font\">\n\
             <test name=\"color\" compare=\"eq\"><bool>true</bool></test>\n\
             <edit name=\"embeddedbitmap\" mode=\"assign\" binding=\"strong\"><bool>true</bool></edit>\n\
           </match>\n\
         </fontconfig>\n",
        aa = c.antialias,
        hi = c.hinting,
        hs = eff_hintstyle,
        ah = c.autohint,
        rg = c.rgba,
        lf = c.lcdfilter,
        eb = c.embeddedbitmap,
    );

    // 1. User fontconfig
    let fc_user = user_fontconfig_path();
    if let Some(parent) = Path::new(&fc_user).parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&fc_user, &xml).map_err(|e| format!("write {fc_user}: {e}"))?;

    // 2. System fontconfig (/etc/fonts/local.conf) so Chromium/Electron & all users match
    let _ = write_system_file("/etc/fonts/local.conf", &xml);

    // 3. Env file sourced by desktop & labwc autostart
    let env_file = env_path();
    if let Some(parent) = Path::new(&env_file).parent() {
        let _ = fs::create_dir_all(parent);
    }
    let env_body = format!(
        "# Managed by Ferrite Settings\n\
         export FREETYPE_PROPERTIES=\"truetype:interpreter-version={ft}\"\n\
         export FC_ANTIALIAS={aa}\n\
         export FC_HINTING={hi}\n\
         export FC_HINTSTYLE={hs}\n\
         export FC_AUTOHINT={ah}\n\
         export FC_RGBA={rg}\n\
         export FC_LCDFILTER={lf}\n\
         export FC_EMBEDDEDBITMAP={eb}\n\
         export CAIRO_ANTIALIAS={caa}\n\
         export XFT_ANTIALIAS={aa_i}\n\
         export XFT_HINTING={hi_i}\n\
         export XFT_HINTSTYLE={hs}\n\
         export XFT_AUTOHINT={ah_i}\n\
         export XFT_RGBA={rg}\n",
        ft = c.ft_interpreter,
        aa = c.antialias,
        hi = c.hinting,
        hs = eff_hintstyle,
        ah = c.autohint,
        rg = c.rgba,
        lf = c.lcdfilter,
        eb = c.embeddedbitmap,
        caa = cairo_aa,
        aa_i = if c.antialias { 1 } else { 0 },
        hi_i = if c.hinting { 1 } else { 0 },
        ah_i = if c.autohint { 1 } else { 0 },
    );
    fs::write(&env_file, &env_body).map_err(|e| format!("write {env_file}: {e}"))?;

    // 4. Update ~/.config/gtk-3.0/settings.ini and ~/.config/gtk-4.0/settings.ini XFT keys in place
    let home = std::env::var("HOME").unwrap_or_else(|_| "/root".into());
    for (user_ini, sys_ini) in [
        (gtk_settings_path(), "/etc/gtk-3.0/settings.ini"),
        (
            format!("{home}/.config/gtk-4.0/settings.ini"),
            "/etc/gtk-4.0/settings.ini",
        ),
    ] {
        let existing = fs::read_to_string(&user_ini)
            .or_else(|_| fs::read_to_string(sys_ini))
            .unwrap_or_else(|_| "[Settings]\n".into());
        let mut lines: Vec<String> = existing
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.starts_with("gtk-xft-antialias=")
                    && !t.starts_with("gtk-xft-hinting=")
                    && !t.starts_with("gtk-xft-hintstyle=")
                    && !t.starts_with("gtk-xft-rgba=")
            })
            .map(String::from)
            .collect();
        if !lines.iter().any(|l| l.trim() == "[Settings]") {
            lines.insert(0, "[Settings]".into());
        }
        lines.push(format!("gtk-xft-antialias={}", if c.antialias { 1 } else { 0 }));
        lines.push(format!("gtk-xft-hinting={}", if c.hinting { 1 } else { 0 }));
        lines.push(format!("gtk-xft-hintstyle={eff_hintstyle}"));
        lines.push(format!("gtk-xft-rgba={}", c.rgba));
        if let Some(parent) = Path::new(&user_ini).parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&user_ini, lines.join("\n") + "\n");
    }

    // 5. Refresh fontconfig cache asynchronously
    let _ = Command::new("fc-cache")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();

    Ok("Saved font smoothing settings".into())
}
