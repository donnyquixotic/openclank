//! Recognized shells, launchers and Git forms require a fresh answer for each invocation.

const SHELLS: [&str; 12] = [
    "sh", "ash", "bash", "dash", "zsh", "ksh", "ksh93", "mksh", "csh", "tcsh", "fish", "pwsh",
];

const LAUNCHERS: [&str; 24] = [
    "env", "nice", "nohup", "timeout", "time", "stdbuf", "setsid", "chroot", "xargs", "parallel",
    "flock", "ionice", "chrt", "taskset", "unshare", "nsenter", "script", "watch", "strace",
    "command", "exec", "busybox", "toybox", "ssh",
];

const GIT_READ: [&str; 7] = [
    "status",
    "diff",
    "log",
    "show",
    "blame",
    "ls-files",
    "rev-parse",
];

/// A recognized form that asks every time and never offers an always answer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MandatoryApproval {
    /// Executes shell text or scripts.
    Shell,
    /// Starts another command whose words are not independently classified.
    Launcher,
    /// Falls outside the direct Git read form.
    Git,
}

impl MandatoryApproval {
    /// The fixed reason shown in the command's permission decision.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Shell => "Command runs a shell and asks every time.",
            Self::Launcher => "Command launches another command and asks every time.",
            Self::Git => "Git command outside the read subcommands asks every time.",
        }
    }
}

/// Classifies the native final components of `argv[0]`, lookup and canonical program paths.
///
/// The caller supplies those three components in that order, without altering their bytes.
/// Only the first argument is consulted. `None` means no mandatory form, never permission.
#[must_use]
pub fn mandatory_approval(
    names: [&str; 3],
    first_argument: Option<&str>,
) -> Option<MandatoryApproval> {
    if names.iter().any(|name| SHELLS.contains(name)) {
        return Some(MandatoryApproval::Shell);
    }
    if names.iter().any(|name| LAUNCHERS.contains(name)) {
        return Some(MandatoryApproval::Launcher);
    }
    let read_form =
        names == ["git"; 3] && first_argument.is_some_and(|argument| GIT_READ.contains(&argument));
    (names
        .iter()
        .any(|name| *name == "git" || name.starts_with("git-"))
        && !read_form)
        .then_some(MandatoryApproval::Git)
}

#[cfg(test)]
mod tests;
