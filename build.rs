//! Compiles translations and embeds the icon and version information in
//! Windows executables.

/// The output of `git <args>` in the package root, trimmed, when git and
/// the ref are available. Packaging builds without a checkout embed no
/// revision and fall back to the documented fork base in `identity.rs`.
fn git_revision(args: &[&str]) -> Option<String> {
    let root = std::env::var_os("CARGO_MANIFEST_DIR")?;
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn main() {
    fastframe_i18n::build::compile_catalogs("assets/i18n");

    // Embed the integrated upstream revision and this build's fork
    // revision for the About screen. No network is involved.
    println!("cargo:rerun-if-env-changed=WHATSAPPRUST_UPSTREAM_REVISION");
    if let Some(revision) = std::env::var_os("WHATSAPPRUST_UPSTREAM_REVISION") {
        println!(
            "cargo:rustc-env=WHATSAPPRUST_UPSTREAM_REVISION={}",
            revision.to_string_lossy()
        );
    } else if let Some(revision) = git_revision(&["rev-parse", "refs/remotes/upstream/main"]) {
        println!("cargo:rustc-env=WHATSAPPRUST_UPSTREAM_REVISION={revision}");
    }
    if let Some(revision) = git_revision(&["rev-parse", "HEAD"]) {
        println!("cargo:rustc-env=WHATSAPPRUST_BUILD_REVISION={revision}");
    }

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=packaging/windows/whatsappRust.ico");
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("packaging/windows/whatsappRust.ico")
            .set("ProductName", "whatsappRust")
            .set("FileDescription", "whatsappRust");
        if let Err(error) = resource.compile() {
            println!("cargo:warning=Windows resources not embedded: {error}");
        }
    }
}
