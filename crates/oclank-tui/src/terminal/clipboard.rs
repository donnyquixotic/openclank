//! The system clipboard, which the fullscreen view copies a selection to
//! and pastes from, reached as Claude Code reaches it. A local session runs
//! the platform's clipboard program: `pbcopy` on macOS, `wl-copy` on
//! Wayland, `xclip` or `xsel` on X11, whichever is installed, or
//! PowerShell's `Set-Clipboard` on Windows. Over SSH, or when no program
//! takes the text, the copy goes to the terminal as OSC 52, which the
//! terminal applies if it allows it. Pasting reads the same programs.

use std::env;
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

/// A clipboard program and its arguments.
type Program = (&'static str, &'static [&'static str]);

/// How a copy reached the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Copied {
    /// The clipboard program of this name took it.
    Program(&'static str),
    /// It was sent to the terminal as OSC 52.
    Terminal,
}

impl Copied {
    /// What the view says after the copy.
    pub(super) fn notice(self) -> String {
        match self {
            Self::Program(program) => format!("Copied with {program}"),
            Self::Terminal => "Copied through the terminal (OSC 52)".to_owned(),
        }
    }
}

/// Puts `text` on the clipboard through the first program that takes it,
/// or else sends it to `terminal` as OSC 52.
///
/// # Errors
///
/// Returns the failure to write OSC 52 to `terminal`.
pub(super) fn copy(text: &str, terminal: &mut impl Write) -> io::Result<Copied> {
    for &program in writers() {
        if write_to(program, text).is_ok() {
            return Ok(Copied::Program(program.0));
        }
    }
    write!(terminal, "{}", osc52(text))?;
    Ok(Copied::Terminal)
}

/// The clipboard's text, from the first program that gives it.
///
/// # Errors
///
/// Returns the last program's failure, or [`io::ErrorKind::NotFound`] when
/// there is none to run.
pub(super) fn paste() -> io::Result<String> {
    let mut failure = io::Error::new(io::ErrorKind::NotFound, "no clipboard program to read");
    for &program in readers() {
        match read_from(program) {
            Ok(text) => return Ok(text),
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

/// OSC 52's sequence that sets the clipboard to `text`.
pub(super) fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", STANDARD.encode(text))
}

/// Whether the session runs over SSH, where a local program would set the
/// remote machine's clipboard.
fn remote() -> bool {
    env::var_os("SSH_CONNECTION").is_some() || env::var_os("SSH_TTY").is_some()
}

fn writers() -> &'static [Program] {
    if remote() {
        &[]
    } else if cfg!(windows) {
        &[(
            "powershell",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::InputEncoding = [Text.Encoding]::UTF8; \
                 Set-Clipboard -Value ([Console]::In.ReadToEnd())",
            ],
        )]
    } else if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else if env::var_os("WAYLAND_DISPLAY").is_some() {
        &[("wl-copy", &[])]
    } else if env::var_os("DISPLAY").is_some() {
        &[
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ]
    } else {
        &[]
    }
}

fn readers() -> &'static [Program] {
    if remote() {
        &[]
    } else if cfg!(windows) {
        &[(
            "powershell",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-Clipboard -Raw",
            ],
        )]
    } else if cfg!(target_os = "macos") {
        &[("pbpaste", &[])]
    } else if env::var_os("WAYLAND_DISPLAY").is_some() {
        &[("wl-paste", &["--no-newline"])]
    } else if env::var_os("DISPLAY").is_some() {
        &[
            ("xclip", &["-selection", "clipboard", "-o"]),
            ("xsel", &["--clipboard", "--output"]),
        ]
    } else {
        &[]
    }
}

/// Runs `program` with `text` as its input. `wl-copy`, `xclip` and `xsel`
/// leave a copy of themselves holding the clipboard and return at once.
fn write_to((program, args): Program, text: &str) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut input) = child.stdin.take() {
        input.write_all(text.as_bytes())?;
    }
    succeeded(program, child.wait()?)
}

fn read_from((program, args): Program) -> io::Result<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut text = String::new();
    if let Some(mut output) = child.stdout.take() {
        output.read_to_string(&mut text)?;
    }
    succeeded(program, child.wait()?)?;
    Ok(text)
}

fn succeeded(program: &str, status: std::process::ExitStatus) -> io::Result<()> {
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{program} ended with {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::osc52;

    #[test]
    fn osc52_carries_the_text_in_base64() {
        assert_eq!(osc52("héllo"), "\x1b]52;c;aMOpbGxv\x07");
    }
}
