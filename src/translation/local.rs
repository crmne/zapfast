//! Optional, separately installed TranslateLocally. Use only its offline
//! operations and fixed installation paths. No shell, PATH search, model
//! downloads, message text in arguments, or plaintext files.
use super::{Outcome, Target};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn installation() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let paths = [PathBuf::from(
        "/Applications/translateLocally.app/Contents/MacOS/translateLocally",
    )];
    #[cfg(windows)]
    let paths = [PathBuf::from(std::env::var_os("ProgramFiles")?)
        .join("translateLocally")
        .join("translateLocally.exe")];
    #[cfg(not(any(windows, target_os = "macos")))]
    let paths = [
        PathBuf::from("/usr/bin/translateLocally"),
        PathBuf::from("/usr/local/bin/translateLocally"),
    ];
    paths.into_iter().find(|p| p.is_absolute() && p.is_file())
}

fn run(exe: &Path, args: &[&str], input: &[u8]) -> Option<String> {
    let mut command = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut writer = child.stdin.take()?;
    let reader = child.stdout.take()?;
    // Drain both pipes while the worker enforces a deadline. An unavailable
    // engine must not leave the chat permanently waiting for a translation.
    thread::scope(|scope| {
        let written = scope.spawn(move || writer.write_all(input));
        let read = scope.spawn(move || {
            let mut output = String::new();
            reader
                .take(1024 * 1024)
                .read_to_string(&mut output)
                .map(|_| output)
        });
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return None,
                Ok(None) if start.elapsed() < Duration::from_secs(30) => {
                    thread::sleep(Duration::from_millis(25))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        written.join().ok()?.ok()?;
        read.join().ok()?.ok()
    })
}

pub(super) fn targets() -> Vec<Target> {
    let Some(exe) = installation() else {
        return Vec::new();
    };
    let Some(list) = run(&exe, &["--list-models"], &[]) else {
        return Vec::new();
    };
    list.lines().filter_map(|line| model(&exe, line)).collect()
}

fn model(exe: &Path, line: &str) -> Option<Target> {
    let (label, id) = line.rsplit_once(" -m ")?;
    let id = id.trim();
    if id.is_empty()
        || id.starts_with('-')
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return None;
    }
    let name = label.split_once(" version:").map_or(id, |(name, _)| name);
    Some(Target {
        id: id.into(),
        name: name.replace(" type: ", " · "),
        native: String::new(),
        executable: Some(exe.into()),
        from: None,
    })
}

pub(super) fn translate(exe: &Path, id: &str, texts: &[String]) -> Option<Vec<Outcome>> {
    // One input line per message. Reject a misaligned response in full.
    let input: String = texts
        .iter()
        .map(|text| text.replace(['\n', '\r'], " ") + "\n")
        .collect();
    let output = run(exe, &["--model", id], input.as_bytes())?;
    Some(
        output
            .lines()
            .map(|line| Outcome::Translated {
                text: line.to_owned(),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_installed_model_ids_are_accepted() {
        let exe = Path::new("translateLocally");
        let target = model(
            exe,
            "German-English type: tiny version: 2; To invoke do -m de-en-tiny",
        )
        .unwrap();
        assert_eq!(target.id, "de-en-tiny");
        assert_eq!(target.name, "German-English · tiny");
        assert!(model(exe, "To download do -d de-en-tiny").is_none());
        assert!(model(exe, "To invoke do -m --download-model").is_none());
        assert!(model(exe, "To invoke do -m path/file").is_none());
    }
}
