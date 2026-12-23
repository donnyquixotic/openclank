use std::fs;

use openclank_core::frontend::View;
use openclank_core::permissions::ModeChoice;
use openclank_core::record::Effort;
use openclank_tui::settings::{Change, Personal, Screen, UsageShown, Values};
use std::num::NonZeroUsize;

use super::PersonalFile;
use crate::config::FILE;
use crate::fixture::Scratch;

const WRITTEN: &str = r#"# Picked by setup.
model = "openrouter/vendor/model"
effort = "high" # Thinks hard.

[endpoints.openrouter]
protocol = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"

[roles]
# For /plan.
planner = "openrouter/vendor/next" # Cheaper.

[sandbox]
# Off until a build needs it.
network = false # For now.
"#;

/// A configuration directory holding `text` as its file.
fn holding(text: &str) -> (Scratch, PersonalFile) {
    let dir = Scratch::created("panel");
    fs::write(dir.join(FILE), text).unwrap();
    let file = PersonalFile::new(&dir, &dir);
    (dir, file)
}

#[test]
fn the_panel_reads_your_settings_and_their_defaults() {
    let (_dir, file) = holding(WRITTEN);
    assert_eq!(
        file.read().unwrap(),
        Values {
            model: Some("openrouter/vendor/model".parse().unwrap()),
            effort: Some(Effort::High),
            planner: Some("openrouter/vendor/next".parse().unwrap()),
            ..Values::default()
        }
    );
    let empty = Scratch::created("panel");
    assert_eq!(
        PersonalFile::new(&empty, &empty).read().unwrap(),
        Values::default()
    );
}

#[test]
fn each_change_saves_its_key_and_keeps_the_rest_of_the_file_comments_included() {
    let (dir, file) = holding(WRITTEN);
    let next = "openrouter/vendor/next".parse().unwrap();
    for change in [
        Change::Model(next),
        Change::Planner(Some("openrouter/vendor/model".parse().unwrap())),
        Change::Mode(ModeChoice::AutoWithoutSandbox),
        Change::Effort(Some(Effort::Low)),
        Change::Output(View::Verbose),
        Change::Reviewer(Some("openrouter/vendor/model".parse().unwrap())),
        Change::Agents(Some("openrouter/vendor/model".parse().unwrap())),
        Change::Fallback(Some("openrouter/vendor/model".parse().unwrap())),
        Change::Network(true),
        Change::Screen(Screen::Fullscreen),
        Change::Usage(UsageShown::Both),
        Change::MaxAgents(NonZeroUsize::new(3).unwrap()),
    ] {
        file.save(&change).unwrap();
    }
    let text = fs::read_to_string(dir.join(FILE)).unwrap();
    for kept in [
        "# Picked by setup.\nmodel",
        "effort = \"low\" # Thinks hard.",
        "# For /plan.\nplanner = \"openrouter/vendor/model\" # Cheaper.",
        "# Off until a build needs it.\nnetwork = true # For now.",
        "[endpoints.openrouter]",
    ] {
        assert!(text.contains(kept), "{text}");
    }
    for saved in [
        "model = \"openrouter/vendor/next\"",
        "mode = \"auto-no-sandbox\"",
        "effort = \"low\"",
        "output = \"verbose\"",
        "reviewer = \"openrouter/vendor/model\"",
        "\nfallback_model = \"openrouter/vendor/model\"",
        "tui = \"fullscreen\"",
        "usage = \"both\"",
        "max_agents = 3",
    ] {
        assert!(text.contains(saved), "{saved}: {text}");
    }
    let values = file.read().unwrap();
    assert_eq!(values.mode, Some(ModeChoice::AutoWithoutSandbox));
    assert_eq!(values.output, View::Verbose);
    assert!(values.network);
    assert_eq!(values.screen, Screen::Fullscreen);
    assert_eq!(values.usage, UsageShown::Both);
    assert_eq!(values.max_agents.get(), 3);
    assert_eq!(values.fallback, values.agents);
}

#[test]
fn the_older_view_key_is_read_and_saving_output_takes_its_place() {
    let (dir, file) = holding("view = \"minimal\"\n");
    assert_eq!(file.read().unwrap().output, View::Minimal);
    file.save(&Change::Output(View::Verbose)).unwrap();
    let text = fs::read_to_string(dir.join(FILE)).unwrap();
    assert_eq!(text, "output = \"verbose\"\n");
    let (_, both) = holding("view = \"minimal\"\noutput = \"normal\"\n");
    assert_eq!(both.read().unwrap().output, View::Normal, "output wins");
}

#[test]
fn the_model_default_and_a_roles_fallback_remove_their_keys() {
    let (dir, file) = holding(WRITTEN);
    file.save(&Change::Effort(None)).unwrap();
    file.save(&Change::Planner(None)).unwrap();
    let text = fs::read_to_string(dir.join(FILE)).unwrap();
    assert!(!text.contains("effort"), "{text}");
    assert!(!text.contains("planner"), "{text}");
    assert!(
        text.contains("model = \"openrouter/vendor/model\""),
        "{text}"
    );
}

#[test]
fn a_key_edited_outside_the_session_survives_a_change_to_another() {
    let (dir, file) = holding(WRITTEN);
    file.read().unwrap();
    let outside = WRITTEN.replace("effort = \"high\"", "effort = \"max\"");
    fs::write(dir.join(FILE), outside).unwrap();
    file.save(&Change::Output(View::Minimal)).unwrap();
    let values = file.read().unwrap();
    assert_eq!(
        (values.effort, values.output),
        (Some(Effort::Max), View::Minimal)
    );
}

#[test]
fn an_invalid_file_is_reported_and_left_as_it_is() {
    let broken = "model = \"openrouter/vendor/model\"\nview = \n";
    let (dir, file) = holding(broken);
    let error = file.read().unwrap_err();
    assert!(error.contains(FILE), "{error}");
    let error = file.save(&Change::Output(View::Verbose)).unwrap_err();
    assert!(error.contains(FILE), "{error}");
    assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), broken);
}

#[cfg(unix)]
#[test]
fn a_file_that_cant_be_written_is_reported_and_left_as_it_is() {
    use std::os::unix::fs::PermissionsExt as _;
    let (dir, file) = holding(WRITTEN);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    let saved = file.save(&Change::Network(true));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(saved.unwrap_err().contains(FILE));
    assert_eq!(fs::read_to_string(dir.join(FILE)).unwrap(), WRITTEN);
}
