use std::cell::RefCell;
use std::collections::VecDeque;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use oclank_core::record::SessionId;

use super::*;
use crate::keys::fake::FakeKeychain;

/// A key the redactor knows as a value; it matches no credential pattern.
const KEY: &str = "fixture-key-0123456789";

/// A conversation from a script: its answers in order, and everything said
/// and asked, kept.
#[derive(Default)]
struct Script {
    answers: VecDeque<String>,
    said: Vec<String>,
    asked: Vec<String>,
    secret: Vec<String>,
}

impl Script {
    fn new(answers: &[&str]) -> Self {
        Self {
            answers: answers.iter().map(|&answer| answer.to_owned()).collect(),
            ..Self::default()
        }
    }

    fn transcript(&self) -> String {
        [&self.said, &self.asked, &self.secret]
            .into_iter()
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Console for Script {
    fn say(&mut self, line: &str) -> io::Result<()> {
        let text = line
            .strip_suffix('\n')
            .unwrap_or_else(|| panic!("no line feed: {line:?}"));
        self.said.push(text.to_owned());
        Ok(())
    }

    fn ask(&mut self, prompt: &str) -> io::Result<Option<String>> {
        self.asked.push(prompt.to_owned());
        Ok(self.answers.pop_front())
    }

    fn ask_secret(&mut self, line: &str) -> io::Result<Option<String>> {
        assert!(line.ends_with('\n'), "{line:?}");
        self.secret.push(line.to_owned());
        Ok(self.answers.pop_front())
    }
}

/// What a run of setup left behind.
struct Run {
    result: Result<(), SetupError>,
    script: Script,
    dir: PathBuf,
    /// Each model tried, and whether its connection withheld the key.
    tried: Vec<(String, bool)>,
    /// Setup's own redactor, as it was when setup was done.
    redactor: Redactor,
}

impl Run {
    /// Whether setup's redactor withholds `value`.
    fn withholds(&self, value: &str) -> bool {
        self.redactor.redact(value) != value
    }
}

impl Run {
    fn config(&self) -> Config {
        config::load(&self.dir, None).unwrap().unwrap()
    }

    fn file(&self) -> String {
        fs::read_to_string(self.dir.join(config::FILE)).unwrap()
    }
}

fn scratch() -> PathBuf {
    env::temp_dir().join(format!("oclank-setup-{}", SessionId::generate()))
}

/// Runs setup on `answers` in `dir`, with `keychain`, the variable `MY_KEY`
/// set to the fixture key, and a probe that comes out as `probe`.
fn run_in(
    dir: PathBuf,
    answers: &[&str],
    keychain: &FakeKeychain,
    probe: &Result<(), String>,
) -> Run {
    run_hooked(dir, answers, keychain, &|_| probe.clone())
}

/// As [`run_in`], with `during` run as the probe, given the configuration
/// directory, so that a test can change it between the try and the save.
fn run_hooked(
    dir: PathBuf,
    answers: &[&str],
    keychain: &FakeKeychain,
    during: &dyn Fn(&Path) -> Result<(), String>,
) -> Run {
    let catalog = Catalog::seed().unwrap();
    let mut script = Script::new(answers);
    let variable = |name: &str| match name {
        "MY_KEY" => Some(OsString::from(KEY)),
        "BAD" => Some(OsString::from(" none: \n")),
        _ => None,
    };
    let tried = RefCell::new(Vec::new());
    let probe_fn = |model: &ModelRef, connection: &Connection| {
        let withheld = connection.redactor.redact(KEY) != KEY;
        tried.borrow_mut().push((connect::name(model), withheld));
        during(&dir)
    };
    let mut context = Context {
        console: &mut script,
        catalog: &catalog,
        dir: &dir,
        keychain,
        variable: &variable,
        probe: &probe_fn,
        redactor: Redactor::new(),
    };
    let result = run(&mut context);
    let Context { redactor, .. } = context;
    Run {
        result,
        script,
        dir,
        tried: tried.into_inner(),
        redactor,
    }
}

fn run_with(answers: &[&str], keychain: &FakeKeychain) -> Run {
    run_in(scratch(), answers, keychain, &Ok(()))
}

fn id(name: &str) -> EndpointId {
    EndpointId(name.to_owned())
}

#[test]
fn a_pasted_key_goes_to_the_keychain_and_the_recommended_model_is_the_default() {
    let keychain = FakeKeychain::default();
    let run = run_with(&["", KEY, ""], &keychain);
    run.result.as_ref().unwrap();
    let config = run.config();
    let model = config.model.clone().unwrap();
    assert_eq!(
        connect::name(&model),
        "openrouter/anthropic/claude-sonnet-5.5"
    );
    let endpoint = &config.endpoints[&id("openrouter")];
    assert_eq!(endpoint.key, Some(KeySource::Keychain));
    assert_eq!(endpoint.base_url, "https://openrouter.ai/api/v1");
    assert_eq!(keychain.held("openrouter").as_deref(), Some(KEY));
    assert_eq!(
        run.tried,
        [("openrouter/anthropic/claude-sonnet-5.5".to_owned(), true)]
    );
    assert!(!run.file().contains(KEY));
    assert!(!run.script.transcript().contains(KEY));
    assert!(
        run.script
            .said
            .iter()
            .any(|line| line == "The key is in the keychain.")
    );
    assert_eq!(run.script.secret.len(), 1);
    assert!(run.withholds(KEY));
}

#[test]
fn a_variable_is_named_and_its_key_read_but_not_stored() {
    let keychain = FakeKeychain::default();
    let run = run_with(&["1", "$MY_KEY", "2"], &keychain);
    run.result.as_ref().unwrap();
    let config = run.config();
    assert_eq!(
        config.endpoints[&id("openrouter")].key,
        Some(KeySource::Env("MY_KEY".to_owned()))
    );
    assert_eq!(
        connect::name(&config.model.unwrap()),
        "openrouter/anthropic/claude-opus-5.5"
    );
    assert_eq!(keychain.held("openrouter"), None);
    assert!(run.tried[0].1, "the variable's key reached the redactor");
    assert!(run.withholds(KEY));
}

#[test]
fn an_unset_variable_or_an_unusable_key_is_asked_again() {
    let keychain = FakeKeychain::default();
    // OPENROUTER_API_KEY, the suggestion, is not set here.
    let run = run_with(&["1", "", "$NOT_SET", "tiny-k", KEY, ""], &keychain);
    run.result.as_ref().unwrap();
    let said = run.script.said.join("\n");
    assert!(said.contains("has no key in $OPENROUTER_API_KEY"), "{said}");
    assert!(said.contains("has no key in $NOT_SET"), "{said}");
    assert!(
        said.contains("That key cannot be used: it is shorter than 8 bytes"),
        "{said}"
    );
    assert!(!said.contains("tiny-k"));
    assert_eq!(keychain.held("openrouter").as_deref(), Some(KEY));
}

#[test]
fn a_keychain_that_cannot_take_the_key_leaves_it_in_a_private_file() {
    for keychain in [FakeKeychain::unreachable(), FakeKeychain::forgetful()] {
        let run = run_with(&["1", KEY, ""], &keychain);
        run.result.as_ref().unwrap();
        let config = run.config();
        assert_eq!(
            config.endpoints[&id("openrouter")].key,
            Some(KeySource::File)
        );
        let file = run.dir.join("keys").join("openrouter");
        assert_eq!(fs::read_to_string(&file).unwrap(), format!("{KEY}\n"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let dir_mode = fs::metadata(file.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }
        let said = run.script.said.join("\n");
        assert!(
            said.contains("The keychain could not take the key"),
            "{said}"
        );
        assert!(!said.contains(KEY));
        // What the file holds reads back as the key the endpoint uses.
        let store = KeyStore::new(&keychain, &run.dir, &|_| None);
        assert!(store.read(&id("openrouter"), &KeySource::File).is_ok());
    }
}

#[test]
fn a_local_server_takes_a_model_by_name_unmetered_and_no_key() {
    let keychain = FakeKeychain::default();
    let run = run_with(&["3", "", "", "", "qwen3-coder"], &keychain);
    run.result.as_ref().unwrap();
    let config = run.config();
    let endpoint = &config.endpoints[&id("local")];
    assert!(endpoint.allow_local);
    assert_eq!(endpoint.key, None);
    assert_eq!(endpoint.base_url, "http://127.0.0.1:8080/v1");
    let entry = &config.models[0];
    assert_eq!(connect::name(&entry.model), "local/qwen3-coder");
    assert!(entry.unmetered);
    assert_eq!(
        (entry.context, entry.max_output),
        (NEW_CONTEXT, NEW_MAX_OUTPUT)
    );
    assert_eq!(run.tried, [("local/qwen3-coder".to_owned(), false)]);
}

#[test]
fn another_endpoint_is_named_and_its_url_checked() {
    let keychain = FakeKeychain::default();
    let run = run_with(
        &[
            "4",
            "Corp/LLM",
            "echo",
            "corp",
            "",
            "http://llm.corp.example/v1",
            "https://llm.corp.example/v1",
            "",
            KEY,
            "corp-model",
        ],
        &keychain,
    );
    run.result.as_ref().unwrap();
    let config = run.config();
    let endpoint = &config.endpoints[&id("corp")];
    assert_eq!(endpoint.base_url, "https://llm.corp.example/v1");
    assert!(!endpoint.allow_local);
    assert_eq!(keychain.held("corp").as_deref(), Some(KEY));
    let said = run.script.said.join("\n");
    assert!(said.contains("That URL cannot be used"), "{said}");
    assert!(said.contains("This endpoint needs a key."), "{said}");
    assert_eq!(
        run.script
            .said
            .iter()
            .filter(|line| line.starts_with("Use up to 32"))
            .count(),
        2
    );
}

#[test]
fn numbers_out_of_range_are_asked_again() {
    let run = run_with(
        &["9", "x", "0", "2", KEY, "7", "3"],
        &FakeKeychain::default(),
    );
    run.result.as_ref().unwrap();
    let said = run.script.said.join("\n");
    assert_eq!(said.matches("Answer with a number from 1 to 4.").count(), 3);
    assert_eq!(said.matches("Answer with a number from 1 to 3.").count(), 1);
    assert_eq!(
        connect::name(&run.config().model.unwrap()),
        "openai/gpt-6-luna"
    );
}

#[test]
fn a_failed_try_saves_nothing_unless_the_user_says_so() {
    let keychain = FakeKeychain::default();
    let failed = run_in(
        scratch(),
        &["1", KEY, "", "n"],
        &keychain,
        &Err("the endpoint answered 401".to_owned()),
    );
    assert!(matches!(failed.result, Err(SetupError::NotSaved)));
    // What setup reports of the failure is screened with the key.
    assert!(failed.withholds(KEY));
    assert!(!failed.dir.join(config::FILE).exists());
    assert_eq!(keychain.held("openrouter"), None);
    assert!(
        failed
            .script
            .said
            .iter()
            .any(|line| line == "It did not answer: the endpoint answered 401")
    );
    let saved = run_in(
        scratch(),
        &["1", KEY, "", "y"],
        &keychain,
        &Err("the endpoint answered 401".to_owned()),
    );
    saved.result.as_ref().unwrap();
    assert_eq!(keychain.held("openrouter").as_deref(), Some(KEY));
}

#[test]
fn the_input_ending_saves_nothing() {
    for answers in [&[][..], &["1"], &["1", KEY]] {
        let keychain = FakeKeychain::default();
        let run = run_with(answers, &keychain);
        assert!(matches!(run.result, Err(SetupError::Ended)), "{answers:?}");
        assert!(!run.dir.join(config::FILE).exists());
        assert_eq!(keychain.held("openrouter"), None);
        assert_eq!(run.tried.len(), 0);
    }
}

#[test]
fn a_rerun_keeps_what_else_the_file_holds() {
    let dir = scratch();
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(config::FILE),
        "# Mine.\n[endpoints.work]\nprotocol = \"openai_compatible\"\nbase_url = \"https://work.example/v1\"\n",
    )
    .unwrap();
    let run = run_in(
        dir,
        &["2", "$MY_KEY", ""],
        &FakeKeychain::default(),
        &Ok(()),
    );
    run.result.as_ref().unwrap();
    assert!(
        run.file().contains("# Mine.\n[endpoints.work]"),
        "{}",
        run.file()
    );
    let config = run.config();
    assert_eq!(config.endpoints.len(), 2);
    assert_eq!(connect::name(&config.model.unwrap()), "openai/gpt-6.1-sol");
}

#[test]
fn a_file_setup_cannot_change_stops_it_before_the_try() {
    let dir = scratch();
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(config::FILE), "endpoints = 3\n").unwrap();
    let keychain = FakeKeychain::default();
    let run = run_in(dir, &["1", KEY, ""], &keychain, &Ok(()));
    assert!(matches!(
        run.result,
        Err(SetupError::Config(ConfigError::Edit { .. }))
    ));
    assert_eq!(run.tried.len(), 0);
    assert_eq!(keychain.held("openrouter"), None);
    assert_eq!(run.file(), "endpoints = 3\n");
}

#[test]
fn a_refused_paste_is_withheld_from_what_follows() {
    let refused = "fixture key 0123456789";
    let run = run_with(&["1", refused], &FakeKeychain::default());
    assert!(matches!(run.result, Err(SetupError::Ended)));
    assert!(run.withholds(refused));
    assert!(!run.script.transcript().contains(refused));
}

#[test]
fn a_pasted_key_is_taken_as_typed_but_for_its_line_ending() {
    let keychain = FakeKeychain::default();
    let run = run_with(
        &["1", &format!(" {KEY}"), &format!("{KEY} \t"), ""],
        &keychain,
    );
    run.result.as_ref().unwrap();
    let said = run.script.said.join("\n");
    assert!(
        said.contains("That key cannot be used: it holds a character other than"),
        "{said}"
    );
    assert_eq!(keychain.held("openrouter").as_deref(), Some(KEY));
    assert!(run.withholds(&format!(" {KEY}")));
}

#[test]
fn a_configuration_that_cannot_be_written_puts_the_earlier_key_back() {
    let old = "old-key-0123456789";
    for keychain in [
        FakeKeychain::with("openrouter", old),
        FakeKeychain::default(),
    ] {
        let before = keychain.held("openrouter");
        // Between the try and the save, the file becomes unwritable.
        let run = run_hooked(scratch(), &["1", KEY, ""], &keychain, &|dir| {
            fs::create_dir_all(dir.join(config::FILE)).unwrap();
            Ok(())
        });
        assert!(
            matches!(
                run.result,
                Err(SetupError::Config(ConfigError::Read { .. }))
            ),
            "{:?}",
            run.result
        );
        assert_eq!(keychain.held("openrouter"), before);
        assert!(run.withholds(KEY));
        assert!(
            !run.script
                .said
                .iter()
                .any(|line| line.contains("The key is in"))
        );
    }
}

#[test]
fn a_key_file_that_cannot_stay_is_removed_when_the_configuration_fails() {
    let keychain = FakeKeychain::unreachable();
    let run = run_hooked(scratch(), &["1", KEY, ""], &keychain, &|dir| {
        fs::create_dir_all(dir.join(config::FILE)).unwrap();
        Ok(())
    });
    assert!(run.result.is_err());
    assert!(!run.dir.join("keys").join("openrouter").exists());
}

#[test]
fn another_setup_holding_the_lock_stops_this_one_before_it_saves() {
    let dir = scratch();
    let held = config::lock(&dir).unwrap();
    let keychain = FakeKeychain::default();
    let run = run_in(dir, &["1", KEY, ""], &keychain, &Ok(()));
    assert!(matches!(
        run.result,
        Err(SetupError::Config(ConfigError::Busy { .. }))
    ));
    assert_eq!(keychain.held("openrouter"), None);
    assert!(!run.dir.join(config::FILE).exists());
    drop(held);
}

#[test]
fn what_the_keychain_gave_back_instead_is_withheld_from_the_report() {
    let other = "keychain";
    let keychain = FakeKeychain::tampering("openrouter", None, other);
    let run = run_with(&["1", KEY, ""], &keychain);
    run.result.as_ref().unwrap();
    assert!(run.withholds(other));
    let said = run.script.said.join("\n");
    assert!(said.contains("could not take the key"), "{said}");
    assert!(!said.contains(other), "{said}");
}

#[test]
fn saving_leaves_no_staged_file_and_another_writers_untouched() {
    let dir = scratch();
    fs::create_dir_all(&dir).unwrap();
    let foreign = dir.join("config.toml.1-0.new");
    fs::write(&foreign, "theirs").unwrap();
    let run = run_in(dir, &["1", KEY, ""], &FakeKeychain::unreachable(), &Ok(()));
    run.result.as_ref().unwrap();
    assert_eq!(fs::read_to_string(&foreign).unwrap(), "theirs");
    for place in [run.dir.clone(), run.dir.join("keys")] {
        let staged = fs::read_dir(&place)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| {
                Path::new(name)
                    .extension()
                    .is_some_and(|extension| extension == "new")
                    && name != "config.toml.1-0.new"
            })
            .count();
        assert_eq!(staged, 0, "{}", place.display());
    }
}

#[test]
fn a_secret_prompt_is_screened_with_its_line_ending() {
    // Eight bytes as read; both trimmed spellings are too short to hold.
    let run = run_with(&["3", "", "$BAD", "", "small"], &FakeKeychain::default());
    run.result.as_ref().unwrap();
    assert!(run.withholds(" none: \n"));
    let retry = &run.script.secret[1];
    assert!(!retry.contains(" none: \n"), "{retry:?}");
    assert!(retry.ends_with('\n'), "{retry:?}");
}

#[test]
fn a_key_file_save_that_fails_after_its_rename_saves_nothing() {
    let dir = scratch();
    let keys = dir.join("keys");
    fs::create_dir_all(&keys).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&keys, fs::Permissions::from_mode(0o700)).unwrap();
    }
    crate::store::faults::fail_sync_after(0);
    let run = run_in(dir, &["1", KEY, ""], &FakeKeychain::unreachable(), &Ok(()));
    assert!(
        matches!(run.result, Err(SetupError::Key(KeyError::File { .. }))),
        "{:?}",
        run.result
    );
    assert!(!keys.join("openrouter").exists());
    assert!(!run.dir.join(config::FILE).exists());
}

#[test]
fn a_configuration_write_that_fails_after_its_rename_leaves_both_as_they_were() {
    let before = "# Mine.\n";
    let old = "old-key-0123456789";
    // The keychain takes the key without a sync; the configuration's is the
    // first. With the key in a file, its sync comes first.
    for (keychain, syncs_before) in [
        (FakeKeychain::with("openrouter", old), 0),
        (FakeKeychain::unreachable(), 1),
    ] {
        let dir = scratch();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(config::FILE), before).unwrap();
        crate::store::faults::fail_sync_after(syncs_before);
        let run = run_in(dir, &["1", KEY, ""], &keychain, &Ok(()));
        assert!(
            matches!(
                run.result,
                Err(SetupError::Config(ConfigError::Write { .. }))
            ),
            "{:?}",
            run.result
        );
        assert_eq!(run.file(), before);
        if syncs_before == 0 {
            assert_eq!(keychain.held("openrouter").as_deref(), Some(old));
        } else {
            assert!(!run.dir.join("keys").join("openrouter").exists());
        }
    }
}
