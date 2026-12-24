//! The system clipboard, which the fullscreen view copies a selection to
//! and pastes from, reached as Claude Code reaches it. A local session runs
//! the platform's clipboard program: `pbcopy` on macOS, `wl-copy` on
//! Wayland, `xclip` or `xsel` on X11, whichever is installed, or
//! PowerShell's `Set-Clipboard` on Windows. Over SSH, or when no program
//! takes the text, the copy goes to the terminal as OSC 52, which the
//! terminal applies if it allows it, and nothing confirms; the notice says
//! so, and what to install where none is. Pasting reads the same programs.

use std::env;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use super::fullscreen::{NOTICE, WARNING};

/// A clipboard program and its arguments.
type Program = (&'static str, &'static [&'static str]);

/// What the view says of a copy sent as OSC 52, which the terminal may
/// ignore without a word.
const SENT: &str = "Sent to the terminal (OSC 52), not confirmed";

/// How long a paste waits for the clipboard. On Windows most of a slow
/// answer is PowerShell starting.
const PASTE_LIMIT: Duration = Duration::from_secs(if cfg!(windows) { 10 } else { 3 });

/// Where this session reaches the clipboard.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// Over SSH, where a program here would set this machine's clipboard,
    /// not yours.
    Remote,
    /// This machine, through the first of these programs installed;
    /// `package` gives them, on a Linux desktop.
    Local {
        writers: &'static [Program],
        readers: &'static [Program],
        package: Option<&'static str>,
    },
}

/// How a copy reached the clipboard.
#[derive(Debug)]
pub(super) enum Copied {
    /// The clipboard program of this name took it.
    Program(&'static str),
    /// It was sent to the terminal as OSC 52, since no program took it.
    Terminal(NoProgram),
}

/// Why no clipboard program took the text or gave it.
#[derive(Debug)]
pub(super) enum NoProgram {
    /// The session runs over SSH.
    Remote,
    /// None is installed; the package that gives one, where there is one.
    Missing(Option<&'static str>),
    /// The one installed failed.
    Failed(io::Error),
}

impl Copied {
    /// What the view says after the copy, in one row at ordinary widths.
    pub(super) fn notice(&self) -> String {
        match self {
            Self::Program(program) => format!("Copied with {program}"),
            Self::Terminal(NoProgram::Missing(Some(package))) => {
                format!(
                    "Sent to the terminal, not confirmed; install {package}, or select with Shift"
                )
            }
            Self::Terminal(NoProgram::Failed(error)) => format!("{SENT}: {error}"),
            Self::Terminal(NoProgram::Remote | NoProgram::Missing(None)) => SENT.to_owned(),
        }
    }

    /// How long its notice shows: longer when it asks for an install or
    /// says the program failed.
    pub(super) const fn lasts(&self) -> Duration {
        match self {
            Self::Terminal(NoProgram::Missing(Some(_)) | NoProgram::Failed(_)) => WARNING,
            Self::Program(_) | Self::Terminal(NoProgram::Remote | NoProgram::Missing(None)) => {
                NOTICE
            }
        }
    }
}

impl NoProgram {
    /// What the view says when a paste couldn't read the clipboard: the
    /// terminal's own paste still works.
    pub(super) fn paste_notice(&self) -> String {
        match self {
            Self::Remote => {
                "Couldn't read the clipboard over SSH: use your terminal's own paste".to_owned()
            }
            Self::Missing(Some(package)) => {
                format!("Couldn't paste: install {package}, or paste with Ctrl+Shift+V")
            }
            Self::Missing(None) => {
                "Couldn't paste: no clipboard program here; use your terminal's own paste"
                    .to_owned()
            }
            Self::Failed(error) => format!("Couldn't paste: {error}"),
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
    copy_from(Place::here(), text, terminal)
}

fn copy_from(place: Place, text: &str, terminal: &mut impl Write) -> io::Result<Copied> {
    let why = match place {
        Place::Remote => NoProgram::Remote,
        Place::Local {
            writers, package, ..
        } => match first(writers, package, |program| write_to(program, text)) {
            Ok(program) => return Ok(Copied::Program(program)),
            Err(why) => why,
        },
    };
    write!(terminal, "{}", osc52(text))?;
    Ok(Copied::Terminal(why))
}

/// The clipboard's text, from the first program that gives it.
///
/// # Errors
///
/// Returns why no program gave it, a clipboard that didn't answer in time
/// included.
pub(super) fn paste() -> Result<String, NoProgram> {
    paste_from(Place::here(), PASTE_LIMIT)
}

fn paste_from(place: Place, limit: Duration) -> Result<String, NoProgram> {
    match place {
        Place::Remote => Err(NoProgram::Remote),
        Place::Local {
            readers, package, ..
        } => first(readers, package, |program| read_from(program, limit)),
    }
}

/// What `openclank doctor` says of the clipboard: the programs a copy and
/// a paste would run, or what to install. It says what is installed, not
/// what a copy would reach.
///
/// # Errors
///
/// Returns what happens instead where no program here does both.
pub fn status() -> Result<String, String> {
    status_of(Place::here())
}

fn status_of(place: Place) -> Result<String, String> {
    match place {
        Place::Remote => Err("over SSH: copies are sent to your terminal as OSC 52".to_owned()),
        Place::Local {
            writers,
            readers,
            package,
        } => match (installed(writers), installed(readers), package) {
            (Some(copy), Some(paste), _) => Ok(format!("copies with {copy}, pastes with {paste}")),
            (_, _, Some(package)) => Err(format!(
                "no clipboard program: install {package}; until then copies are sent to the terminal as OSC 52"
            )),
            (_, _, None) => Err(
                "no clipboard program here; copies are sent to the terminal as OSC 52".to_owned(),
            ),
        },
    }
}

/// The result of `run` with the first of `programs` that succeeds; else the
/// failure of the last one installed, or that none is, which `package`
/// gives. One that ran out of time is the last tried: the next would wait
/// on the same clipboard.
fn first<T>(
    programs: &[Program],
    package: Option<&'static str>,
    mut run: impl FnMut(Program) -> io::Result<T>,
) -> Result<T, NoProgram> {
    let mut failed = None;
    for &program in programs {
        match run(program) {
            Ok(done) => return Ok(done),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                return Err(NoProgram::Failed(error));
            }
            Err(error) => failed = Some(error),
        }
    }
    Err(failed.map_or(NoProgram::Missing(package), NoProgram::Failed))
}

/// The first of `programs` found on the `PATH`.
fn installed(programs: &[Program]) -> Option<&'static str> {
    let path = env::var_os("PATH")?;
    programs
        .iter()
        .map(|&(program, _)| program)
        .find(|program| {
            env::split_paths(&path).any(|dir| {
                let file = dir.join(program);
                file.is_file() || (cfg!(windows) && file.with_extension("exe").is_file())
            })
        })
}

/// OSC 52's sequence that sets the clipboard to `text`.
pub(super) fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", STANDARD.encode(text))
}

impl Place {
    /// Where the clipboard is reached from here, as the environment says.
    fn here() -> Self {
        if env::var_os("SSH_CONNECTION").is_some() || env::var_os("SSH_TTY").is_some() {
            return Self::Remote;
        }
        let (writers, readers, package): (&[Program], &[Program], _) = if cfg!(windows) {
            (
                &[(
                    "powershell",
                    &[
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "[Console]::InputEncoding = [Text.Encoding]::UTF8; \
                         Set-Clipboard -Value ([Console]::In.ReadToEnd())",
                    ],
                )],
                &[(
                    "powershell",
                    &[
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-Clipboard -Raw",
                    ],
                )],
                None,
            )
        } else if cfg!(target_os = "macos") {
            (&[("pbcopy", &[])], &[("pbpaste", &[])], None)
        } else if env::var_os("WAYLAND_DISPLAY").is_some() {
            (
                &[("wl-copy", &[])],
                &[("wl-paste", &["--no-newline"])],
                Some("wl-clipboard"),
            )
        } else if env::var_os("DISPLAY").is_some() {
            (
                &[
                    ("xclip", &["-selection", "clipboard"]),
                    ("xsel", &["--clipboard", "--input"]),
                ],
                &[
                    ("xclip", &["-selection", "clipboard", "-o"]),
                    ("xsel", &["--clipboard", "--output"]),
                ],
                Some("xclip or xsel"),
            )
        } else {
            (&[], &[], None)
        };
        Self::Local {
            writers,
            readers,
            package,
        }
    }
}

/// Runs `program` with `text` as its input. `wl-copy`, `xclip` and `xsel`
/// leave a copy of themselves holding the clipboard and return at once.
fn write_to((program, args): Program, text: &str) -> io::Result<&'static str> {
    let mut command = Command::new(program);
    // In a process group of its own, the copy left behind keeps answering
    // while OpenClank is suspended.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // The input closes before the wait, and a program that ended without
    // reading it is reported by how it ended, not by the broken pipe.
    let written = child
        .stdin
        .take()
        .map_or(Ok(()), |mut input| input.write_all(text.as_bytes()));
    succeeded(program, child.wait()?)?;
    written.map(|()| program)
}

/// What `program` prints, or a `TimedOut` error once `limit` passes: the
/// program waits for as long as the clipboard's owner is stopped or hung.
fn read_from((program, args): Program, limit: Duration) -> io::Result<String> {
    let mut command = Command::new(program);
    // In a process group of its own, it can be ended with its children.
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let output = child.stdout.take();
    let (sender, receiver) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || sender.send(output.map_or(Ok(String::new()), io::read_to_string)));
        let Ok(text) = receiver.recv_timeout(limit) else {
            // The thread ends once nothing holds the pipe, and `wl-paste`
            // hands it to a child, so the whole group is killed.
            // A signal that fails found the group already gone, as wanted.
            #[cfg(unix)]
            let _ = rustix::process::kill_process_group(
                rustix::process::Pid::from_child(&child),
                rustix::process::Signal::KILL,
            );
            #[cfg(not(unix))]
            child.kill()?;
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the clipboard didn't answer; copy the text again",
            ));
        };
        succeeded(program, child.wait()?)?;
        text
    })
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
    #[cfg(unix)]
    use std::time::Instant;

    use super::*;

    /// A program no machine has.
    const MISSING: Program = ("openclank-no-such-clipboard", &[]);

    /// Longer than a program that answers takes.
    const AMPLE: Duration = Duration::from_secs(10);

    fn local(programs: &'static [Program], package: Option<&'static str>) -> Place {
        Place::Local {
            writers: programs,
            readers: programs,
            package,
        }
    }

    #[test]
    fn osc52_carries_the_text_in_base64() {
        assert_eq!(osc52("héllo"), "\x1b]52;c;aMOpbGxv\x07");
    }

    #[test]
    fn with_no_program_installed_the_copy_goes_to_the_terminal_and_says_what_to_install() {
        for (package, notice) in [
            (
                "wl-clipboard",
                "Sent to the terminal, not confirmed; install wl-clipboard, or select with Shift",
            ),
            (
                "xclip or xsel",
                "Sent to the terminal, not confirmed; install xclip or xsel, or select with Shift",
            ),
        ] {
            let mut terminal = Vec::new();
            let copied = copy_from(local(&[MISSING], Some(package)), "hi", &mut terminal).unwrap();
            assert_eq!(terminal, osc52("hi").into_bytes());
            assert_eq!(copied.notice(), notice);
            assert_eq!(copied.lasts(), WARNING, "it asks for an install");
            assert!(notice.len() <= 80, "one row at 80 columns");
        }
    }

    #[test]
    fn over_ssh_the_copy_goes_to_the_terminal_with_no_install_hint() {
        let mut terminal = Vec::new();
        let copied = copy_from(Place::Remote, "hi", &mut terminal).unwrap();
        assert_eq!(terminal, osc52("hi").into_bytes());
        assert_eq!(
            copied.notice(),
            "Sent to the terminal (OSC 52), not confirmed"
        );
        assert_eq!(copied.lasts(), NOTICE);
    }

    #[test]
    fn with_no_program_a_paste_says_what_to_install_and_over_ssh_the_terminals_paste() {
        let why = paste_from(local(&[MISSING], Some("wl-clipboard")), AMPLE).unwrap_err();
        assert_eq!(
            why.paste_notice(),
            "Couldn't paste: install wl-clipboard, or paste with Ctrl+Shift+V"
        );
        let why = paste_from(Place::Remote, AMPLE).unwrap_err();
        assert_eq!(
            why.paste_notice(),
            "Couldn't read the clipboard over SSH: use your terminal's own paste"
        );
    }

    #[test]
    fn doctor_names_the_package_to_install_or_says_copies_go_to_the_terminal() {
        assert_eq!(
            status_of(local(&[MISSING], Some("wl-clipboard"))).unwrap_err(),
            "no clipboard program: install wl-clipboard; until then copies are sent to the terminal as OSC 52"
        );
        assert_eq!(
            status_of(local(&[MISSING], None)).unwrap_err(),
            "no clipboard program here; copies are sent to the terminal as OSC 52"
        );
        assert_eq!(
            status_of(Place::Remote).unwrap_err(),
            "over SSH: copies are sent to your terminal as OSC 52"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_installed_program_copies_and_pastes_and_its_failure_is_said_with_no_install_hint() {
        let mut terminal = Vec::new();
        // A fake that reads what it's given, as a clipboard program does.
        let copied = copy_from(local(&[MISSING, ("cat", &[])], None), "hi", &mut terminal);
        assert_eq!(copied.unwrap().notice(), "Copied with cat");
        assert_eq!(terminal, Vec::<u8>::new());
        assert_eq!(
            paste_from(local(&[("printf", &["pasted"])], None), AMPLE).unwrap(),
            "pasted"
        );
        let failing = local(&[("false", &[]), MISSING], Some("wl-clipboard"));
        let copied = copy_from(failing, "hi", &mut terminal).unwrap();
        assert_eq!(terminal, osc52("hi").into_bytes());
        let notice = copied.notice();
        assert!(
            notice.starts_with("Sent to the terminal (OSC 52), not confirmed: false ended with"),
            "{notice}"
        );
        assert!(!notice.contains("install"), "{notice}");
        assert_eq!(copied.lasts(), WARNING, "the program failed");
        let pasted = paste_from(failing, AMPLE).unwrap_err().paste_notice();
        assert!(
            pasted.starts_with("Couldn't paste: false ended with"),
            "{pasted}"
        );
        assert_eq!(
            status_of(local(&[("sh", &[])], None)).unwrap(),
            "copies with sh, pastes with sh"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_paste_ends_the_program_and_tries_no_other_when_the_clipboard_does_not_answer() {
        const SECOND: Program = ("printf", &["pasted"]);
        for readers in [
            local(&[("sleep", &["15"]), SECOND], None),
            // One whose own child holds the output, as `wl-paste` has.
            local(&[("sh", &["-c", "sleep 15; true"]), SECOND], None),
        ] {
            let started = Instant::now();
            let why = paste_from(readers, Duration::from_millis(100)).unwrap_err();
            let took = started.elapsed();
            assert!(took < AMPLE, "{readers:?} took {took:?}");
            assert_eq!(
                why.paste_notice(),
                "Couldn't paste: the clipboard didn't answer; copy the text again"
            );
        }
        // The `sleep` run directly was waited for: ended and not, it would
        // still be listed.
        let listed = Command::new("ps")
            .args(["-A", "-o", "ppid=,comm="])
            .output()
            .unwrap();
        let listed = String::from_utf8(listed.stdout).unwrap();
        let parent = std::process::id().to_string();
        assert!(listed.contains(&parent), "ps lists this test's programs");
        assert!(
            !listed.lines().any(|line| {
                line.split_whitespace().next() == Some(&parent) && line.contains("sleep")
            }),
            "{listed}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_program_leads_its_own_process_group() {
        let leads = local(
            &[(
                "sh",
                &["-c", "cat >/dev/null; test $(ps -o pgid= -p $$) -eq $$"],
            )],
            None,
        );
        let copied = copy_from(leads, "hi", &mut Vec::new()).unwrap();
        assert_eq!(copied.notice(), "Copied with sh");
    }
}
