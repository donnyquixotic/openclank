//! The interface's own commands. A submitted line that starts with the name
//! of one is read here; every other line, a `/` the
//! interface does not know included, goes to the model as written.

use std::iter;

use oclank_core::provider::ModelRef;
use oclank_core::record::PermissionMode;

/// What a submitted line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Typed {
    /// Text for the model.
    Input(String),
    Model(ModelCommand),
    Permissions(PermissionCommand),
}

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

/// Reads one submitted line.
pub(crate) fn parse(text: String) -> Typed {
    match command(&text) {
        Some(("model", rest)) => Typed::Model(model(rest)),
        Some(("permissions", rest)) => Typed::Permissions(permissions(rest)),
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
            "/help",
            "/",
            "/etc/hosts is broken",
        ] {
            assert_eq!(parse(text.to_owned()), Typed::Input(text.to_owned()));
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
