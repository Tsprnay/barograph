// Embeds the application manifest. It matters: a layered *child* window (our strip
// lives inside the taskbar window) only works when the manifest declares Windows 8+
// support, and per-monitor-v2 DPI awareness keeps the graphs sharp on scaled screens.
use embed_manifest::manifest::{DpiAwareness, SupportedOS};
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(
            new_manifest("Barograph")
                .supported_os(SupportedOS::Windows7..=SupportedOS::Windows10)
                .dpi_awareness(DpiAwareness::PerMonitorV2),
        )
        .expect("unable to embed manifest");
    }
    // The release workflows set the version; only their builds update themselves.
    let given = std::env::var("APP_VERSION").ok();
    println!("cargo:rustc-env=APP_OFFICIAL={}", if given.is_some() { "yes" } else { "no" });
    println!("cargo:rustc-env=APP_VERSION={}", given.unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap()));
    println!("cargo:rerun-if-env-changed=APP_VERSION");
    println!("cargo:rerun-if-changed=build.rs");
}
