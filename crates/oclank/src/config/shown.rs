//! What `/config` shows: the configuration file's settings, never a key,
//! and the other files a session's settings come from.

use std::path::Path;

use oclank_core::frontend::View;
use oclank_core::permissions::RuleFiles;
use oclank_core::provider::Protocol;
use oclank_core::record::{Effort, PermissionMode};

use super::{Config, KeySource};

/// The lines `/config` shows for the configuration `file`, which holds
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
            lines.extend(settings(config));
        }
        None => lines.push(format!("no configuration file at {}", file.display())),
    }
    let global = rules
        .global()
        .map_or_else(String::new, |path| format!("{} and ", path.display()));
    lines.push(format!(
        "rules: {global}{}, which \"always\" saves to",
        rules.project().display()
    ));
    let configs: Vec<String> = rules
        .configs()
        .iter()
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .collect();
    if !configs.is_empty() {
        lines.push(format!("project configuration: {}", configs.join(", ")));
    }
    if let Some(personal) = personal {
        lines.push(format!("personal instructions: {}", personal.display()));
    }
    lines.push(
        "/model and /permissions switch this session; the defaults change in the configuration file"
            .to_owned(),
    );
    lines
}

/// One line per setting `config` holds.
fn settings(config: &Config) -> Vec<String> {
    let model = config
        .model
        .as_ref()
        .map_or_else(|| "none".to_owned(), ToString::to_string);
    let mode = mode_name(config.mode.unwrap_or(PermissionMode::Ask));
    let view = match config.view {
        View::Minimal => "minimal",
        View::Normal => "normal",
        View::Verbose => "verbose",
    };
    let mut lines = vec![
        format!("  model: {model}"),
        format!("  mode: {mode}"),
        format!("  view: {view}"),
    ];
    if let Some(effort) = config.effort {
        let effort = match effort {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
            Effort::Max => "max",
        };
        lines.push(format!("  effort: {effort}"));
    }
    if config.network {
        lines.push("  sandbox.network: on".to_owned());
    }
    if config.teams {
        lines.push("  experimental.teams: on".to_owned());
    }
    let roles = [
        ("planner", &config.roles.planner),
        ("reviewer", &config.roles.reviewer),
        ("agents", &config.roles.agents),
    ];
    lines.extend(
        roles
            .iter()
            .filter_map(|(role, model)| Some(format!("  roles.{role}: {}", model.as_ref()?))),
    );
    lines.extend(config.endpoints.iter().map(|(id, endpoint)| {
        let protocol = match endpoint.protocol {
            Protocol::OpenAiCompatible => "openai_compatible",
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

const fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::ReadOnly => "read-only",
        PermissionMode::Ask => "ask",
        PermissionMode::AutoEdit => "auto-edit",
        PermissionMode::FullAuto => "full-auto",
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use oclank_core::workspace::Workspace;

    use super::*;
    use crate::fixture::Scratch;

    const CONFIG: &str = r#"
model = "openrouter/vendor/model"
mode = "auto-edit"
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

[experimental]
teams = true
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
            "  model: openrouter/vendor/model".to_owned(),
            "  mode: auto-edit".to_owned(),
            "  view: minimal".to_owned(),
            "  effort: high".to_owned(),
            "  sandbox.network: on".to_owned(),
            "  experimental.teams: on".to_owned(),
            "  roles.planner: openrouter/vendor/planner".to_owned(),
            "  roles.agents: ci/cheap".to_owned(),
            "  endpoint ci: openai_compatible at https://ci.example/v1, key from $CI_LLM_KEY".to_owned(),
            "  endpoint openrouter: openai_compatible at https://openrouter.ai/api/v1, key in the keychain".to_owned(),
            "  left out of commands: DEPLOY_TOKEN".to_owned(),
            format!(
                "rules: {} and {}, which \"always\" saves to",
                dir.join("rules.toml").display(),
                rules.project().display()
            ),
            format!("personal instructions: {}", dir.join("AGENTS.md").display()),
        ];
        assert_eq!(shown[..expected.len()], expected);
        assert!(shown[expected.len()].starts_with("/model and /permissions"));
        let missing = lines(&file, None, &rules, None);
        assert_eq!(
            missing[0],
            format!("no configuration file at {}", file.display())
        );
    }
}
