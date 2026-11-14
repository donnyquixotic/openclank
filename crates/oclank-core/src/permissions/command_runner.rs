//! Repository code and recognized interpreters/build runners share an execute classification.

use super::CommandView;

/// Whether this executable is repository code or a recognized interpreter/build runner.
pub(crate) fn runs_repository_code(command: CommandView<'_>) -> bool {
    const RUNNERS: &[&str] = &[
        "sh", "ash", "bash", "dash", "zsh", "ksh", "ksh93", "mksh", "csh", "tcsh", "fish", "pwsh",
        "python", "python2", "python3", "pypy", "pypy3", "node", "nodejs", "deno", "bun", "ruby",
        "perl", "php", "lua", "luajit", "cargo", "rustc", "go", "make", "gmake", "cmake", "ninja",
        "npm", "npx", "pnpm", "yarn", "gradle", "mvn", "java", "javac", "dotnet",
    ];
    command.worktree_components.is_some() || command.names.iter().any(|name| RUNNERS.contains(name))
}
