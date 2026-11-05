//! Parser fixtures collect child output only after bounded completion.

use std::io;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

pub(super) fn output_before(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait()?.is_some() {
            return child.wait_with_output();
        }
        if Instant::now() >= deadline {
            let killed = child.kill();
            let reaped = child.wait();
            killed?;
            reaped?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "parser fixture timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
