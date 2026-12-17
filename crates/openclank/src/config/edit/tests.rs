use openclank_core::provider::{EndpointId, ModelId};

use super::super::load;
use super::*;
use crate::fixture::Scratch;

fn scratch(text: Option<&str>) -> Scratch {
    let dir = Scratch::named("edit");
    if let Some(text) = text {
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(FILE), text).unwrap();
    }
    dir
}

fn model(endpoint: &str, model: &str) -> ModelRef {
    ModelRef {
        endpoint: endpoint.parse::<EndpointId>().unwrap(),
        model: model.parse::<ModelId>().unwrap(),
    }
}

fn gateway(key: Option<KeySource>) -> EndpointConfig {
    EndpointConfig {
        protocol: Protocol::OpenAiCompatible,
        base_url: "https://gw.example/v1".to_owned(),
        key,
        dialect: Dialect::default(),
        reasoning_summaries: true,
    }
}

#[test]
fn a_first_configuration_reads_back_as_chosen() {
    let dir = scratch(None);
    let chosen = model("gw", "vendor/model");
    let endpoint = EndpointConfig {
        protocol: Protocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:8080/v1".to_owned(),
        key: Some(KeySource::Env("GW_KEY".to_owned())),
        dialect: Dialect {
            reasoning_param: ReasoningParam::ReasoningObject,
            usage_include: true,
            max_completion_tokens: true,
            reasoning_delta_field: ReasoningField::ReasoningContent,
        },
        reasoning_summaries: true,
    };
    let path = write(
        &dir,
        &Change {
            model: &chosen,
            endpoint: &endpoint,
            entry: None,
        },
    )
    .unwrap();
    assert_eq!(path, dir.join(FILE));
    let config = load(&dir, None).unwrap().unwrap();
    assert_eq!(config.model, Some(chosen));
    assert_eq!(
        config.endpoints[&"gw".parse::<EndpointId>().unwrap()],
        endpoint
    );
    assert_eq!(config.models.len(), 0);
    assert!(!dir.join("config.toml.new").exists());
}

#[test]
fn every_key_source_and_the_plain_dialect_read_back() {
    for key in [
        None,
        Some(KeySource::Keychain),
        Some(KeySource::File),
        Some(KeySource::Env("GW_KEY".to_owned())),
    ] {
        let dir = scratch(None);
        let endpoint = gateway(key);
        let chosen = model("gw", "m");
        write(
            &dir,
            &Change {
                model: &chosen,
                endpoint: &endpoint,
                entry: None,
            },
        )
        .unwrap();
        let config = load(&dir, None).unwrap().unwrap();
        assert_eq!(
            config.endpoints[&"gw".parse::<EndpointId>().unwrap()],
            endpoint
        );
    }
}

#[test]
fn everything_else_the_user_wrote_stays() {
    let before = r#"# My models.
model = "work/m" # the default

[endpoints.work]
protocol = "openai_compatible"
base_url = "https://work.example/v1"
key = "file" # kept in a file

[endpoints.gw]
protocol = "openai_compatible"
base_url = "https://old.example/v1"

[[models]]
endpoint = "work"
model = "m"
name = "Work model"
context = 100
max_output = 10
images = false
tools = true
reasoning = "none"
"#;
    let dir = scratch(Some(before));
    let chosen = model("gw", "m");
    let endpoint = gateway(Some(KeySource::Keychain));
    write(
        &dir,
        &Change {
            model: &chosen,
            endpoint: &endpoint,
            entry: None,
        },
    )
    .unwrap();
    let after = fs::read_to_string(dir.join(FILE)).unwrap();
    for kept in [
        "# My models.",
        "key = \"file\" # kept in a file",
        "name = \"Work model\"",
    ] {
        assert!(after.contains(kept), "{after}");
    }
    assert!(!after.contains("old.example"), "{after}");
    let config = load(&dir, None).unwrap().unwrap();
    assert_eq!(config.model, Some(chosen));
    assert_eq!(config.endpoints.len(), 2);
    assert_eq!(
        config.endpoints[&"gw".parse::<EndpointId>().unwrap()],
        endpoint
    );
    assert_eq!(config.models.len(), 1);
}

#[test]
fn a_new_entry_replaces_one_with_the_same_key_only() {
    let before = r#"
[endpoints.local]
protocol = "openai_compatible"
base_url = "http://127.0.0.1:8080/v1"

[[models]]
endpoint = "local"
model = "a"
name = "Old A"
context = 1
max_output = 1
images = false
tools = true
reasoning = "none"

[[models]]
endpoint = "local"
model = "b"
name = "B"
context = 1
max_output = 1
images = false
tools = true
reasoning = "none"
"#;
    let dir = scratch(Some(before));
    let chosen = model("local", "a");
    let endpoint = EndpointConfig {
        protocol: Protocol::OpenAiCompatible,
        base_url: "http://127.0.0.1:8080/v1".to_owned(),
        key: None,
        dialect: Dialect::default(),
        reasoning_summaries: true,
    };
    let entry = NewEntry {
        name: "A".to_owned(),
        context: 32_768,
        max_output: 4096,
    };
    write(
        &dir,
        &Change {
            model: &chosen,
            endpoint: &endpoint,
            entry: Some(&entry),
        },
    )
    .unwrap();
    let config = load(&dir, None).unwrap().unwrap();
    let entries: Vec<_> = config
        .models
        .iter()
        .map(|entry| {
            (
                entry.model.model.as_str(),
                entry.name.as_str(),
                entry.context,
            )
        })
        .collect();
    assert_eq!(entries, [("b", "B", 1), ("a", "A", 32_768)]);
    let added = &config.models[1];
    assert!(added.tools && !added.images);
    assert_eq!(added.prices, None);
    assert_eq!(added.max_output, 4096);
}

#[test]
fn a_file_setup_cannot_edit_is_left_as_it_was() {
    let inline = "models = []\n";
    let broken = "model = \n";
    let invalid = "[endpoints.gw]\nprotocol = \"openai_compatible\"\nbase_url = \"https://a.example\"\nkey = { env = \"\" }\n";
    let table = "endpoints = 3\n";
    let chosen = model("other", "m");
    let endpoint = gateway(None);
    let entry = NewEntry {
        name: "M".to_owned(),
        context: 10,
        max_output: 5,
    };
    for (before, expected) in [
        (inline, "edit"),
        (broken, "parse"),
        (invalid, "invalid"),
        (table, "edit"),
    ] {
        let dir = scratch(Some(before));
        let error = write(
            &dir,
            &Change {
                model: &chosen,
                endpoint: &endpoint,
                entry: Some(&entry),
            },
        )
        .unwrap_err();
        let kind = match error {
            ConfigError::Edit { .. } => "edit",
            ConfigError::Parse { .. } => "parse",
            ConfigError::Invalid { .. } => "invalid",
            other => panic!("{other:?}"),
        };
        assert_eq!(kind, expected, "{before}");
        assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), before);
    }
}

#[test]
fn an_edit_past_the_size_bound_is_refused() {
    let padding = format!(
        "# {}\n",
        "x".repeat(usize::try_from(MAX_BYTES).unwrap() - 10)
    );
    let dir = scratch(Some(&padding));
    let chosen = model("gw", "m");
    let endpoint = gateway(None);
    let error = write(
        &dir,
        &Change {
            model: &chosen,
            endpoint: &endpoint,
            entry: None,
        },
    )
    .unwrap_err();
    assert!(matches!(error, ConfigError::TooLarge { .. }), "{error:?}");
    assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), padding);
}

#[cfg(unix)]
#[test]
fn a_change_keeps_a_private_files_mode_and_a_linked_file_linked() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let dir = scratch(Some("# Mine.\n"));
    fs::set_permissions(dir.join(FILE), fs::Permissions::from_mode(0o600)).unwrap();
    replace(&dir, &dir.join(FILE), "# Changed.\n").unwrap();
    let mode = fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // A configuration kept in a dotfiles repository and linked here.
    let kept = scratch(Some("# Kept.\n"));
    let linked = Scratch::named("edit-linked");
    fs::create_dir_all(&linked).unwrap();
    symlink(kept.join(FILE), linked.join(FILE)).unwrap();
    let chosen = model("gw", "vendor/model");
    let endpoint = gateway(None);
    let change = Change {
        model: &chosen,
        endpoint: &endpoint,
        entry: None,
    };
    write(&linked, &change).unwrap();
    assert!(
        fs::symlink_metadata(linked.join(FILE))
            .unwrap()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(kept.join(FILE))
            .unwrap()
            .contains("gw/vendor/model")
    );
}

#[cfg(unix)]
#[test]
fn a_link_to_a_configuration_not_made_yet_stays_linked_when_saved_and_when_a_save_fails() {
    use std::os::unix::fs::symlink;
    let kept = Scratch::named("edit-dotfiles");
    let linked = Scratch::named("edit-dangling");
    fs::create_dir_all(&linked).unwrap();
    symlink(kept.join(FILE), linked.join(FILE)).unwrap();
    let chosen = model("gw", "vendor/model");
    let endpoint = gateway(None);
    let change = Change {
        model: &chosen,
        endpoint: &endpoint,
        entry: None,
    };

    filesystem::faults::fail_sync_after(0);
    assert!(write(&linked, &change).is_err());
    assert!(
        fs::symlink_metadata(linked.join(FILE))
            .unwrap()
            .is_symlink()
    );
    assert!(
        !kept.join(FILE).exists(),
        "the failed save took its file away"
    );

    write(&linked, &change).unwrap();
    assert!(
        fs::symlink_metadata(linked.join(FILE))
            .unwrap()
            .is_symlink()
    );
    assert!(
        fs::read_to_string(kept.join(FILE))
            .unwrap()
            .contains("gw/vendor/model")
    );
}
