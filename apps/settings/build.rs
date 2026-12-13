use std::process::Command;

fn link_pkg(pkg: &str, fallback: &[&str]) {
    if let Ok(out) = Command::new("pkg-config").args(["--libs", pkg]).output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            for tok in s.split_whitespace() {
                if let Some(lib) = tok.strip_prefix("-l") {
                    println!("cargo:rustc-link-lib={lib}");
                } else if let Some(dir) = tok.strip_prefix("-L") {
                    println!("cargo:rustc-link-search=native={dir}");
                }
            }
            return;
        }
    }
    for lib in fallback {
        println!("cargo:rustc-link-lib={lib}");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=../../theme/gtk-4.0/gtk.css");
    // CRITICAL (gtk4-layer-shell/linking.md): libgtk4-layer-shell MUST appear BEFORE
    // libwayland-client in DT_NEEDED so its Wayland interposition hooks load first.
    println!("cargo:rustc-link-arg=-Wl,--no-as-needed");
    println!("cargo:rustc-link-arg=-lgtk4-layer-shell");
    println!("cargo:rustc-link-arg=-Wl,--as-needed");
    link_pkg("alsa", &["asound"]);
}
