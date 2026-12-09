//! Starting a child program without a console window.
//!
//! A release build on Windows is a GUI program and has no console of its own,
//! so Windows gives every console program it starts a new one: a black window
//! that flashes over ZapFast, or stays for as long as the program runs. The AI
//! CLIs the assistant probes, `ffmpeg`, and `reg` are all console programs, so
//! they are started through [`command`], which asks Windows for no window.

use std::process::Command;

/// A [`Command`] for `program` that opens no console window on Windows.
///
/// Everywhere else this is [`Command::new`]: only Windows invents a console
/// for a child of a program that has none.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// The `CREATE_NO_WINDOW` creation flag: the child gets no console.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flag must hide a window, not stop the program from running or from
    /// handing back what it printed: the probes read the CLI's output.
    #[test]
    fn a_child_that_opens_no_window_still_prints() {
        #[cfg(windows)]
        let (program, arguments) = ("cmd", ["/C", "echo ok"]);
        #[cfg(not(windows))]
        let (program, arguments) = ("sh", ["-c", "echo ok"]);
        let output = command(program)
            .args(arguments)
            .output()
            .expect("a shell to run");
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("ok"));
    }
}
