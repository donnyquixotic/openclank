//! What `/config`'s Status tab shows of where a session's settings come
//! from: the configuration file and its endpoints, never a key, and the
//! other files.

use std::path::Path;

use openclank_core::permissions::RuleFiles;
use openclank_core::provider::Protocol;
use openclank_core::workspace::plain;

use super::{Config, KeySource};

/// The lines the Status tab shows for the configuration `file`, which holds
/// `config` when it exists, the rules `rules` reads, and the personal
/// instructions `personal`.
pub(crate) fn lines(
    file: &Path,
    config: Option<&Config>,
    rules: &RuleFiles,
    personal: Option<&Path>,
) -> Vec<String> {
    let mut lines = Vec::new();
    match config {
        Some(config) => {
            lines.push(format!("configuration: {}", file.display()));
            lines.extend(endpoints(config));
        }
        None => lines.push(format!("no configuration file at {}", file.display())),
    }
    let global = rules
        .global()
        .map_or_else(String::new, |path| format!("{} and ", path.display()));
    lines.push(format!(
        "rules: {global}{}, which \"don't ask again\" saves to",
        plain(rules.project()).display()
    ));
    let configs: Vec<String> = rules
        .configs()
        .iter()
        .filter(|path| path.is_file())
        .map(|path| plain(path).display().to_string())
        .collect();
    if !configs.is_empty() {
        lines.push(format!("project configuration: {}", configs.join(", ")));
    }
    if let Some(personal) = personal {
        let missing = if personal.is_file() { "" } else { "none at " };
        lines.push(format!(
            "personal instructions: {missing}{}",
            personal.display()
        ));
    }
    lines
}

/// The Status tab's line naming the project's instruction files a session
/// reads, `names` from the repository's top down, or none.
pub(crate) fn project_guidance(names: &[String]) -> String {
    if names.is_empty() {
        return "project instructions: none".to_owned();
    }
    format!("project instructions: {}", names.join(", "))
}

/// One line per endpoint `config` sets up, then the catalog's entries and
/// the variables left out of commands, when it has them.
fn endpoints(config: &Config) -> Vec<String> {
    let mut lines = Vec::new();
    lines.extend(config.endpoints.iter().map(|(id, endpoint)| {
        let protocol = match endpoint.protocol {
            Protocol::OpenAiCompatible => "openai_compatible",
            Protocol::OpenAiResponses => "openai_responses",
            Protocol::AnthropicMessages => "anthropic_messages",
        };
        let key = match &endpoint.key {
            Some(KeySource::Keychain) => "key in the keychain".to_owned(),
            Some(KeySource::File) => "key in its file beside the configuration".to_owned(),
            Some(KeySource::Env(variable)) => format!("key from ${variable}"),
            None => "no key".to_owned(),
        };
        format!(
            "  endpoint {id}: {protocol} at {}, {key}",
            endpoint.base_url
        )
    }));
    if !config.models.is_empty() {
        lines.push(format!("  catalog entries: {}", config.models.len()));
    }
    if !config.env_exclude.is_empty() {
        lines.push(format!(
            "  left out of commands: {}",
            config.env_exclude.join(", ")
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::fs;

    use openclank_core::workspace::Workspace;

    use super::*;
    use crate::fixture::Scratch;

    const CONFIG: &str = r#"
model = "openrouter/vendor/model"
mode = "allow"
effort = "high"
view = "minimal"
env_exclude = ["DEPLOY_TOKEN"]

[endpoints.openrouter]
protocol = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"
key = "keychain"

[endpoints.ci]
protocol = "openai_compatible"
base_url = "https://ci.example/v1"
key = { env = "CI_LLM_KEY" }

[roles]
planner = "openrouter/vendor/planner"
agents = "ci/cheap"

[sandbox]
network = true
"#;

    #[test]
    fn the_settings_name_every_file_and_never_a_key() {
        let scratch = Scratch::created("shown");
        let dir = scratch.join("config");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(super::super::FILE), CONFIG).unwrap();
        let workspace = Workspace::open(&scratch, &[]).unwrap();
        let rules = RuleFiles::new(&workspace, Some(&dir), &scratch.join("data"));
        let config = super::super::load(&dir, None).unwrap();
        let file = dir.join(super::super::FILE);
        let shown = lines(&file, config.as_ref(), &rules, Some(&dir.join("AGENTS.md")));
        let expected = [
            format!("configuration: {}", file.display()),
            "  endpoint ci: openai_compatible at https://ci.example/v1, key from $CI_LLM_KEY".to_owned(),
            "  endpoint openrouter: openai_compatible at https://openrouter.ai/api/v1, key in the keychain".to_owned(),
            "  left out of commands: DEPLOY_TOKEN".to_owned(),
            format!(
                "rules: {} and {}, which \"don't ask again\" saves to",
                dir.join("rules.toml").display(),
                plain(rules.project()).display()
            ),
            format!(
                "personal instructions: none at {}",
                dir.join("AGENTS.md").display()
            ),
        ];
        assert_eq!(shown, expected);
        fs::write(dir.join("AGENTS.md"), "Mine.\n").unwrap();
        let shown = lines(&file, config.as_ref(), &rules, Some(&dir.join("AGENTS.md")));
        assert_eq!(
            shown.last().unwrap(),
            &format!("personal instructions: {}", dir.join("AGENTS.md").display())
        );
        let missing = lines(&file, None, &rules, None);
        assert_eq!(
            missing[0],
            format!("no configuration file at {}", file.display())
        );
    }

    #[test]
    fn the_project_instructions_are_named_from_the_top_or_none() {
        assert_eq!(project_guidance(&[]), "project instructions: none");
        let names = ["AGENTS.md".to_owned(), "crates/AGENTS.md".to_owned()];
        assert_eq!(
            project_guidance(&names),
            "project instructions: AGENTS.md, crates/AGENTS.md"
        );
    }
}
