//! The interface's own commands. A submitted line that starts with the name
//! of one is read here; every other line, a `/` the
//! interface does not know included, goes to the model as written.

use std::iter;

use oclank_core::provider::ModelRef;
use oclank_core::record::{Listed, PermissionMode};

/// What a submitted line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Typed {
    /// Text for the model.
    Input(String),
    Model(ModelCommand),
    Permissions(PermissionCommand),
    Resume(ResumeCommand),
    /// `/help`: the commands and keys.
    Help,
    /// `/cost`: what the session has spent.
    Cost,
    /// `/config`: the settings and the files they come from.
    Config,
    /// `/init`: ask the model to draft an AGENTS.md, with what the user
    /// typed after it, trimmed; empty when nothing.
    Init(String),
}

/// What `/init` sends the model, before anything typed after it.
const INIT_PROMPT: &str = "Write an AGENTS.md for coding agents working in this repository, at its root, or in this folder when it is not in one. Read the build files, the README, the CI configuration and some of the source first. Cover the exact commands to build, test, lint and format; the layout; and the conventions an agent would not guess from the code. Keep it short and invent nothing. If an AGENTS.md exists, improve it in place and keep what it says.";

/// What `/help` shows.
pub(crate) const HELP: [&str; 17] = [
    "commands:",
    "  /help                this list",
    "  /model [name]        list the models, or switch to one",
    "  /permissions [mode]  show the mode and the rules, or switch the mode",
    "  /resume [number]     list this folder's other sessions, or resume one",
    "  /cost                what this session has spent",
    "  /config              the settings and the files they come from",
    "  /init [text]         have the model draft an AGENTS.md",
    "  /<skill> [text]      run a skill with your text",
    "  !command             run a command yourself",
    "  @path                attach a file to your message",
    "keys:",
    "  Enter                send",
    "  Alt+Enter, Ctrl+J    a new line",
    "  Esc                  cancel the running turn",
    "  Ctrl+C               cancel, clear the input, or quit when it is empty",
    "  Ctrl+D               quit when the input is empty",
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

/// The most characters of a session's first input the list shows.
const FIRST_INPUT_CHARS: usize = 60;

/// What `/permissions` asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PermissionCommand {
    /// `/permissions` alone: the mode and the rules.
    Show,
    /// `/permissions` and a mode's name.
    Switch(PermissionMode),
    /// `/permissions` followed by something that names no mode.
    Usage,
}

/// How `/permissions` switches the mode, for the note that teaches it.
pub(crate) const PERMISSIONS_USAGE: &str =
    "switch with /permissions read-only, ask, auto-edit or full-auto";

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
pub const COMMANDS: [&str; 7] = [
    "config",
    "cost",
    "help",
    "init",
    "model",
    "permissions",
    "resume",
];

/// Reads one submitted line.
pub(crate) fn parse(text: String) -> Typed {
    match command(&text) {
        Some(("model", rest)) => Typed::Model(model(rest)),
        Some(("permissions", rest)) => Typed::Permissions(permissions(rest)),
        Some(("resume", rest)) => Typed::Resume(resume(rest)),
        Some(("help", _)) => Typed::Help,
        Some(("cost", _)) => Typed::Cost,
        Some(("config", _)) => Typed::Config,
        Some(("init", rest)) => Typed::Init(rest.trim().to_owned()),
        _ => Typed::Input(text),
    }
}

/// The name of the command `text` starts with, and the rest of it: a `/`
/// at its very start, then everything up to whitespace or the end.
fn command(text: &str) -> Option<(&str, &str)> {
    let line = text.strip_prefix('/')?;
    Some(line.split_at(line.find(char::is_whitespace).unwrap_or(line.len())))
}

fn permissions(rest: &str) -> PermissionCommand {
    match rest.trim() {
        "" => PermissionCommand::Show,
        "read-only" => PermissionCommand::Switch(PermissionMode::ReadOnly),
        "ask" => PermissionCommand::Switch(PermissionMode::Ask),
        "auto-edit" => PermissionCommand::Switch(PermissionMode::AutoEdit),
        "full-auto" => PermissionCommand::Switch(PermissionMode::FullAuto),
        _ => PermissionCommand::Usage,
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

/// What `/init` sends: its prompt, then `extra` as the user's own words.
pub(crate) fn init_prompt(extra: &str) -> String {
    if extra.is_empty() {
        INIT_PROMPT.to_owned()
    } else {
        format!("{INIT_PROMPT}\n\nThe user adds: {extra}")
    }
}

/// The note `/resume` alone shows: `sessions`, newest first and numbered as
/// `/resume` picks them, each with when it started and how it began, then
/// how to pick one.
pub(crate) fn session_list(sessions: &[Listed]) -> Vec<String> {
    if sessions.is_empty() {
        return vec!["no other session in this folder".to_owned()];
    }
    let listed = sessions.iter().rev().enumerate().map(|(index, session)| {
        // RFC 3339 down to the minute, with the `T` as a space.
        let started = session.started_at.get(..16).unwrap_or(&session.started_at);
        let began = session.first_input.as_deref().map_or_else(
            || "(no input)".to_owned(),
            |text| {
                let line = text.lines().next().unwrap_or_default();
                line.chars().take(FIRST_INPUT_CHARS).collect()
            },
        );
        format!(
            "  {}  {}  {began}",
            index + 1,
            started.replacen('T', " ", 1)
        )
    });
    iter::once("sessions in this folder, newest first:".to_owned())
        .chain(listed)
        .chain(iter::once(RESUME_USAGE.to_owned()))
        .collect()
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

/// The note `/model` alone shows: the models it can switch to, then how to.
pub(crate) fn model_list(models: &[ModelRef]) -> Vec<String> {
    let listed: Vec<String> = if models.is_empty() {
        vec!["no model to switch to is configured".to_owned()]
    } else {
        let names = models.iter().map(|model| format!("  {model}"));
        iter::once("models:".to_owned()).chain(names).collect()
    };
    listed
        .into_iter()
        .chain(iter::once(MODEL_USAGE.to_owned()))
        .collect()
}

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
            "/models",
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
    fn help_and_cost_are_read_with_or_without_text_after_them() {
        for (text, typed) in [
            ("/help", Typed::Help),
            ("/help models", Typed::Help),
            ("/cost", Typed::Cost),
            ("/cost\n", Typed::Cost),
            ("/config", Typed::Config),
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
    fn the_model_list_names_each_model_or_says_there_is_none() {
        let models = ["openrouter/vendor/model", "local/qwen"].map(|text| text.parse().unwrap());
        assert_eq!(
            model_list(&models),
            [
                "models:",
                "  openrouter/vendor/model",
                "  local/qwen",
                MODEL_USAGE
            ]
        );
        assert_eq!(
            model_list(&[]),
            ["no model to switch to is configured", MODEL_USAGE]
        );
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
    fn the_session_list_numbers_the_newest_first_by_how_each_began() {
        let session = |id: &str, at: &str, input: Option<&str>| Listed {
            id: id.parse().unwrap(),
            workspace: "/work".to_owned(),
            started_at: at.to_owned(),
            first_input: input.map(str::to_owned),
        };
        let sessions = [
            session(
                "019a6d0e-7c00-7000-8000-000000000001",
                "2026-11-15T09:30:12.000Z",
                Some("fix the parser\nand its tests"),
            ),
            session(
                "019a6d0e-7c00-7000-8000-000000000002",
                "2026-11-16T10:42:00.500Z",
                None,
            ),
        ];
        assert_eq!(
            session_list(&sessions),
            [
                "sessions in this folder, newest first:",
                "  1  2026-11-16 10:42  (no input)",
                "  2  2026-11-15 09:30  fix the parser",
                RESUME_USAGE,
            ]
        );
        assert_eq!(session_list(&[]), ["no other session in this folder"]);
    }

    #[test]
    fn permissions_shows_or_switches_and_other_spellings_stay_model_input() {
        for text in ["/permissions", "/permissions ", "/permissions\n"] {
            assert_eq!(
                parse(text.to_owned()),
                Typed::Permissions(PermissionCommand::Show)
            );
        }
        for (text, mode) in [
            ("/permissions read-only", PermissionMode::ReadOnly),
            ("/permissions ask", PermissionMode::Ask),
            ("/permissions  auto-edit\n", PermissionMode::AutoEdit),
            ("/permissions full-auto", PermissionMode::FullAuto),
        ] {
            assert_eq!(
                parse(text.to_owned()),
                Typed::Permissions(PermissionCommand::Switch(mode))
            );
        }
        for text in ["/permissions --yes", "/permissions ask now"] {
            assert_eq!(
                parse(text.to_owned()),
                Typed::Permissions(PermissionCommand::Usage)
            );
        }
        for text in ["/permissionsx", " /permissions", "permissions"] {
            assert_eq!(parse(text.to_owned()), Typed::Input(text.to_owned()));
        }
    }
}
