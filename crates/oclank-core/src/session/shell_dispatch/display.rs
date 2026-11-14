//! Complete command displays quote literal words and refuse an over-bound prompt before consent.

use crate::permissions::CommandView;
use crate::record::MAX_INLINE_BYTES;
use crate::redact::{Redactor, presentation_withheld};
use crate::session::SessionError;
use crate::tools::command::PreparedCommand;

/// Whether this executable is repository code or a recognized interpreter/build runner.
pub(in crate::session) fn runs_repository_code(command: CommandView<'_>) -> bool {
    const RUNNERS: &[&str] = &[
        "sh", "ash", "bash", "dash", "zsh", "ksh", "ksh93", "mksh", "csh", "tcsh", "fish", "pwsh",
        "python", "python2", "python3", "pypy", "pypy3", "node", "nodejs", "deno", "bun", "ruby",
        "perl", "php", "lua", "luajit", "cargo", "rustc", "go", "make", "gmake", "cmake", "ninja",
        "npm", "npx", "pnpm", "yarn", "gradle", "mvn", "java", "javac", "dotnet",
    ];
    command.worktree_components.is_some() || command.names.iter().any(|name| RUNNERS.contains(name))
}

/// Returns a complete screened display, or none when withholding or bounds prevent consent.
pub(in crate::session) fn command_display(
    redactor: &Redactor,
    command: &dyn PreparedCommand,
    cwd: &str,
    mandatory: bool,
) -> Result<Option<String>, SessionError> {
    let words = command
        .argv()
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()?
        .join(" ");
    let facts = command.facts();
    let lookup = serde_json::to_string(command.lookup())?;
    let canonical = serde_json::to_string(facts.canonical)?;
    let resolved = if command.lookup() == facts.canonical {
        lookup
    } else {
        format!("{lookup} -> {canonical}")
    };
    let mut lines = vec![
        format!("shell: {words}"),
        format!("runs: {resolved}"),
        format!("in: {}", serde_json::to_string(cwd)?),
    ];
    if runs_repository_code(facts.view()) {
        lines.push("Runs code from this repository.".into());
    }
    if mandatory {
        lines.push("Asks every time.".into());
    }
    lines.push("Not sandboxed: runs with your access to files and the network.".into());
    let display = lines.join("\n");
    if presentation_withheld(redactor, &display) {
        return Ok(None);
    }
    let encoded = serde_json::to_vec(&display)?;
    Ok(
        (display.len() <= MAX_INLINE_BYTES && encoded.len().saturating_sub(2) <= MAX_INLINE_BYTES)
            .then_some(display),
    )
}
