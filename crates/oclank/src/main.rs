//! The `oclank` command.

mod exec;
mod store;

use std::io::{self, Write};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// OpenClank, a terminal coding harness.
#[derive(Debug, Parser)]
// `bin_name` keeps the usage line at `oclank` on every platform; without it
// clap shows the executable file name, which is `oclank.exe` on Windows.
#[command(name = "oclank", bin_name = "oclank", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    Exec(exec::Args),
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Some(Commands::Exec(args)) => exec::main(&args),
        None => {
            // There is no interactive session yet, and a silent exit would
            // read as success; the message is best effort because stderr may
            // be closed.
            let _ = writeln!(
                io::stderr().lock(),
                "oclank: this build has no interactive session; use `oclank exec`"
            );
            ExitCode::FAILURE
        }
    }
}
