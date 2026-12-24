//! The interface's own commands. A submitted line that starts with the name
//! of one is read here; every other line goes to the model as written, but
//! a `/name` that is neither a command nor a skill, which the interface
//! refuses.

use std::borrow::Cow;
use std::iter;
use std::path::is_separator;

use openclank_core::provider::ModelRef;
use openclank_core::record::PermissionMode;
use openclank_core::session::IMPLEMENT;

use crate::menu::ENTRIES;

/// What a submitted line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Typed {
    /// Text for the model.
    Input(String),
    /// `/exit` or `/quit`.
    Quit,
    Model(ModelCommand),
    Permissions(PermissionCommand),
    Resume(ResumeCommand),
    /// `/help`: the commands and keys.
    Help,
    /// `/cost`: what the session has spent.
    Cost,
    /// `/clear`: start a new conversation, leaving this one to `/resume`.
    Clear,
    /// `/setup`: add an endpoint and a model, or change a key.
    Setup,
    /// `/config`: the settings, and the status of what's in use.
    Config,
    /// `/doctor`: doctor's report, shown in the session.
    Doctor,
    /// `/effort`: pick how hard this session's model reasons.
    Effort,
    /// `/mcp`, or `/mcp list`: the MCP servers and what the start found
    /// of them; with other words after it, those words, which change them;
    /// `None` when a quote among them isn't closed.
    Mcp(Option<Vec<String>>),
    /// `/theme`: pick the colours, saved for later sessions.
    Theme,
    /// `/compact [focus]`: summarize the earlier turns, keeping what the
    /// focus names; empty for none.
    Compact(String),
    /// `/undo`: put back the last turn's file changes.
    Undo,
    /// `/diff`: the working tree's changes.
    Diff,
    /// `/find`: search the full-screen view for these words.
    Find(String),
    /// `/fork`: continue in a copy of the conversation.
    Fork,
    /// `/tasks`: what needs you, the background agents and commands, and
    /// the todo list.
    Tasks,
    /// `/init`: ask the model to draft an AGENTS.md, with what the user
    /// typed after it, trimmed; empty when nothing.
    Init(String),
    /// `/plan`: plan the task typed after it, trimmed; empty when nothing.
    Plan(String),
    /// `/goal`: the condition typed after it, trimmed, or a word that
    /// clears it; empty to show the goal.
    Goal(String),
    /// `/remote`: the relay's line typed after it, trimmed; empty to turn
    /// remote on with the settings kept, or show it.
    Remote(String),
}

/// What `/init` sends the model, before anything typed after it.
const INIT_PROMPT: &str = "Write an AGENTS.md for coding agents working in this repository, at its root, or in this folder when it is not in one. Read the build files, the README, the CI configuration and some of the source first. Cover the exact commands to build, test, lint and format; the layout; and the conventions an agent would not guess from the code. Keep it short and invent nothing. If an AGENTS.md exists, improve it in place and keep what it says.";

/// What `/plan` sends the model, before the task.
const PLAN_PROMPT: &str = "Plan this task before changing anything. You are in read-only mode: read, search and run read-only commands to understand what the task needs, and ask the user about anything you can't settle from the code. Then reply with the plan alone, complete enough to work from without this conversation: the steps in order, the files each one changes, and how the result will be checked. The user will accept it or ask for changes.";

/// The choices once a plan is proposed, in order: implement it, clear the
/// context and implement it, or keep planning.
pub(crate) const PLAN_CHOICES: [&str; 3] = [
    "Yes, implement it",
    "Yes, clear the context and implement it",
    "No, keep planning",
];

/// Where among [`PLAN_CHOICES`] the one that keeps planning is.
pub(crate) const KEEP_PLANNING: usize = 2;

/// How `/plan` is used, for the note that teaches it.
pub(crate) const PLAN_USAGE: &str = "describe what to plan: /plan <task>";

/// What `/help` shows: the menu's commands and built-in skills, then the
/// rest of what you can type, and the keys.
pub(crate) fn help() -> Vec<String> {
    let commands = ENTRIES.iter().flat_map(|entry| {
        let line = format!("  {:<21}{}", entry.label(), entry.says);
        let undo = (entry.name == "undo").then(|| format!("  {:<21}{UNDO_KEEPS}", ""));
        iter::once(line).chain(undo)
    });
    iter::once("commands:".to_owned())
        .chain(commands)
        .chain(HELP_REST.iter().map(|&line| line.to_owned()))
        .collect()
}

/// What `/undo` leaves, under its line in `/help`.
const UNDO_KEEPS: &str =
    "(a command's or an agent's changes stay, except to a file the turn's edits changed)";

/// What `/help` shows after the menu's entries.
const HELP_REST: [&str; 19] = [
    "  /<skill> [text]      run a skill with your text",
    "  !command             run a command yourself",
    "  @path                attach a file to your message; Tab completes it",
    "keys:",
    "  Enter                send",
    "  Alt+Enter, Ctrl+J    a new line",
    "  Esc                  cancel the running turn",
    "  Esc Esc              clear the input, kept in the history",
    "  Ctrl+C               cancel, clear the input, or quit on a second press",
    "  Ctrl+D               quit when the input is empty",
    "  Ctrl+O               show long output whole, or collapse it again",
    "  Ctrl+R               search what you sent earlier",
    "  Ctrl+F               search the full-screen view; /find does too",
    "  drag                 copy from the full-screen view; right-click pastes",
    "  Ctrl+T               /tasks; Enter there opens an agent's thread",
    "  Shift+Tab            switch to ask, allow, read or auto in turn;",
    "                       auto (no sandbox) comes before auto once you chose it",
    "  /                    the commands and skills; Tab completes, Enter runs",
    "  ?                    this list, when the input is empty",
];

/// What `/resume` asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResumeCommand {
    /// `/resume` alone: the sessions it can switch to.
    List,
    /// `/resume` and a number from that list, from 1.
    Pick(usize),
    /// `/resume` followed by something that is no number.
    Usage,
}

/// How `/resume` is used, for the notes that teach it.
pub(crate) const RESUME_USAGE: &str = "resume one with /resume and its number";

/// What `/permissions` asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PermissionCommand {
    /// `/permissions` alone: the modes to pick from, and the rules.
    Show,
    /// `/permissions` and a mode's name.
    Switch(PermissionMode),
    /// `/permissions auto --no-sandbox`.
    AutoWithoutSandbox,
    /// `/permissions add` and the words of an allow rule to add.
    Add(String),
    /// `/permissions remove` and the words of an allow rule to take out.
    Remove(String),
    /// `/permissions` followed by this, which is none of the above.
    Usage(String),
}

/// Every form of `/permissions`, for the note that teaches them.
pub(crate) const PERMISSIONS_USAGE: &str = "Use /permissions alone for the panel, /permissions read, ask, allow, auto or auto --no-sandbox to switch the mode, or /permissions add or remove <words> to change an allow rule.";

/// What `/model` asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ModelCommand {
    /// `/model` alone: what it can switch to.
    List,
    /// `/model endpoint/model`.
    Switch(ModelRef),
    /// `/model` followed by something that names no model.
    Usage,
}

/// How `/model` is used, for the notes that teach it.
pub(crate) const MODEL_USAGE: &str = "switch with /model endpoint/model";

/// The interface's own commands, which no skill may be named.
pub const COMMANDS: [&str; 24] = [
    "clear",
    "compact",
    "config",
    "cost",
    "diff",
    "doctor",
    "effort",
    "exit",
    "find",
    "fork",
    "goal",
    "help",
    "init",
    "mcp",
    "model",
    "permissions",
    "plan",
    "quit",
    "remote",
    "resume",
    "setup",
    "tasks",
    "theme",
    "undo",
];

/// How `/mcp` changes your servers, said in place of a line it can't read.
pub const MCP_USAGE: &str = "Use /mcp add <name> -- <command> [args...], /mcp add <name> --url <url>, /mcp remove <name> or /mcp context7.";

/// Whether `text` is `/remote` with a line after it, which may carry the
/// relay's secret, or `/mcp` with `--env`, or with `--url` and a `?` or an
/// `@`, which may carry a variable's value or a token, so it's kept in no
/// history.
pub(crate) fn carries_a_secret(text: &str) -> bool {
    match command(text) {
        Some(("remote", rest)) => !rest.trim().is_empty(),
        Some(("mcp", rest)) => {
            rest.contains("--env") || rest.contains("--url") && rest.contains(['?', '@'])
        }
        _ => false,
    }
}

/// `rest` split into words at whitespace outside quotes: a part in single
/// or double quotes joins the word it touches, and a backslash is kept as
/// typed, as Windows paths need. `None` when a quote isn't closed.
fn words(rest: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for char in rest.chars() {
        match quote {
            Some(open) if char == open => quote = None,
            None if matches!(char, '"' | '\'') => {
                quote = Some(char);
                word.get_or_insert_default();
            }
            None if char.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(char),
        }
    }
    words.extend(word);
    quote.is_none().then_some(words)
}

/// Reads one submitted line.
pub(crate) fn parse(text: String) -> Typed {
    match command(&text) {
        Some(("model", rest)) => Typed::Model(model(rest)),
        Some(("permissions", rest)) => Typed::Permissions(permissions(rest)),
        Some(("resume", rest)) => Typed::Resume(resume(rest)),
        Some(("help", _)) => Typed::Help,
        Some(("exit" | "quit", _)) => Typed::Quit,
        Some(("cost", _)) => Typed::Cost,
        Some(("config", _)) => Typed::Config,
        Some(("doctor", _)) => Typed::Doctor,
        Some(("clear", _)) => Typed::Clear,
        Some(("setup", _)) => Typed::Setup,
        Some(("effort", _)) => Typed::Effort,
        Some(("theme", _)) => Typed::Theme,
        Some(("mcp", rest)) => Typed::Mcp(match rest.trim() {
            "" | "list" => Some(Vec::new()),
            rest => words(rest),
        }),
        Some(("compact", rest)) => Typed::Compact(rest.trim().to_owned()),
        Some(("undo", _)) => Typed::Undo,
        Some(("diff", _)) => Typed::Diff,
        Some(("find", rest)) => Typed::Find(rest.trim().to_owned()),
        Some(("fork", _)) => Typed::Fork,
        Some(("tasks", _)) => Typed::Tasks,
        Some(("init", rest)) => Typed::Init(rest.trim().to_owned()),
        Some(("plan", rest)) => Typed::Plan(rest.trim().to_owned()),
        Some(("goal", rest)) => Typed::Goal(rest.trim().to_owned()),
        Some(("remote", rest)) => Typed::Remote(rest.trim().to_owned()),
        _ => Typed::Input(text),
    }
}

/// The name `text` gives a command or a skill: a `/` at its very start,
/// then a name with no other `/` or `.`, as a path such as `/home/…` has;
/// `None` for anything else.
pub(crate) fn named(text: &str) -> Option<&str> {
    let (name, _) = command(text)?;
    (!name.is_empty() && !name.contains(['/', '.'])).then_some(name)
}

/// The name of the command `text` starts with, and the rest of it: a `/`
/// at its very start, then everything up to whitespace or the end.
fn command(text: &str) -> Option<(&str, &str)> {
    let line = text.strip_prefix('/')?;
    Some(line.split_at(line.find(char::is_whitespace).unwrap_or(line.len())))
}

fn permissions(rest: &str) -> PermissionCommand {
    match rest.trim().split_once(char::is_whitespace) {
        Some(("add", words)) => return PermissionCommand::Add(words.trim().to_owned()),
        Some(("remove", words)) => return PermissionCommand::Remove(words.trim().to_owned()),
        _ => {}
    }
    match rest.split_whitespace().collect::<Vec<_>>()[..] {
        [] => PermissionCommand::Show,
        ["read"] => PermissionCommand::Switch(PermissionMode::Read),
        ["ask"] => PermissionCommand::Switch(PermissionMode::Ask),
        ["allow"] => PermissionCommand::Switch(PermissionMode::Allow),
        ["auto"] => PermissionCommand::Switch(PermissionMode::Auto),
        ["auto", "--no-sandbox"] => PermissionCommand::AutoWithoutSandbox,
        _ => PermissionCommand::Usage(rest.trim().to_owned()),
    }
}

fn resume(rest: &str) -> ResumeCommand {
    match rest.trim() {
        "" => ResumeCommand::List,
        number => match number.parse() {
            Ok(picked) if picked > 0 => ResumeCommand::Pick(picked),
            _ => ResumeCommand::Usage,
        },
    }
}

/// What `/plan` sends the model for `task`.
pub(crate) fn plan_prompt(task: &str) -> String {
    format!("{PLAN_PROMPT}\n\nThe task: {task}")
}

/// What `/init` sends: its prompt, then `extra` as the user's own words.
pub(crate) fn init_prompt(extra: &str) -> String {
    if extra.is_empty() {
        INIT_PROMPT.to_owned()
    } else {
        format!("{INIT_PROMPT}\n\nThe user adds: {extra}")
    }
}

/// `text` as you typed it: `/plan <task>` or `/init [text]` for the
/// prompt either sends, which the conversation shows in its place, and any
/// other text as it is.
pub(crate) fn as_typed(text: &str) -> Cow<'_, str> {
    if let Some(task) = text
        .strip_prefix(PLAN_PROMPT)
        .and_then(|rest| rest.strip_prefix("\n\nThe task: "))
    {
        return Cow::Owned(format!("/plan {task}"));
    }
    match text.strip_prefix(INIT_PROMPT) {
        Some("") => Cow::Borrowed("/init"),
        Some(rest) => rest
            .strip_prefix("\n\nThe user adds: ")
            .map_or(Cow::Borrowed(text), |extra| {
                Cow::Owned(format!("/init {extra}"))
            }),
        None => Cow::Borrowed(text),
    }
}

/// Whether OpenClank wrote `text`, recorded as typed input: `/plan`'s or
/// `/init`'s prompt, or what accepting a plan sends.
pub(crate) fn written_for_you(text: &str) -> bool {
    text.starts_with(PLAN_PROMPT) || text.starts_with(INIT_PROMPT) || text == IMPLEMENT
}

fn model(rest: &str) -> ModelCommand {
    let argument = rest.trim();
    if argument.is_empty() {
        return ModelCommand::List;
    }
    match argument.parse() {
        Ok(model) if !argument.contains(char::is_whitespace) => ModelCommand::Switch(model),
        _ => ModelCommand::Usage,
    }
}

/// What Tab does to a `/model` line or an `@path`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Completion {
    /// The line completed as far as the matching names agree.
    Line(String),
    /// The names that match, when they agree on nothing more.
    Candidates(Vec<String>),
}

/// Completes the model name of `line`, a `/model` and the start of a name,
/// from `models`; `None` when `line` is no such line or no model matches.
pub(crate) fn complete_model(line: &str, models: &[ModelRef]) -> Option<Completion> {
    let typed = line.strip_prefix("/model ")?;
    if typed.contains(char::is_whitespace) {
        return None;
    }
    let names: Vec<String> = models
        .iter()
        .map(ToString::to_string)
        .filter(|name| name.starts_with(typed))
        .collect();
    completed("/model ", typed, names)
}

/// The most names an `@path` lists.
const MAX_CANDIDATES: usize = 40;

/// Completes the `@path` that ends `line` from what `entries` finds in its
/// directory, up to the last `/`, by the start of a name after it; `None`
/// when `line` ends in no such word, nothing matches or it's complete.
pub(crate) fn complete_path(
    line: &str,
    entries: impl Fn(&str, &str) -> Vec<String>,
) -> Option<Completion> {
    let path = line.rsplit(char::is_whitespace).next()?.strip_prefix('@')?;
    let name = path.rfind(is_separator).map_or(0, |at| at + 1);
    let (directory, typed) = path.split_at(name);
    let before = &line[..line.len() - typed.len()];
    let names = entries(directory, typed);
    if names == [typed] {
        return None;
    }
    let mut completion = completed(before, typed, names)?;
    if let Completion::Candidates(names) = &mut completion
        && names.len() > MAX_CANDIDATES
    {
        let more = names.len() - MAX_CANDIDATES;
        names.truncate(MAX_CANDIDATES);
        names.push(format!("… and {more} more"));
    }
    Some(completion)
}

/// `typed`, after `before`, completed as far as `names`, which all start
/// with it, agree; `None` without any.
fn completed(before: &str, typed: &str, names: Vec<String>) -> Option<Completion> {
    let first = names.first()?;
    let agreed = names
        .iter()
        .map(|name| common_prefix(first, name))
        .min()
        .unwrap_or(first.len());
    if agreed > typed.len() {
        Some(Completion::Line(format!("{before}{}", &first[..agreed])))
    } else {
        Some(Completion::Candidates(names))
    }
}

/// The length in bytes of the start `a` and `b` share.
fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or_else(|| a.len().min(b.len()), |((at, _), _)| at)
}

/// The words after `/goal` that clear it, as Claude Code takes them.
pub(crate) const GOAL_CLEARS: [&str; 6] = ["clear", "stop", "off", "reset", "none", "cancel"];

#[cfg(test)]
mod tests {
    use super::*;

    fn switch(text: &str) -> Typed {
        Typed::Model(ModelCommand::Switch(text.parse().unwrap()))
    }

    #[test]
    fn model_names_its_endpoint_then_the_model_as_the_endpoint_spells_it() {
        assert_eq!(
            parse("/model openrouter/anthropic/claude-haiku-5.5".to_owned()),
            switch("openrouter/anthropic/claude-haiku-5.5")
        );
        assert_eq!(
            parse("/model\t local/qwen \n".to_owned()),
            switch("local/qwen")
        );
        for alone in ["/model", "/model  ", "/model\n"] {
            assert_eq!(
                parse(alone.to_owned()),
                Typed::Model(ModelCommand::List),
                "{alone:?}"
            );
        }
        for unusable in [
            "/model qwen",
            "/model /qwen",
            "/model local/",
            "/model a/b c",
        ] {
            assert_eq!(
                parse(unusable.to_owned()),
                Typed::Model(ModelCommand::Usage),
                "{unusable}"
            );
        }
    }

    #[test]
    fn any_other_line_is_input_as_written() {
        for text in [
            "/modelx a/b",
            " /model a/b",
            "model a/b",
            "/helpme",
            "/costs",
            "/",
            "/etc/hosts is broken",
        ] {
            assert_eq!(parse(text.to_owned()), Typed::Input(text.to_owned()));
        }
    }

    #[test]
    fn tab_completes_a_model_as_far_as_the_matches_agree() {
        let models: Vec<ModelRef> = [
            "openrouter/vendor/alpha",
            "openrouter/vendor/alpine",
            "local/qwen",
        ]
        .map(|text| text.parse().unwrap())
        .into();
        let complete = |line: &str| complete_model(line, &models);
        assert_eq!(
            complete("/model l"),
            Some(Completion::Line("/model local/qwen".to_owned()))
        );
        assert_eq!(
            complete("/model open"),
            Some(Completion::Line("/model openrouter/vendor/alp".to_owned()))
        );
        assert_eq!(
            complete("/model openrouter/vendor/alp"),
            Some(Completion::Candidates(vec![
                "openrouter/vendor/alpha".to_owned(),
                "openrouter/vendor/alpine".to_owned(),
            ]))
        );
        assert_eq!(complete("/model x"), None);
        assert_eq!(complete("/model a b"), None);
    }

    #[test]
    fn tab_completes_an_at_path_as_far_as_its_matches_agree() {
        let complete = |line: &str, names: &[&str]| {
            complete_path(line, |directory, typed| {
                assert_eq!((directory, typed), ("src/", "ap"), "{line}");
                names.iter().map(|&name| name.to_owned()).collect()
            })
        };
        let line = |text: &str| Some(Completion::Line(text.to_owned()));
        assert_eq!(
            complete("see @src/ap", &["app.rs"]),
            line("see @src/app.rs")
        );
        assert_eq!(complete("@src/ap", &["api/"]), line("@src/api/"));
        assert_eq!(
            complete("one\n@src/ap", &["app.rs", "app/", "apple"]),
            line("one\n@src/app")
        );
        assert_eq!(
            complete("@src/ap", &["api/", "app.rs"]),
            Some(Completion::Candidates(vec![
                "api/".to_owned(),
                "app.rs".to_owned(),
            ]))
        );
        assert_eq!(complete("@src/ap", &[]), None);
        assert_eq!(complete("@src/ap", &["ap"]), None, "already complete");
        assert_eq!(
            complete("@src/ap", &["ap", "app"]),
            Some(Completion::Candidates(vec![
                "ap".to_owned(),
                "app".to_owned()
            ]))
        );
        for other in ["", "src/ap", "me@src/ap", "@src/ap then"] {
            assert_eq!(complete(other, &["app.rs"]), None, "{other}");
        }
    }

    #[test]
    fn an_at_path_lists_forty_names_and_how_many_more() {
        let listed = |count: usize| {
            let names = |_: &str, _: &str| (0..count).map(|at| format!("{at:02}")).collect();
            match complete_path("@", names) {
                Some(Completion::Candidates(names)) => names,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(listed(40).last().unwrap(), "39");
        let more = listed(43);
        assert_eq!(more.len(), 41);
        assert_eq!(more[39..], ["39", "… and 3 more"]);
    }

    #[test]
    fn help_and_cost_are_read_with_or_without_text_after_them() {
        for (text, typed) in [
            ("/help", Typed::Help),
            ("/help model", Typed::Help),
            ("/cost", Typed::Cost),
            ("/cost\n", Typed::Cost),
            ("/config", Typed::Config),
            ("/compact", Typed::Compact(String::new())),
            (
                "/compact keep the API unchanged",
                Typed::Compact("keep the API unchanged".to_owned()),
            ),
            ("/undo", Typed::Undo),
            ("/diff", Typed::Diff),
            ("/init", Typed::Init(String::new())),
            (
                "/init  focus on the CLI\n",
                Typed::Init("focus on the CLI".to_owned()),
            ),
        ] {
            assert_eq!(parse(text.to_owned()), typed, "{text}");
        }
    }

    #[test]
    fn mcp_splits_its_words_as_a_shell_would_but_keeps_a_backslash() {
        let words = |list: &[&str]| Some(list.iter().map(|&word| word.to_owned()).collect());
        for (text, split) in [
            ("/mcp", Some(Vec::new())),
            ("/mcp list", Some(Vec::new())),
            (
                r#"/mcp add q --env GREETING="hello" -- sh -c "echo hi" 'a b'"#,
                words(&[
                    "add",
                    "q",
                    "--env",
                    "GREETING=hello",
                    "--",
                    "sh",
                    "-c",
                    "echo hi",
                    "a b",
                ]),
            ),
            (
                r#"/mcp add files -- npx "C:\Program Files\server" '' x"#,
                words(&[
                    "add",
                    "files",
                    "--",
                    "npx",
                    r"C:\Program Files\server",
                    "",
                    "x",
                ]),
            ),
            (r#"/mcp add q -- sh -c "echo hi"#, None),
            ("/mcp add q -- sh -c 'it", None),
        ] {
            assert_eq!(parse(text.to_owned()), Typed::Mcp(split), "{text}");
        }
    }

    #[test]
    fn resume_lists_or_picks_by_number() {
        assert_eq!(
            parse("/resume".to_owned()),
            Typed::Resume(ResumeCommand::List)
        );
        assert_eq!(
            parse("/resume 2".to_owned()),
            Typed::Resume(ResumeCommand::Pick(2))
        );
        for text in ["/resume 0", "/resume two", "/resume 1 2"] {
            assert_eq!(
                parse(text.to_owned()),
                Typed::Resume(ResumeCommand::Usage),
                "{text}"
            );
        }
    }

    #[test]
    fn permissions_shows_switches_or_changes_a_rule_and_other_spellings_stay_model_input() {
        for text in ["/permissions", "/permissions ", "/permissions\n"] {
            assert_eq!(
                parse(text.to_owned()),
                Typed::Permissions(PermissionCommand::Show)
            );
        }
        for (text, mode) in [
            ("/permissions read", PermissionMode::Read),
            ("/permissions ask", PermissionMode::Ask),
            ("/permissions  allow\n", PermissionMode::Allow),
            ("/permissions auto", PermissionMode::Auto),
        ] {
            assert_eq!(
                parse(text.to_owned()),
                Typed::Permissions(PermissionCommand::Switch(mode))
            );
        }
        for (text, typed) in [
            (
                "/permissions add cargo build\n",
                PermissionCommand::Add("cargo build".to_owned()),
            ),
            (
                "/permissions  remove  git add",
                PermissionCommand::Remove("git add".to_owned()),
            ),
        ] {
            assert_eq!(parse(text.to_owned()), Typed::Permissions(typed), "{text}");
        }
        for (text, word) in [
            ("/permissions --yes", "--yes"),
            ("/permissions ask now", "ask now"),
            ("/permissions allow cargo build", "allow cargo build"),
            ("/permissions add", "add"),
            ("/permissions remove ", "remove"),
        ] {
            assert_eq!(
                parse(text.to_owned()),
                Typed::Permissions(PermissionCommand::Usage(word.to_owned()))
            );
        }
        for text in ["/permissionsx", " /permissions", "permissions"] {
            assert_eq!(parse(text.to_owned()), Typed::Input(text.to_owned()));
        }
    }
}
