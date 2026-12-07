//! WhatsApp link parsing and OS-level deep-link registration (`whatsapp://`,
//! `wa://`, `whatsapp-send://`) so invite and chat links open in ZapFast
//! rather than redirecting to WhatsApp Web.

/// Parsed destination of a WhatsApp web or deep link pasted into the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedLink {
    GroupInvite(String),
    Chat(crate::target::Request),
    Call { token: String, video: bool },
}

/// Parses a WhatsApp link (`chat.whatsapp.com/...`, `wa.me/...`,
/// `api.whatsapp.com/send?...`, `whatsapp://...`, `wa://...`,
/// `call.whatsapp.com/...`, or a phone number).
pub fn parse_link(raw: &str) -> Option<ParsedLink> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(code) = crate::safety::group_invite_code(trimmed) {
        return Some(ParsedLink::GroupInvite(code));
    }
    if let Some((token, video)) = crate::safety::call_link(trimmed) {
        return Some(ParsedLink::Call { token, video });
    }
    if let Some(request) = crate::target::parse(trimmed) {
        return Some(ParsedLink::Chat(request));
    }
    None
}

/// Registers ZapFast as the current user's handler for `whatsapp://`, `wa://`,
/// and `whatsapp-send://` URLs where the OS supports runtime registration.
pub fn register_os_handlers() -> Result<String, String> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_str = exe.display().to_string();
        let command = format!("\"{exe_str}\" \"%1\"");
        let icon = format!("\"{exe_str}\",0");
        for scheme in ["whatsapp", "wa", "whatsapp-send"] {
            let base = format!("HKCU\\Software\\Classes\\{scheme}");
            run_reg(&["add", &base, "/ve", "/d", &format!("URL:{scheme}"), "/f"])?;
            run_reg(&["add", &base, "/v", "URL Protocol", "/d", "", "/f"])?;
            run_reg(&[
                "add",
                &format!("{base}\\DefaultIcon"),
                "/ve",
                "/d",
                &icon,
                "/f",
            ])?;
            run_reg(&[
                "add",
                &format!("{base}\\shell\\open\\command"),
                "/ve",
                "/d",
                &command,
                "/f",
            ])?;
        }
        Ok(
            "Registered whatsapp://, wa://, and whatsapp-send:// handlers for this user."
                .to_owned(),
        )
    }
    #[cfg(target_os = "linux")]
    {
        let out = std::process::Command::new("xdg-mime")
            .args([
                "default",
                "zapfast.desktop",
                "x-scheme-handler/whatsapp",
                "x-scheme-handler/wa",
                "x-scheme-handler/whatsapp-send",
            ])
            .output()
            .map_err(|e| format!("failed to run xdg-mime: {e}"))?;
        if out.status.success() {
            Ok("Registered ZapFast as the default handler for whatsapp://, wa://, and whatsapp-send://.".to_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }
    #[cfg(target_os = "macos")]
    {
        Ok(
            "macOS registers URL schemes via ZapFast.app/Contents/Info.plist (CFBundleURLTypes)."
                .to_owned(),
        )
    }
}

#[cfg(windows)]
fn run_reg(args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new("reg")
        .args(args)
        .output()
        .map_err(|e| format!("failed to run reg.exe: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_group_invites_chat_links_and_call_links() {
        assert_eq!(
            parse_link("https://chat.whatsapp.com/AbCdEf1234567890XyZ"),
            Some(ParsedLink::GroupInvite("AbCdEf1234567890XyZ".into()))
        );
        assert_eq!(
            parse_link("https://wa.me/15551234567?text=hello"),
            Some(ParsedLink::Chat(crate::target::Request {
                chat: "15551234567@s.whatsapp.net".into(),
                text: Some("hello".into()),
            }))
        );
        assert_eq!(
            parse_link("https://call.whatsapp.com/video/AbCdEf1234567890"),
            Some(ParsedLink::Call {
                token: "AbCdEf1234567890".into(),
                video: true,
            })
        );
        assert_eq!(parse_link("not a link"), None);
    }
}
