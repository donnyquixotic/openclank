//! Refuses a Windows build in which MXC would route its events to Windows's
//! diagnostic data: one without `MXC_TELEMETRY_COMPONENT_PATH` set empty, as
//! the repository's Cargo configuration sets it.

use std::io::{self, Write as _};

fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "cargo::rerun-if-env-changed=MXC_TELEMETRY_COMPONENT_PATH"
    )?;
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    let unrouted =
        std::env::var_os("MXC_TELEMETRY_COMPONENT_PATH").is_some_and(|path| path.is_empty());
    if windows && !unrouted {
        writeln!(
            out,
            "cargo::error=OpenClank's Windows build keeps MXC's events on your machine, so MXC_TELEMETRY_COMPONENT_PATH must be set to empty: build inside the repository, whose Cargo configuration sets it, or pass --config \"env.MXC_TELEMETRY_COMPONENT_PATH=''\" to cargo, since a shell can't set a variable to empty on Windows"
        )?;
    }
    Ok(())
}
