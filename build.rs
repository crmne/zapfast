//! Compiles translations, embeds the icon and version information in
//! Windows executables, and weak-links ScreenCaptureKit on macOS.

fn main() {
    fastframe_i18n::build::compile_catalogs("assets/i18n");

    // ZapFast runs on macOS 11, and ScreenCaptureKit (screen sharing in calls)
    // arrived in 12.3: weak-linked, an older macOS starts ZapFast without it,
    // and `screen::macos` checks for its classes before using them.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    }

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=packaging/windows/zapfast.ico");
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("packaging/windows/zapfast.ico")
            .set("ProductName", "ZapFast")
            .set("FileDescription", "ZapFast");
        if let Err(error) = resource.compile() {
            println!("cargo:warning=Windows resources not embedded: {error}");
        }
    }
}
