//! The `oclank` command.

use std::io::{self, Write};
use std::process::ExitCode;

use clap::Parser;

/// OpenClank, a terminal coding harness.
#[derive(Debug, Parser)]
#[command(name = "oclank", version, about)]
struct Cli {}

fn main() -> ExitCode {
    let Cli {} = Cli::parse();
    // Nothing can be started without an engine, and a silent exit would read
    // as success; the message is best effort because stderr may be closed.
    let _ = writeln!(io::stderr().lock(), "oclank: this build starts no session");
    ExitCode::FAILURE
}
