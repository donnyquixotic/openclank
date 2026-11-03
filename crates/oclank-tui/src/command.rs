//! What a submitted line asks for. A line that starts with `/model` is the
//! interface's own command; every other line goes to the model as written.

use oclank_core::record::Binding;

/// What a submitted line asks for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Typed {
    /// Text for the model.
    Input(String),
    /// `/model` alone: what it can switch to.
    ListModels,
    /// `/model endpoint/model`.
    SwitchModel(Binding),
    /// `/model` followed by something that names no model.
    ModelUsage,
}

/// How `/model` is used, for the notes that teach it.
pub(crate) const MODEL_USAGE: &str = "switch with /model endpoint/model";

/// Reads one submitted line.
pub(crate) fn parse(text: String) -> Typed {
    let Some(rest) = text.strip_prefix("/model") else {
        return Typed::Input(text);
    };
    // `/models` and the like are not this command.
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return Typed::Input(text);
    }
    let argument = rest.trim();
    if argument.is_empty() {
        return Typed::ListModels;
    }
    match argument.split_once('/') {
        Some((endpoint, model))
            if !endpoint.is_empty()
                && !model.is_empty()
                && !argument.contains(char::is_whitespace) =>
        {
            Typed::SwitchModel(Binding {
                endpoint: endpoint.to_owned(),
                model: model.to_owned(),
                effort: None,
            })
        }
        _ => Typed::ModelUsage,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn switch(endpoint: &str, model: &str) -> Typed {
        Typed::SwitchModel(Binding {
            endpoint: endpoint.to_owned(),
            model: model.to_owned(),
            effort: None,
        })
    }

    #[test]
    fn model_names_its_endpoint_then_the_model_as_the_endpoint_spells_it() {
        assert_eq!(
            parse("/model openrouter/anthropic/claude-haiku-5.5".to_owned()),
            switch("openrouter", "anthropic/claude-haiku-5.5")
        );
        assert_eq!(
            parse("/model\t local/qwen \n".to_owned()),
            switch("local", "qwen")
        );
        assert_eq!(parse("/model".to_owned()), Typed::ListModels);
        assert_eq!(parse("/model  ".to_owned()), Typed::ListModels);
        for unusable in [
            "/model qwen",
            "/model /qwen",
            "/model local/",
            "/model a/b c",
        ] {
            assert_eq!(parse(unusable.to_owned()), Typed::ModelUsage, "{unusable}");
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
        ] {
            assert_eq!(parse(text.to_owned()), Typed::Input(text.to_owned()));
        }
    }
}
