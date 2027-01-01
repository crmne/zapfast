//! Compiles translations and embeds the icon and version information in
//! Windows executables.

fn main() {
    fastframe_i18n::build::compile_catalogs("assets/i18n");
    println!("cargo:rustc-check-cfg=cfg(zapfast_apple_translation)");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        apple_translation();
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

// TranslationSession is Swift-only. Compile for the Cargo target (the release
// also builds Intel on Apple Silicon), and weak-link newer APIs on older Macs.
fn apple_translation() {
    use std::{env, path::PathBuf, process::Command};

    let source = "src/translation/Apple.swift";
    println!("cargo:rerun-if-changed={source}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let target = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64-apple-macosx11.0",
        "x86_64" => "x86_64-apple-macosx11.0",
        arch => panic!("unsupported Mac architecture {arch}"),
    };
    // Sandboxed builds such as Nix on Darwin don't have Xcode. Use the
    // same optional local provider as other platforms in that case.
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    let compiler = Command::new("xcrun").args(["--find", "swiftc"]).output();
    let compiler = match compiler {
        Ok(output) if output.status.success() => output,
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            panic!("looking up swiftc: {error}")
        }
        _ => {
            println!(
                "cargo:warning=Apple Translation disabled because xcrun could not locate swiftc"
            );
            return;
        }
    };
    let swift = PathBuf::from(String::from_utf8(compiler.stdout).unwrap().trim());
    let status = Command::new("xcrun")
        .args(["--sdk", "macosx", "swiftc"])
        .args([
            "-target",
            target,
            "-parse-as-library",
            "-O",
            "-emit-library",
            "-static",
            "-module-name",
            "ZapFastTranslation",
            source,
            "-o",
        ])
        .arg(out.join("libZapFastTranslation.a"))
        .status()
        .unwrap();
    assert!(status.success(), "building the Apple translation bridge");
    println!("cargo:rustc-cfg=zapfast_apple_translation");
    let libraries = swift.parent().unwrap().join("../lib/swift/macosx");
    println!("cargo:rustc-link-search=native={}", libraries.display());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ZapFastTranslation");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}
