use super::*;
use crate::fixture::{KEY, Scratch};
use crate::keys::KeyError;
use crate::keys::fake::FakeKeychain;
use std::fs;

const CONFIG: &str = r#"
model = "b/unlisted"
[endpoints.a]
protocol = "openai_compatible"
base_url = "https://unused.example"
key = "keychain"
[endpoints.b]
protocol = "anthropic_messages"
base_url = "unsupported://unused"
key = "keychain"
"#;

fn configured(text: &str) -> Scratch {
    let scratch = Scratch::created("recovery-credentials");
    fs::write(scratch.join(config::FILE), text).unwrap();
    scratch
}

#[test]
fn recovery_selects_credentials_without_admitting_the_provider_or_model() {
    let no_keys = CONFIG.replace("key = \"keychain\"", "");
    let no_model = CONFIG.replace("model = \"b/unlisted\"", "");
    let current_a = CONFIG.replace("b/unlisted", "a/unlisted");
    for (text, chosen, reads_key) in [
        (None, None, false),
        (None, Some("b/unlisted"), false),
        (Some(""), None, false),
        (Some(no_model.as_str()), None, false),
        (Some(no_keys.as_str()), None, false),
        (Some("model = 'echo/echo'"), None, false),
        (Some("invalid configuration"), Some("echo/anything"), false),
        (Some(CONFIG), None, true),
        (Some(current_a.as_str()), Some("b/unlisted"), true),
    ] {
        let scratch = Scratch::created("recovery-selection");
        if let Some(text) = text {
            fs::write(scratch.join(config::FILE), text).unwrap();
        }
        let variable = |name: &str| {
            if name == "OCLANK_MODEL" {
                chosen.map(OsString::from)
            } else {
                None
            }
        };
        let mut redactor = Redactor::new();
        load(
            Some(&scratch),
            &variable,
            &FakeKeychain::with("b", KEY),
            &mut redactor,
        )
        .unwrap();
        assert_eq!(
            redactor.finds_credential(KEY),
            reads_key,
            "{text:?}, {chosen:?}"
        );
    }
    load(
        None,
        &|_| None,
        &FakeKeychain::unreachable(),
        &mut Redactor::new(),
    )
    .unwrap();
}

#[test]
fn only_the_selected_endpoints_source_is_read() {
    let text = CONFIG
        .replace("model = \"b/unlisted\"", "model = \"a/unlisted\"")
        .replacen("key = \"keychain\"", "key = { env = \"A_KEY\" }", 1)
        .replace("key = \"keychain\"", "key = { env = \"B_KEY\" }");
    let scratch = configured(&text);
    let variable = |name: &str| match name {
        "OCLANK_MODEL" => Some("b/unlisted".into()),
        "B_KEY" => Some(KEY.into()),
        "A_KEY" => panic!("the configured model's key is superseded by the current selection"),
        _ => None,
    };
    let mut redactor = Redactor::new();
    load(
        Some(&scratch),
        &variable,
        &FakeKeychain::unreachable(),
        &mut redactor,
    )
    .unwrap();
    assert!(redactor.finds_credential(KEY));
}

#[test]
fn missing_selected_keys_and_inaccessible_keychains_keep_their_distinct_errors() {
    let scratch = configured(CONFIG);
    for broken in [false, true] {
        let keychain = if broken {
            FakeKeychain::unreachable()
        } else {
            FakeKeychain::default()
        };
        let error = load(Some(&scratch), &|_| None, &keychain, &mut Redactor::new()).unwrap_err();
        assert!(matches!(
            (broken, error),
            (
                false,
                LaunchError::Connect(ConnectError::Key(KeyError::Missing { .. }))
            ) | (
                true,
                LaunchError::Connect(ConnectError::Key(KeyError::Keychain { .. }))
            )
        ));
    }
}

#[test]
fn rejected_spellings_are_withheld_before_error_propagation() {
    let scratch = configured(CONFIG);
    let mut redactor = Redactor::new();
    let keychain = FakeKeychain::with("b", &format!("\t{KEY}"));
    let error = load(Some(&scratch), &|_| None, &keychain, &mut redactor).unwrap_err();
    assert!(matches!(
        error,
        LaunchError::Connect(ConnectError::Key(KeyError::Unusable { .. }))
    ));
    assert!(redactor.finds_credential(KEY));
    assert!(!redactor.screen_line(&error.to_string()).contains(KEY));
    let keychain = FakeKeychain::with("b", "[REDACTED:credential]");
    let mut redactor = Redactor::new();
    assert!(load(Some(&scratch), &|_| None, &keychain, &mut redactor).is_err());
    assert_eq!(
        redactor.screen_line("[REDACTED:credential]"),
        format!("{}\n", oclank_core::redact::WITHHELD_MESSAGE)
    );
}

#[test]
fn configuration_and_variable_failures_are_not_ignored_by_record_recovery() {
    for text in ["invalid configuration", "model = 'missing/model'"] {
        let scratch = configured(text);
        assert!(matches!(
            load(
                Some(&scratch),
                &|_| None,
                &FakeKeychain::unreachable(),
                &mut Redactor::new()
            ),
            Err(LaunchError::Config(_))
        ));
    }
    let scratch = Scratch::created("unreadable-recovery-config");
    fs::create_dir(scratch.join(config::FILE)).unwrap();
    assert!(matches!(
        load(
            Some(&scratch),
            &|_| None,
            &FakeKeychain::unreachable(),
            &mut Redactor::new()
        ),
        Err(LaunchError::Config(config::ConfigError::Read { .. }))
    ));
    assert!(matches!(
        load(
            None,
            &|_| Some("invalid".into()),
            &FakeKeychain::unreachable(),
            &mut Redactor::new()
        ),
        Err(LaunchError::Config(config::ConfigError::ModelVariable(_)))
    ));
}

#[test]
fn non_text_model_variables_are_refused_before_configuration_or_key_reads() {
    #[cfg(unix)]
    let value = {
        use std::os::unix::ffi::OsStringExt as _;
        OsString::from_vec(vec![0xff])
    };
    #[cfg(windows)]
    let value = {
        use std::os::windows::ffi::OsStringExt as _;
        OsString::from_wide(&[0xd800])
    };
    assert!(matches!(
        load(
            None,
            &|_| Some(value.clone()),
            &FakeKeychain::unreachable(),
            &mut Redactor::new()
        ),
        Err(LaunchError::Config(
            config::ConfigError::ModelVariableNotText
        ))
    ));
}
