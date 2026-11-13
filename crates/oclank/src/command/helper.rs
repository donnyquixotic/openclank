//! The private command child reads its spec on fd0, preserves a CLOEXEC launch writer from fd2,
//! restores stderr from fd3 and replaces itself directly through execve.

use std::convert::Infallible;
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use nix::errno::Errno;
use nix::fcntl::{OFlag, open};
use nix::sys::stat::Mode;
use nix::unistd::{Pid, close, dup2, execve, setpgid};

use super::transport::{self, LaunchError, TransportError};

#[derive(Clone, Copy, Debug)]
#[repr(u8)]
enum Step {
    Descriptors = 1,
    LaunchWriter,
    Stderr,
    Spec,
    Stdin,
    Group,
    Directory,
    Arguments,
    Exec,
    Signals = 10,
}

#[derive(Debug)]
struct Failure {
    step: Step,
    errno: Errno,
}

impl Failure {
    const fn new(step: Step, errno: Errno) -> Self {
        Self { step, errno }
    }

    fn io(step: Step, error: &io::Error) -> Self {
        let errno = error.raw_os_error().map_or_else(
            || {
                if error.kind() == io::ErrorKind::InvalidInput {
                    Errno::EINVAL
                } else {
                    Errno::EIO
                }
            },
            Errno::from_raw,
        );
        Self::new(step, errno)
    }

    fn write(&self, writer: &mut impl Write) -> ExitCode {
        let report = LaunchError {
            step: self.step as u8,
            errno: self.errno as i32,
        };
        let mut bytes = [0; 5];
        bytes[0] = report.step;
        bytes[1..].copy_from_slice(&report.errno.to_le_bytes());
        ExitCode::from(if writer.write_all(&bytes).is_ok() {
            1
        } else {
            2
        })
    }
}

/// Dispatches the private helper before any application configuration or runtime initialization.
pub(crate) fn dispatch() -> Option<ExitCode> {
    if std::env::args_os().nth(1).as_deref() != Some(OsStr::new("command-exec")) {
        return None;
    }
    let writer = bootstrap(close_inherited, || {
        rustix::io::fcntl_dupfd_cloexec(io::stderr(), 4)
            .map(File::from)
            .map_err(io::Error::from)
    });
    Some(finish(writer, &mut io::stderr().lock(), execute))
}

fn bootstrap(
    close_descriptors: impl FnOnce() -> io::Result<()>,
    duplicate: impl FnOnce() -> io::Result<File>,
) -> Result<File, Failure> {
    close_descriptors().map_err(|error| Failure::io(Step::Descriptors, &error))?;
    duplicate().map_err(|error| Failure::io(Step::LaunchWriter, &error))
}

fn finish(
    writer: Result<File, Failure>,
    fallback: &mut impl Write,
    execute: impl FnOnce() -> Result<Infallible, Failure>,
) -> ExitCode {
    let mut writer = match writer {
        Ok(writer) => writer,
        Err(error) => return error.write(fallback),
    };
    match execute() {
        Ok(never) => match never {},
        Err(error) => error.write(&mut writer),
    }
}

/// Closes inherited descriptors above the private four-descriptor protocol.
///
/// # Errors
///
/// Returns a failed descriptor enumeration, numeric conversion or close.
pub(super) fn close_inherited() -> io::Result<()> {
    let descriptors = fs::read_dir("/proc/self/fd")?
        .map(|entry| {
            entry?
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<i32>().ok())
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
        })
        .collect::<io::Result<Vec<_>>>()?;
    for descriptor in descriptors.into_iter().filter(|descriptor| *descriptor > 3) {
        // The enumerator's own descriptor has already closed.
        match close(descriptor) {
            Ok(()) | Err(Errno::EBADF) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

struct SpecInput {
    failure: Option<Errno>,
}

impl Read for SpecInput {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        nix::unistd::read(0, buffer)
            .inspect_err(|errno| self.failure = Some(*errno))
            .map_err(io::Error::from)
    }
}

fn execute() -> Result<Infallible, Failure> {
    dup2(3, 2).map_err(|errno| Failure::new(Step::Stderr, errno))?;
    close(3).map_err(|errno| Failure::new(Step::Stderr, errno))?;
    let mut input = SpecInput { failure: None };
    let spec = transport::read_spec(&mut input);
    close(0).map_err(|errno| Failure::new(Step::Spec, errno))?;
    let spec = spec.map_err(|error| {
        Failure::new(
            Step::Spec,
            if matches!(error, TransportError::Io(_)) {
                input.failure.unwrap_or(Errno::EIO)
            } else {
                Errno::EINVAL
            },
        )
    })?;
    let input = open("/dev/null", OFlag::O_RDONLY, Mode::empty())
        .map_err(|errno| Failure::new(Step::Stdin, errno))?;
    if input != 0 {
        dup2(input, 0).map_err(|errno| Failure::new(Step::Stdin, errno))?;
        close(input).map_err(|errno| Failure::new(Step::Stdin, errno))?;
    }
    setpgid(Pid::from_raw(0), Pid::from_raw(0))
        .map_err(|errno| Failure::new(Step::Group, errno))?;
    std::env::set_current_dir(spec.cwd.as_ref())
        .map_err(|error| Failure::io(Step::Directory, &error))?;
    if spec.argv.is_empty()
        || spec
            .environment
            .keys()
            .any(|key| key.is_empty() || key.contains('='))
    {
        return Err(Failure::new(Step::Arguments, Errno::EINVAL));
    }
    let string = |value: &[u8]| {
        CString::new(value).map_err(|_| Failure::new(Step::Arguments, Errno::EINVAL))
    };
    let lookup = string(spec.lookup.as_bytes())?;
    let argv = spec
        .argv
        .iter()
        .map(|word| string(word.as_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    let environment = spec
        .environment
        .iter()
        .map(|(key, value)| {
            CString::new(format!("{key}={value}"))
                .map_err(|_| Failure::new(Step::Arguments, Errno::EINVAL))
        })
        .collect::<Result<Vec<_>, _>>()?;
    prepare_sigpipe_for_exec()?;
    execve(&lookup, &argv, &environment).map_err(|errno| Failure::new(Step::Exec, errno))
}

fn prepare_sigpipe_for_exec() -> Result<(), Failure> {
    // Exec resets caught signals to default; an ignored signal would stay ignored.
    signal_hook::flag::register(
        signal_hook::consts::SIGPIPE,
        Arc::new(AtomicBool::new(false)),
    )
    .map(|_| ())
    .map_err(|error| Failure::io(Step::Signals, &error))
}

#[cfg(test)]
mod tests;
