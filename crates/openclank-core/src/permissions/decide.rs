//! Whether a command runs, asks or is refused. Deny rules, the built-in
//! deny list among them, are checked first, in every part of the command,
//! nested ones included, and no rule lifts a built-in deny. Ask rules come
//! next. Then each top-level part must be allowed: by the mode, by an allow
//! rule, or by being a built-in read-only command. A part that is none asks,
//! and so does the whole command.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

mod options;

use super::command::{CommandLine, Part, Word, join, patterned, values};
use super::powershell;
use super::rules::{Rule, Rules, most_specific};
use crate::hash::ContentHash;
use crate::record::PermissionMode;
use crate::tools::command::Shell;
use crate::workspace::Workspace;

/// Whether a call runs, asks first or is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

/// The most rules one "always" answer saves.
pub const MAX_ALWAYS_RULES: usize = 5;

/// Programs whose "always" rule is the exact command, since their first two
/// words can run anything.
const EXACT: [&str; 17] = [
    "sh", "bash", "zsh", "dash", "ksh", "fish", "python", "python3", "node", "ruby", "perl", "php",
    "deno", "bun", "sudo", "env", "xargs",
];

/// What PowerShell adds to [`EXACT`]: its own launchers, and the cmdlets
/// that run what they're given.
const EXACT_IN_POWERSHELL: [&str; 6] = [
    "powershell",
    "pwsh",
    "cmd",
    "wsl",
    "invoke-command",
    "start-process",
];

/// Commands that read and never write, as long as no flag below makes them
/// write files or run programs.
const READ_ONLY: [&str; 37] = [
    "ls", "pwd", "cat", "head", "tail", "wc", "file", "stat", "du", "df", "which", "echo",
    "printf", "date", "uname", "whoami", "true", "false", "test", "[", "grep", "rg", "find",
    "diff", "sort", "uniq", "cut", "tr", "nl", "sed", "tree", "basename", "dirname", "realpath",
    "ps", "git", "cd",
];

/// What runs without asking in PowerShell, as long as no argument makes it
/// ask: cmdlets that read, and from the bash list `git`'s reading forms,
/// `rg` and `whoami`.
const READ_ONLY_IN_POWERSHELL: [&str; 20] = [
    "get-childitem",
    "get-content",
    "get-item",
    "get-location",
    "test-path",
    "resolve-path",
    "select-string",
    "select-object",
    "sort-object",
    "measure-object",
    "format-table",
    "format-list",
    "out-string",
    "out-null",
    "write-output",
    "get-date",
    "set-location",
    "git",
    "rg",
    "whoami",
];

/// The programs whose `--version` runs without asking. None reads a
/// project's files to choose what runs, as `yarn` reads `.yarnrc`, rustup's
/// `cargo` and `rustc` read `rust-toolchain.toml`, and version managers'
/// shims for `node` or `python` read the project's pins.
const VERSION_CHECKED: [&str; 6] = ["bash", "clang", "docker", "gcc", "git", "make"];

/// The variables a leading assignment may set without the command asking.
const SAFE_VARIABLES: [&str; 8] = [
    "NODE_ENV",
    "RUST_BACKTRACE",
    "RUST_LOG",
    "CI",
    "FORCE_COLOR",
    "NO_COLOR",
    "PYTHONUNBUFFERED",
    "TZ",
];

/// The `git branch` options that only list branches.
const BRANCH_LISTING: [&str; 12] = [
    "-a",
    "--all",
    "-r",
    "--remotes",
    "-l",
    "--list",
    "-v",
    "-vv",
    "--verbose",
    "--show-current",
    "--color",
    "--no-color",
];

/// The built-in rules, as `/permissions` lists them.
pub const BUILT_IN_RULES: [(Decision, &str); 5] = [
    (Decision::Deny, "rm -rf of / or ~"),
    (Decision::Deny, "mkfs"),
    (Decision::Deny, "dd onto a device"),
    (
        Decision::Ask,
        "git push, unless a rule allows it; with --mirror whatever your rules allow",
    ),
    (
        Decision::Ask,
        "git naming a program for it to run, whatever your rules allow: any global option but -C and the pager, pathspec, lock and replace options; a <transport>:: address; --upload-pack or -u, --receive-pack or --exec, -s or --strategy",
    ),
];

/// Why a mirror push asks.
const MIRROR: &str = "A mirror push asks whatever your rules allow: it deletes every branch and tag the remote has and this repository doesn't.";

/// Why a git part that names a program for Git to run asks.
const GIT_RUNS: &str = "It names a program for Git to run, so it asks whatever your rules allow.";

/// What a command needs before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub decision: Decision,
    /// Why, in a sentence for the user and the model.
    pub reason: String,
    /// The allow rules an "always" answer saves; empty when "always" is not
    /// offered.
    pub always: Vec<Rule>,
}

/// What a decision is taken under.
#[derive(Clone, Copy)]
pub struct Context<'a> {
    pub mode: PermissionMode,
    pub rules: &'a Rules,
    pub workspace: &'a Workspace,
    /// The file "always" saves rules to, which its rules name as their
    /// source.
    pub project_rules: &'a Path,
    /// Where a command naming a program finds it, as
    /// [`CommandBackend::locate`](crate::tools::command::CommandBackend::locate)
    /// says.
    pub locate: &'a (dyn Fn(&str) -> Option<PathBuf> + Sync),
    /// The files the session's own writes created, with what its last
    /// write left in each, which allow mode lets `rm` remove.
    pub created: &'a HashMap<PathBuf, Written>,
    /// The shell the command runs in, which says how its text is read.
    pub shell: Shell,
}

/// What a write left in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// In bytes.
    pub len: u64,
    pub hash: ContentHash,
}

impl Written {
    /// What writing `bytes` leaves.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            len: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            hash: ContentHash::of(bytes),
        }
    }
}

/// What one top-level part needs.
enum Need {
    Runs(String),
    Asks {
        reason: Option<String>,
        /// The rule "always" would save; `None` when no rule would stop the
        /// asking.
        rule: Option<Rule>,
    },
}

/// Decides `command` under `context`.
#[must_use]
pub fn decide(command: &str, context: &Context<'_>) -> Verdict {
    read(command, context.shell).map_or_else(
        || asks("The command uses syntax OpenClank does not read, so it asks."),
        |line| decide_line(&line, context),
    )
}

/// How the rules read `command` in `shell`; `None` for one they can't
/// follow, which asks in every mode.
fn read(command: &str, shell: Shell) -> Option<CommandLine> {
    match shell {
        Shell::Bash | Shell::Sh => CommandLine::parse(command),
        Shell::PowerShell | Shell::WindowsPowerShell => powershell::read(command),
    }
}

/// Decides a command whose parts the rules read.
fn decide_line(line: &CommandLine, context: &Context<'_>) -> Verdict {
    if let Some(reason) = line.all().find_map(|part| context.denial(part)) {
        return Verdict {
            decision: Decision::Deny,
            reason,
            always: Vec::new(),
        };
    }
    if let Some(problem) = context.rules.problems().first() {
        return asks(&format!("{problem}; every command asks until it is fixed."));
    }
    if let Some(rule) = line
        .all()
        .find_map(|part| context.matching(Decision::Ask, part))
    {
        return asks(&format!(
            "Rule `{rule}` in {} asks.",
            rule.source().display()
        ));
    }
    if context.mode == PermissionMode::Auto {
        // Nested parts escape no ask: a secret or a push inside a subshell
        // still asks.
        for part in line.nested() {
            if let Need::Asks { reason, .. } = context.need(part, false, false, false) {
                return asks(&reason.unwrap_or_default());
            }
        }
    } else if line.compound() {
        return asks(
            "The command redirects to a file or uses a substitution, a subshell, a here-document or control flow.",
        );
    }
    let changes_directory = line
        .parts()
        .iter()
        .any(|part| context.changes_directory(part));
    // A part that writes could replace a created file before `rm` runs, so
    // `rm` removes one without asking only alongside parts that read.
    let only_reads = line
        .parts()
        .iter()
        .all(|part| context.read_only(part, changes_directory) || context.removes_created(part));
    // A version check runs without asking only as the whole command: any
    // other part could change which program it finds.
    let alone = line.parts().len() == 1;
    let needs = line.parts().iter().map(|part| {
        (
            part,
            context.need(part, changes_directory, only_reads, alone),
        )
    });
    verdict(needs, context.mode)
}

/// Decides `command` for a call that asks to leave the sandbox: as in ask
/// mode, except that it runs without asking only when your allow rules
/// cover it. A built-in read-only part ask mode runs unasked is covered
/// beside a part your rule covers, but nothing is alone: not such a part,
/// a version check or a line with no command, since a sandboxed command
/// could have replaced the program or shell they start.
#[must_use]
pub fn decide_outside_sandbox(command: &str, context: &Context<'_>) -> Verdict {
    let asked = Context {
        mode: PermissionMode::Ask,
        ..*context
    };
    let verdict = decide(command, &asked);
    let Some(line) = read(command, context.shell) else {
        return verdict;
    };
    if verdict.decision != Decision::Deny && line.all().any(|part| context.runs_by_git(part)) {
        return asks(GIT_RUNS);
    }
    // Ask mode asks for any nested part, so a line it allows has none.
    let uncovered = context.uncovered(&line);
    if verdict.decision != Decision::Allow || (uncovered.is_empty() && !line.parts().is_empty()) {
        return verdict;
    }
    context.leaving(command, &uncovered)
}

/// Combines what each part needs: the command runs only if every part does.
/// When some parts would run and others ask, the reason names the ones
/// that ask, so the model can run the rest on its own.
fn verdict<'a>(needs: impl Iterator<Item = (&'a Part, Need)>, mode: PermissionMode) -> Verdict {
    let mut runs = Vec::new();
    let mut asking = Vec::new();
    let mut reasons = Vec::new();
    let mut always = Some(Vec::new());
    for (part, need) in needs {
        match need {
            Need::Runs(reason) if runs.contains(&reason) => {}
            Need::Runs(reason) => runs.push(reason),
            Need::Asks { reason, rule } => {
                asking.push(format!("`{}`", part.written()));
                reasons.extend(reason);
                match (rule, &mut always) {
                    (Some(rule), Some(rules)) if !rules.contains(&rule) => rules.push(rule),
                    (Some(_), Some(_)) => {}
                    (None, _) | (_, None) => always = None,
                }
            }
        }
    }
    if !runs.is_empty() && !asking.is_empty() {
        let needs = if asking.len() == 1 { "needs" } else { "need" };
        reasons.insert(
            0,
            format!(
                "{} {needs} approval; the rest of the command would run without asking.",
                asking.join(" and ")
            ),
        );
    }
    let Some(always) = always else {
        return asks(&reasons.join(" "));
    };
    if always.is_empty() {
        let reason = if runs.is_empty() {
            "The command runs nothing.".to_owned()
        } else {
            runs.join(" ")
        };
        return Verdict {
            decision: Decision::Allow,
            reason,
            always,
        };
    }
    let offered = mode != PermissionMode::Read && always.len() <= MAX_ALWAYS_RULES;
    Verdict {
        decision: Decision::Ask,
        reason: reasons.join(" "),
        always: if offered { always } else { Vec::new() },
    }
}

fn asks(reason: &str) -> Verdict {
    Verdict {
        decision: Decision::Ask,
        reason: reason.to_owned(),
        always: Vec::new(),
    }
}

/// What the built-in deny list refuses in `part`, a bash command's, if
/// anything.
fn built_in_denial(part: &Part) -> Option<&'static str> {
    let program = basename(part.program());
    let arguments = part.arguments();
    match program {
        "rm" if removes_root(arguments) => Some("removing / or ~ recursively"),
        "mkfs" => Some("making a filesystem"),
        program if program.starts_with("mkfs.") => Some("making a filesystem"),
        "dd" if arguments.iter().any(|w| w.text().starts_with("of=/dev/")) => {
            Some("writing to a device with dd")
        }
        _ => None,
    }
}

/// Whether `rm` is told to remove `/` or `~` recursively and by force.
fn removes_root(arguments: &[Word]) -> bool {
    let (mut recursive, mut force, mut root) = (false, false, false);
    let mut options = true;
    for word in arguments {
        let text = word.text();
        if options && text == "--" {
            options = false;
        } else if options && text.starts_with("--") {
            recursive |= text == "--recursive";
            force |= text == "--force";
        } else if options && text.starts_with('-') {
            recursive |= text.contains(['r', 'R']);
            force |= text.contains('f');
        } else {
            root |= matches!(text, "/" | "/*" | "~" | "~/" | "~/*");
        }
    }
    recursive && force && root
}

/// Whether `git` is told to push as a mirror, `--mirror` as Git reads it.
fn mirror_push(arguments: &[Word]) -> bool {
    matches!(git_subcommand(arguments), Some(("push", rest)) if rest.iter().any(|word| spells(word.text(), "--mirror")))
}

/// Whether `text` is the long option `option`, with or without a value, as
/// Git reads it: whole, or cut to any shorter start, since Git takes an
/// abbreviation it can tell apart. One it can't is refused by Git anyway.
fn spells(text: &str, option: &str) -> bool {
    let name = text.split_once('=').map_or(text, |(name, _)| name);
    name.len() > 2 && name.starts_with("--") && option.starts_with(name)
}

/// The options Git reads before its subcommand that take the next word as
/// their value.
const GLOBAL_VALUES: [&str; 7] = [
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--attr-source",
    "--config-env",
];

/// The options before Git's subcommand known not to change what it runs:
/// its folder, the pager, how pathspecs read, locks and replace objects,
/// and asking its version or help. Any other asks.
const HARMLESS_GLOBALS: [&str; 15] = [
    "-C",
    "-p",
    "--paginate",
    "-P",
    "--no-pager",
    "--no-optional-locks",
    "--no-replace-objects",
    "--literal-pathspecs",
    "--glob-pathspecs",
    "--noglob-pathspecs",
    "--icase-pathspecs",
    "--version",
    "-v",
    "--help",
    "-h",
];

/// Whether `git` is told to run a program of the caller's naming: by a
/// global option before the subcommand that sets configuration or where Git
/// finds itself and its repository; by a remote-helper address, such as
/// `ext::`, where a subcommand takes a repository; or by an option of the
/// subcommand that names the program run on the other end or a merge
/// strategy's; or by any word the shell expands, braces or globs, which
/// could become any of these. Git's documentation names these; a version
/// that adds another isn't followed.
pub(super) fn runs_a_program(arguments: &[Word]) -> bool {
    // A word the shell expands could spell any option or address read
    // below, as `"${X:---upload-pack=CMD;}"` and `--upload-pac{k,k}=CMD` do.
    if arguments
        .iter()
        .any(|word| word.expanded() || word.braced() || word.globbed())
    {
        return true;
    }
    // Before the subcommand, only what's known to be harmless is read past.
    let mut index = 0;
    while let Some(text) = arguments.get(index).map(Word::text) {
        if !text.starts_with('-') {
            break;
        }
        if !HARMLESS_GLOBALS.contains(&text) {
            return true;
        }
        index += if text == "-C" { 2 } else { 1 };
    }
    let Some((subcommand, rest)) = git_subcommand(arguments) else {
        return false;
    };
    // After it, every word is read every way Git could read it, so a word
    // is read for more than it is, never for less.
    rest.iter().map(Word::text).any(|text| {
        let short = text.starts_with('-') && !text.starts_with("--");
        let address = helper_address(text)
            || (text.starts_with('-')
                && text
                    .split_once('=')
                    .is_some_and(|(_, value)| helper_address(value)));
        match subcommand {
            "fetch" | "pull" | "clone" | "ls-remote" | "push" if address => true,
            "fetch" | "pull" | "clone" | "ls-remote"
                if spells(text, "--upload-pack") || (short && text.contains('u')) =>
            {
                true
            }
            "push" => spells(text, "--receive-pack") || spells(text, "--exec"),
            "merge" | "pull" => spells(text, "--strategy") || (short && text.contains('s')),
            _ => false,
        }
    })
}

/// Options `git push` takes before its remote that take no value of
/// their own, which a rule naming the remote covers there as it does
/// written after it.
const PUSH_FLAGS: [&str; 18] = [
    "-u",
    "--set-upstream",
    "-f",
    "--force",
    "--force-with-lease",
    "--force-if-includes",
    "-d",
    "--delete",
    "-n",
    "--dry-run",
    "-v",
    "--verbose",
    "-q",
    "--quiet",
    "--tags",
    "--follow-tags",
    "--no-verify",
    "--atomic",
];

/// Whether `text` is a remote-helper address, `<transport>::<address>`,
/// which runs `git remote-<transport>`.
fn helper_address(text: &str) -> bool {
    text.split_once("::").is_some_and(|(transport, _)| {
        !transport.is_empty()
            && transport
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// Git's subcommand and its arguments, past Git's own options.
fn git_subcommand(arguments: &[Word]) -> Option<(&str, &[Word])> {
    let mut index = 0;
    while let Some(text) = arguments.get(index).map(Word::text) {
        if !text.starts_with('-') {
            return Some((text, &arguments[index + 1..]));
        }
        index += if GLOBAL_VALUES.contains(&text) { 2 } else { 1 };
    }
    None
}

fn basename(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

impl Context<'_> {
    /// Why a deny rule refuses `part`, if one does.
    fn denial(&self, part: &Part) -> Option<String> {
        let built_in = match self.shell {
            Shell::Bash | Shell::Sh => built_in_denial(part),
            Shell::PowerShell | Shell::WindowsPowerShell => powershell::built_in_denial(part),
        };
        if let Some(what) = built_in {
            return Some(format!("The built-in deny list refuses {what}."));
        }
        self.matching(Decision::Deny, part).map(|rule| {
            format!(
                "Rule `{rule}` in {} denies this command.",
                rule.source().display()
            )
        })
    }

    /// The most specific rule with `decision` that `part` starts with, words read
    /// as the shell reads them.
    fn matching(&self, decision: Decision, part: &Part) -> Option<&Rule> {
        if decision == Decision::Allow && self.runs_by_git(part) {
            return None;
        }
        let reordered = self.push_options_after(part);
        match self.shell {
            Shell::Bash | Shell::Sh => self.rules.matching(decision, part).or_else(|| {
                reordered
                    .as_deref()
                    .and_then(|words| self.rules.matching_words(decision, words))
            }),
            Shell::PowerShell | Shell::WindowsPowerShell => {
                most_specific(self.rules.rules().iter().filter(|rule| {
                    rule.decision() == decision
                        && (powershell::matches(rule, part)
                            || reordered.as_deref().is_some_and(|words| {
                                powershell::starts(rule, words.iter().copied())
                            }))
                }))
            }
        }
    }

    /// `part`'s words with the options of a `git push` written before its
    /// remote moved after its other arguments, where a rule already covers
    /// them, as `git push -u origin main` reads as `git push origin main -u`;
    /// `None` when it isn't a push or an option there isn't one of
    /// [`PUSH_FLAGS`], such as one that takes a value or names a remote.
    fn push_options_after<'p>(&self, part: &'p Part) -> Option<Vec<&'p str>> {
        let words = part.words();
        let (subcommand, rest) = git_subcommand(part.arguments())?;
        if subcommand != "push" || self.basename(part.program()) != "git" {
            return None;
        }
        let options = rest
            .iter()
            .take_while(|word| word.text().starts_with('-'))
            .count();
        if options == 0
            || !rest[..options].iter().all(|word| {
                let text = word.text();
                PUSH_FLAGS.contains(&text)
                    || text.starts_with("--force-with-lease=")
                    || (text.len() > 2
                        && !text.starts_with("--")
                        && text[1..].chars().all(|c| "ufdnvq".contains(c)))
            })
        {
            return None;
        }
        let push = words.len() - rest.len();
        let mut reordered: Vec<&str> = words[..push].iter().map(Word::text).collect();
        reordered.extend(rest[options..].iter().map(Word::text));
        reordered.extend(rest[..options].iter().map(Word::text));
        Some(reordered)
    }

    /// Whether `part` is `git` naming a program for it to run, which no
    /// allow rule covers.
    fn runs_by_git(&self, part: &Part) -> bool {
        self.basename(part.program()) == "git" && runs_a_program(part.arguments())
    }

    /// Whether `part` changes the directory later parts run in.
    fn changes_directory(&self, part: &Part) -> bool {
        let program = match self.shell {
            Shell::Bash | Shell::Sh => "cd",
            Shell::PowerShell | Shell::WindowsPowerShell => "set-location",
        };
        part.program() == program && part.arguments().iter().any(|w| w.text() != ".")
    }

    /// What one top-level part needs under the mode and the rules, when the
    /// command changes directory, when its every part only reads, and when
    /// the part is the whole command.
    fn need(&self, part: &Part, changes_directory: bool, only_reads: bool, alone: bool) -> Need {
        let safe = !part.assignment_expands()
            && part
                .assignments()
                .iter()
                .all(|name| SAFE_VARIABLES.contains(&name.as_str()));
        let allow = (self.mode != PermissionMode::Read && safe)
            .then(|| self.matching(Decision::Allow, part))
            .flatten();
        let allowed =
            |rule: &Rule| format!("Rule `{rule}` in {} allows it.", rule.source().display());
        // A rule never matches past an unsafe assignment, so "always"
        // offers none for it.
        let unsafe_assignment = || Need::Asks {
            reason: Some("It sets a variable that can change what runs.".to_owned()),
            rule: None,
        };
        if self.runs_by_git(part) && self.mode != PermissionMode::Auto {
            return Need::Asks {
                reason: Some(GIT_RUNS.to_owned()),
                rule: None,
            };
        }
        if mirror_push(part.arguments()) && self.basename(part.program()) == "git" {
            return Need::Asks {
                reason: Some(MIRROR.to_owned()),
                rule: None,
            };
        }
        if part.words().is_empty() {
            return if safe || self.mode == PermissionMode::Auto {
                Need::Runs("It sets only safe variables.".to_owned())
            } else {
                unsafe_assignment()
            };
        }
        let secrets: Vec<(usize, &Word)> = part
            .words()
            .iter()
            .enumerate()
            .filter(|(_, word)| self.secret(word))
            .collect();
        if let Some((_, word)) = secrets.first() {
            // Your rule overrides an exclusion only for the files it names.
            return match allow.filter(|rule| secrets.iter().all(|(index, _)| rule.reaches(*index)))
            {
                Some(rule) => Need::Runs(allowed(rule)),
                None => Need::Asks {
                    reason: Some(format!(
                        "It names {}, which is excluded as a secret.",
                        word.text()
                    )),
                    rule: None,
                },
            };
        }
        let git = self.basename(part.program()) == "git";
        if let Some(rule) = allow {
            return Need::Runs(allowed(rule));
        }
        if git && matches!(git_subcommand(part.arguments()), Some(("push", _))) {
            return if safe {
                self.asks(part, Some("Pushing asks unless a rule allows it."))
            } else {
                unsafe_assignment()
            };
        }
        if self.mode == PermissionMode::Auto {
            return Need::Runs("Auto mode runs commands without asking.".to_owned());
        }
        if !safe {
            return unsafe_assignment();
        }
        if self.reads(part, changes_directory) {
            return Need::Runs("A built-in read-only command.".to_owned());
        }
        if alone && self.version_check(part) {
            return Need::Runs("A version check of a program outside the workspace.".to_owned());
        }
        if self.mode == PermissionMode::Allow
            && matches!(self.shell, Shell::Bash | Shell::Sh)
            && !changes_directory
        {
            if self.file_command(part) {
                return Need::Runs(
                    "Allow mode runs file commands inside the workspace.".to_owned(),
                );
            }
            if only_reads && self.removes_created(part) {
                return Need::Runs("Allow mode removes files this session created.".to_owned());
            }
        }
        self.asks(part, None)
    }

    /// A part that asks, with the rule "always" would save for it.
    fn asks(&self, part: &Part, reason: Option<&str>) -> Need {
        Need::Asks {
            reason: reason.map(str::to_owned),
            rule: self.always_rule(part),
        }
    }

    /// The allow rule "always" saves for `part`: its first two words, or
    /// the whole command for a program that can run anything.
    fn always_rule(&self, part: &Part) -> Option<Rule> {
        let words = part.words();
        let program = self.basename(part.program());
        let exact = EXACT.contains(&program)
            || (!matches!(self.shell, Shell::Bash | Shell::Sh)
                && EXACT_IN_POWERSHELL.contains(&program));
        let take = if exact {
            words.len()
        } else {
            words.len().min(2)
        };
        Rule::parse(Decision::Allow, &join(&words[..take]), self.project_rules).ok()
    }

    /// The top-level parts of `line` no allow rule of yours covers outside
    /// the sandbox. A built-in read-only part rides with a part your rule
    /// covers, unless it changes the directory: your rule's command would
    /// then run where a sandboxed command could have put a repository's
    /// hooks.
    fn uncovered<'l>(&self, line: &'l CommandLine) -> Vec<&'l Part> {
        let yours = |part: &Part| {
            !part.words().is_empty() && self.matching(Decision::Allow, part).is_some()
        };
        let any_yours = line.parts().iter().any(yours);
        let changes_directory = line.parts().iter().any(|part| self.changes_directory(part));
        let rides = |part: &Part| {
            any_yours && !self.changes_directory(part) && self.reads(part, changes_directory)
        };
        line.parts()
            .iter()
            .filter(|part| !yours(part) && !rides(part))
            .collect()
    }

    /// The question for a call leaving the sandbox that ask mode would run,
    /// naming the `uncovered` parts, with "always" for them.
    fn leaving(&self, command: &str, uncovered: &[&Part]) -> Verdict {
        let named = if uncovered.is_empty() {
            format!("`{}`", command.trim())
        } else {
            let parts: Vec<String> = uncovered
                .iter()
                .map(|part| format!("`{}`", part.written()))
                .collect();
            parts.join(" and ")
        };
        let has = if uncovered.len() > 1 { "have" } else { "has" };
        let mut always = Vec::new();
        let rules: Option<Vec<Rule>> = uncovered
            .iter()
            .map(|part| self.always_rule(part))
            .collect();
        for rule in rules.into_iter().flatten() {
            if !always.contains(&rule) {
                always.push(rule);
            }
        }
        if always.len() > MAX_ALWAYS_RULES {
            always.clear();
        }
        Verdict {
            decision: Decision::Ask,
            reason: format!(
                "The model asked to leave the sandbox. {named} {has} no allow rule of yours; only those leave it without asking. /permissions lists them."
            ),
            always,
        }
    }

    /// The name a version check of `part` looks for on the `PATH`.
    fn located_name(&self, part: &Part) -> Option<String> {
        match self.shell {
            Shell::Bash | Shell::Sh => Some(part.program().to_owned()),
            Shell::PowerShell | Shell::WindowsPowerShell => powershell::located_name(part),
        }
    }

    /// The program's name without its directory.
    fn basename<'b>(&self, program: &'b str) -> &'b str {
        match self.shell {
            Shell::Bash | Shell::Sh => basename(program),
            Shell::PowerShell | Shell::WindowsPowerShell => powershell::basename(program),
        }
    }

    /// Whether `part` is a built-in read-only command with nothing that
    /// makes it ask, in the shell's list.
    fn reads(&self, part: &Part, changes_directory: bool) -> bool {
        match self.shell {
            Shell::Bash | Shell::Sh => self.read_only(part, changes_directory),
            Shell::PowerShell | Shell::WindowsPowerShell => {
                self.reads_in_powershell(part, changes_directory)
            }
        }
    }

    /// Whether `part`, a PowerShell command's, reads only: one of
    /// [`READ_ONLY_IN_POWERSHELL`], with no argument that names a drive, a
    /// stream or a network path, starts at a root or `~`, climbs out with
    /// `..` or holds a wildcard.
    fn reads_in_powershell(&self, part: &Part, changes_directory: bool) -> bool {
        let program = part.program();
        let arguments = part.arguments();
        READ_ONLY_IN_POWERSHELL.contains(&program)
            && arguments.iter().all(powershell::local_literal)
            && match program {
                "set-location" => self.cd_inside(arguments),
                "git" => !changes_directory && git_reads(arguments),
                "rg" => options::only_safe(arguments, &options::RG_IN_POWERSHELL, |value| {
                    self.attached_reads(value)
                }),
                _ => true,
            }
    }

    /// Whether `word` names a secret-excluded file, relative to the
    /// workspace, also as an option's value.
    fn secret(&self, word: &Word) -> bool {
        values(word)
            .chain(cluster_rests(word.text()))
            .any(|text| self.secret_text(text))
    }

    /// Whether `text`, as a path in the workspace, is secret-excluded.
    fn secret_text(&self, text: &str) -> bool {
        self.rules
            .exclusions()
            .excludes(&self.workspace.root().join(text))
    }

    /// Whether a value a short option takes attached, as `-f.env`, names
    /// nothing a read-only command asks for, as its own word would.
    fn attached_reads(&self, value: &str) -> bool {
        plain_text(value) && !self.secret_text(value)
    }

    /// Whether `part` is a built-in read-only command with nothing that
    /// makes it ask.
    fn read_only(&self, part: &Part, changes_directory: bool) -> bool {
        let program = part.program();
        let arguments = part.arguments();
        if !READ_ONLY.contains(&program) || part.words()[0].expanded() {
            return false;
        }
        if program == "cd" {
            return self.cd_inside(arguments);
        }
        // A brace expansion could spell an option checked below:
        // `{-exec,sh,…}`.
        arguments
            .iter()
            .all(|word| plain_path(word) && !word.braced())
            && match program {
                "file" => options::only_safe(arguments, &options::FILE, |value| {
                    self.attached_reads(value)
                }),
                "date" => options::only_safe(arguments, &options::DATE, |value| {
                    self.attached_reads(value)
                }),
                // `printf -v` and `%n` set a variable later parts run with.
                "printf" => printf_reads(arguments),
                // `-v` evaluates an array subscript, which can assign.
                "test" | "[" => !arguments.iter().any(|w| w.text() == "-v"),
                "find" => options::only_safe(arguments, &options::FIND, |value| {
                    self.attached_reads(value)
                }),
                "rg" => {
                    options::only_safe(arguments, &options::RG, |value| self.attached_reads(value))
                }
                "sort" => options::only_safe(arguments, &options::SORT, |value| {
                    self.attached_reads(value)
                }),
                "uniq" => {
                    arguments
                        .iter()
                        .filter(|w| !w.text().starts_with('-'))
                        .count()
                        <= 1
                }
                "tree" => options::only_safe(arguments, &options::TREE, |value| {
                    self.attached_reads(value)
                }),
                "ps" => !arguments
                    .iter()
                    .any(|w| !w.text().starts_with('-') && w.text().contains('e')),
                "sed" => !arguments.iter().any(Word::globbed) && sed_prints(arguments),
                "git" => !changes_directory && git_reads(arguments),
                _ => true,
            }
    }

    /// Whether `part` only asks a program on the `PATH` for its version:
    /// `<name> --version`, where the name is one of [`VERSION_CHECKED`] and
    /// the program it finds resolves, links followed, to a file outside the
    /// workspace, so the project cannot supply it. `-V` is left out: in vi
    /// and others it is not the version.
    fn version_check(&self, part: &Part) -> bool {
        let [_, flag] = part.words() else {
            return false;
        };
        // A wrapper or an assignment could change what the shell finds or
        // runs, as `time` and `PATH=…` do, so neither is looked past here.
        !part.wrapped()
            && part.assignments().is_empty()
            && flag.text() == "--version"
            && self
                .located_name(part)
                .filter(|name| VERSION_CHECKED.contains(&name.strip_suffix(".exe").unwrap_or(name)))
                .and_then(|name| (self.locate)(&name))
                .and_then(|found| self.workspace.locate(found.to_str()?).ok())
                .is_some_and(|location| !location.inside() && location.path().is_file())
    }

    /// Whether `part` is `rm`, with at most `-f` and `--` before them, of
    /// literal paths that are all files the session's writes created and
    /// that still hold what its last write left, none of them a link. Undo
    /// already knows they were absent before, so removing them loses
    /// nothing.
    fn removes_created(&self, part: &Part) -> bool {
        if part.program() != "rm" {
            return false;
        }
        let mut options = true;
        let mut paths = 0;
        part.arguments().iter().all(|word| {
            let text = word.text();
            if options && text == "--" {
                options = false;
                return true;
            }
            if options && matches!(text, "-f" | "--force") {
                return true;
            }
            // Options come before the first path: some `rm`s read a later
            // `-f` as a file to remove.
            options = false;
            paths += 1;
            !text.starts_with('-')
                && !word.expanded()
                && !patterned(word)
                && self.still_created(text)
        }) && paths > 0
    }

    /// Whether `text` names, without a link as its last part, a file inside
    /// the workspace that holds what the session's last write left there.
    /// The length is compared first, so a replaced file is not read.
    fn still_created(&self, text: &str) -> bool {
        let entry = fs::symlink_metadata(self.workspace.root().join(text));
        let Ok(location) = self.workspace.locate(text) else {
            return false;
        };
        let Some(written) = self.created.get(location.path()) else {
            return false;
        };
        location.inside()
            && entry.is_ok_and(|entry| entry.is_file() && entry.len() == written.len)
            && fs::read(location.path()).is_ok_and(|bytes| ContentHash::of(&bytes) == written.hash)
    }

    /// Whether `cd` goes to a directory inside the workspace.
    fn cd_inside(&self, arguments: &[Word]) -> bool {
        let [target] = arguments else {
            return false;
        };
        // A brace could expand to a target the check never sees: `{..,}`.
        plain_path(target)
            && !target.braced()
            && !target.text().starts_with('-')
            && self
                .workspace
                .locate(target.text())
                .is_ok_and(|location| location.inside())
    }

    /// Whether `part` is `mkdir`, `touch`, `cp` or `mv` on literal paths an
    /// edit could change without asking. A short option with its value
    /// attached, such as `-tdir`, asks, since its path is not checked.
    fn file_command(&self, part: &Part) -> bool {
        let takes_value = match part.program() {
            "cp" | "mv" => "tS",
            "mkdir" => "m",
            "touch" => "rdt",
            _ => return false,
        };
        let literal = part
            .arguments()
            .iter()
            .all(|word| !word.expanded() && !patterned(word));
        let options_checked = part.arguments().iter().map(Word::text).all(|text| {
            let Some(letters) = text.strip_prefix('-').filter(|rest| !rest.starts_with('-')) else {
                return true;
            };
            letters.chars().all(|c| c.is_ascii_alphabetic())
                && !letters
                    .char_indices()
                    .any(|(at, c)| takes_value.contains(c) && at + 1 < letters.len())
        });
        let mut paths = part
            .arguments()
            .iter()
            .filter(|word| !word.text().starts_with('-') || word.text().contains('='))
            .peekable();
        literal
            && options_checked
            && paths.peek().is_some()
            && paths.all(|word| {
                let text = values(word).last().unwrap_or_default();
                !word.expanded()
                    && !text.starts_with('~')
                    && !text.contains(['*', '?', '[', '{'])
                    && self.workspace.locate(text).is_ok_and(|location| {
                        location.inside()
                            && !self.workspace.is_protected(&location)
                            && !self
                                .workspace
                                .is_excluded(&location, self.rules.exclusions())
                    })
            })
    }
}

/// Whether `word` is nothing a built-in read-only command asks for: an
/// absolute path, a path starting with `~`, a `..` component or an
/// expansion.
fn plain_path(word: &Word) -> bool {
    !word.expanded() && values(word).all(plain_text)
}

/// Whether `text`, as a path, stays in the workspace: not absolute, not
/// from `~`, and never climbing out with `..`.
fn plain_text(text: &str) -> bool {
    !text.starts_with('/')
        && !text.starts_with('~')
        && !Path::new(text)
            .components()
            .any(|component| component == Component::ParentDir)
}

/// Every rest of a short option's cluster, as `.env` in `-if.env`: any of
/// its letters may take the rest as its value. Read only for secrets, where
/// a rest that isn't a value can do no more than ask.
fn cluster_rests(text: &str) -> impl Iterator<Item = &str> {
    let cluster = text
        .strip_prefix('-')
        .filter(|rest| !rest.starts_with('-'))
        .unwrap_or_default();
    cluster
        .char_indices()
        .skip(1)
        .map(move |(at, _)| &cluster[at..])
}

/// Whether any argument is one of `options`, alone or as `--option=value`.
fn has_option(arguments: &[Word], options: &[&str]) -> bool {
    arguments.iter().map(Word::text).any(|text| {
        options.iter().any(|option| {
            text == *option
                || text
                    .strip_prefix(option)
                    .is_some_and(|rest| rest.starts_with('='))
        })
    })
}

/// Whether `printf` with `arguments` sets no variable later parts run
/// with: no `-v`, and a format, the first word after any options, without
/// `%n`.
fn printf_reads(arguments: &[Word]) -> bool {
    let mut words = arguments.iter().map(Word::text);
    let format = loop {
        match words.next() {
            Some("--") => break words.next(),
            Some(option) if option.starts_with("-v") => return false,
            Some(option) if option.starts_with('-') && option != "-" => {}
            word => break word,
        }
    };
    !format.is_some_and(writes_variable)
}

/// Whether a `printf` format holds `%n`, which writes the count printed so
/// far into the variable its argument names.
fn writes_variable(format: &str) -> bool {
    let mut chars = format.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        // Flags, width, precision and length modifiers come before the
        // conversion letter: `%5ln` is `%n`.
        let conversion = chars.find(|c| !c.is_ascii_digit() && !"-+ #.*'hlLjzt".contains(*c));
        if conversion == Some('n') {
            return true;
        }
    }
    false
}

/// Whether `sed` only prints: `-n` and a script of an optional line range
/// and `p`.
fn sed_prints(arguments: &[Word]) -> bool {
    let [quiet, script, ..] = arguments else {
        return false;
    };
    let line =
        |text: &str| text == "$" || (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()));
    let range = script.text().strip_suffix('p').unwrap_or("x");
    matches!(quiet.text(), "-n" | "--quiet" | "--silent")
        && (range.is_empty()
            || range
                .split_once(',')
                .map_or_else(|| line(range), |(from, to)| line(from) && line(to)))
        && arguments[2..].iter().all(|w| !w.text().starts_with('-'))
}

/// Whether a `git` command is one that only reads.
fn git_reads(arguments: &[Word]) -> bool {
    let arguments = match arguments.split_first() {
        Some((first, rest)) if first.text() == "--no-pager" => rest,
        _ => arguments,
    };
    let Some((subcommand, rest)) = arguments.split_first() else {
        return false;
    };
    match subcommand.text() {
        "status" | "blame" | "rev-parse" | "ls-files" => true,
        "diff" | "log" | "show" => !has_option(rest, &["--output", "--ext-diff"]),
        "remote" => rest.iter().all(|w| matches!(w.text(), "-v" | "--verbose")),
        "branch" => rest.iter().all(|w| BRANCH_LISTING.contains(&w.text())),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
