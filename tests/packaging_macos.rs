//! The macOS bundle carries the launch agent that starts ZapFast in the tray
//! at login, exactly as fastframe-autostart registers it.
use std::fs;
use std::path::PathBuf;

/// A packaging file as committed. A Windows checkout may turn its line
/// endings into CRLF; the bundle is built on macOS, from LF.
fn packaging(file: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("packaging/macos")
        .join(file);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
        .replace("\r\n", "\n")
}

#[test]
fn the_bundle_carries_the_agent_that_starts_in_the_tray() {
    // The identifier from before the rename, which the linked device and the
    // keychain entries still go by.
    let id = "me.paolino.fastsapp";
    assert!(packaging("Info.plist").contains(&format!("<string>{id}</string>")));
    assert_eq!(
        packaging("autostart.plist"),
        fastframe_autostart::macos_agent_plist(id, fastframe_autostart::START_HIDDEN),
        "the committed agent is the one the crate expects"
    );
    let bundle = packaging("bundle.sh");
    assert!(bundle.contains(&format!("identifier={id}\n")));
    assert!(
        bundle.contains(
            r#""$here/autostart.plist" "$app/Contents/Library/LaunchAgents/$identifier.autostart.plist""#
        ),
        "bundle.sh copies it where SMAppService looks: {}",
        fastframe_autostart::macos_agent_plist_name(id)
    );
}

#[test]
fn the_bundle_follows_the_gpu_that_drives_the_screen() {
    // Without it, a dual-GPU Intel Mac keeps ZapFast's OpenGL context on the
    // discrete GPU, and a forced switch to the integrated one leaves every
    // window it opens blank until a relaunch.
    assert!(
        packaging("Info.plist").contains("<key>NSSupportsAutomaticGraphicsSwitching</key><true/>")
    );
}

#[test]
fn the_bundle_turns_off_the_large_allocation_cache() {
    // Without it, macOS 26 keeps large freed blocks for reuse and still counts
    // them as used by ZapFast.
    let plist = packaging("Info.plist");
    // A setting commented out is not set.
    let live: String = plist
        .split("<!--")
        .map(|part| part.split_once("-->").map_or(part, |(_, live)| live))
        .collect();
    let (environment, _) = live
        .split_once("<key>LSEnvironment</key>")
        .and_then(|(_, rest)| rest.split_once("</dict>"))
        .expect("Info.plist sets an environment");
    assert!(environment.contains("<key>MallocLargeCache</key><string>0</string>"));
}
