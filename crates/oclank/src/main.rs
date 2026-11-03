//! The `oclank` command.

mod config;
mod connect;
mod doctor;
mod exec;
mod keys;
mod paths;
mod setup;
mod store;

use std::io::{self, IsTerminal, Write};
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
    /// Checks the configuration and what a session needs.
    Doctor,
    /// Picks an endpoint and a model and stores the endpoint's key.
    Setup,
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Some(Commands::Exec(args)) => exec::main(&args),
        Some(Commands::Doctor) => doctor::main(),
        Some(Commands::Setup) => setup::main(),
        // A first run at a terminal starts setup.
        None if io::stdin().is_terminal() && !configured() => setup::main(),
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

/// Whether a configuration file exists where one is looked for.
fn configured() -> bool {
    paths::config_dir().is_some_and(|dir| dir.join(config::FILE).exists())
}
