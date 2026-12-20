//! `openclank setup`: picks an endpoint and a model on it, takes the
//! endpoint's key or the name of the variable that holds it, tries the model
//! with a short request, and only then saves the key and writes the
//! configuration. Nothing is chosen for the user; the catalog marks one
//! model per endpoint as recommended. Run again, it changes only the
//! endpoint and the model it sets up.

mod commit;
mod console;
mod probe;

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::ExitCode;

use openclank_core::provider::{
    ENDPOINT_ID_RULE, EndpointId, MAX_MODEL_ID_BYTES, ModelId, ModelRef,
};
use openclank_core::redact::{RedactError, Redactor};
use openclank_core::session::Roles;
use openclank_providers::catalog::{Catalog, CatalogEntry, KeyNeed, Preset};

use crate::config::{
    self, BUILT_IN, Change, Config, ConfigError, EndpointConfig, KeySource, NewEntry,
    check_endpoint,
};
use crate::connect::{self, ConnectError, Connection};
use crate::keys::{self, Kept, Key, KeyError, KeyStore, Keychain};
use crate::models::{self, LoadError};
use crate::servers;
use crate::{paths, report};
use openclank_core::tools::mcp::{CONTEXT7_KEY, CONTEXT7_OFFER};
use probe::Answer;

pub(crate) use console::{Console, Terminal};

/// Why setup stopped. No message carries a key.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SetupError {
    #[error("the input ended; nothing was saved")]
    Ended,
    #[error("the terminal: {0}")]
    Terminal(#[from] io::Error),
    #[error("no configuration directory: set OPENCLANK_CONFIG_DIR")]
    NoConfigDir,
    #[error(transparent)]
    Catalog(#[from] LoadError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    Key(#[from] KeyError),
    #[error("the key cannot be redacted: {0}")]
    Redact(#[from] RedactError),
    #[error("nothing was saved")]
    NotSaved,
    #[error("{config}; and the endpoint's earlier key could not be put back: {key}")]
    Restore {
        config: Box<ConfigError>,
        key: Box<KeyError>,
    },
}

/// The models the server at a base URL lists, asked with a key; `None`
/// when it can't say.
pub(crate) type Served = dyn Fn(&str, Option<&Key>) -> Option<Vec<String>>;

/// What setup works with, so that tests can stand in for the terminal,
/// the keychain, the environment and the network.
pub(crate) struct Context<'a> {
    pub(crate) console: &'a mut dyn Console,
    pub(crate) catalog: &'a Catalog,
    /// The configuration directory.
    pub(crate) dir: &'a Path,
    pub(crate) keychain: &'a dyn Keychain,
    pub(crate) variable: &'a dyn Fn(&str) -> Option<OsString>,
    /// Tries the model: how it answered, or the redacted failure when it
    /// does not.
    pub(crate) probe: &'a dyn Fn(&ModelRef, &Connection) -> Result<Answer, String>,
    pub(crate) served: &'a Served,
    /// Holds the key from the moment it is accepted, and redacts
    /// everything setup shows after.
    pub(crate) redactor: Redactor,
}

impl<'a> Context<'a> {
    /// The key store over this setup's keychain, directory and variables.
    fn keys(&self) -> KeyStore<'a> {
        KeyStore::new(self.keychain, self.dir, self.variable)
    }
}

impl Context<'_> {
    /// Shows `text` as a line, redacted.
    fn say(&mut self, text: &str) -> io::Result<()> {
        let line = format!("{}\n", self.redactor.redact(text));
        self.console.say(&line)
    }

    /// The answer to `prompt`, shown redacted; the input ending is an
    /// error.
    fn ask(&mut self, prompt: &str) -> Result<String, SetupError> {
        let shown = self.redactor.redact(prompt).into_owned();
        self.console.ask(&shown)?.ok_or(SetupError::Ended)
    }

    /// As [`Context::ask`], for an answer that may be a key, which the
    /// console does not echo.
    fn ask_secret(&mut self, prompt: &str) -> Result<String, SetupError> {
        let shown = self.redactor.redact(prompt).into_owned();
        let answer = self.console.ask_secret(&shown)?.ok_or(SetupError::Ended)?;
        self.console.say("\n")?;
        Ok(answer)
    }
}

/// How the endpoint's key is given.
enum KeyAnswer {
    Pasted(Key),
    Variable(String),
    None,
}

/// Runs setup on the terminal and returns its exit code.
pub(crate) fn main(then: Then) -> ExitCode {
    let (done, redactor) = on(&mut Terminal, Redactor::new(), |cx| {
        set_up(cx)?;
        if then == Then::Exit {
            cx.say(
                "`openclank` in a repository opens a session there; `openclank doctor` checks the setup.",
            )?;
        }
        Ok(())
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => failed(&error, &redactor),
    }
}

/// Sets up one endpoint and model between two sessions, asking on
/// `console`, with every key read joining `redactor`, and returns the model
/// set up.
///
/// # Errors
///
/// As [`run`], and when the catalog or the configuration directory can't
/// be found.
pub(crate) fn in_session(
    console: &mut dyn Console,
    redactor: &mut Redactor,
) -> Result<ModelRef, SetupError> {
    let (done, read) = on(console, std::mem::take(redactor), run);
    *redactor = read;
    done
}

/// Does `act` with `console`, the keychain, the environment and the
/// network, redacting with `redactor`, which it returns holding every key
/// read.
fn on<T>(
    console: &mut dyn Console,
    redactor: Redactor,
    act: impl FnOnce(&mut Context<'_>) -> Result<T, SetupError>,
) -> (Result<T, SetupError>, Redactor) {
    let catalog = match models::load(paths::data_dir().as_deref(), Vec::new()) {
        Ok(catalog) => catalog,
        Err(error) => return (Err(error.into()), redactor),
    };
    let Some(dir) = paths::config_dir() else {
        return (Err(SetupError::NoConfigDir), redactor);
    };
    let keychain = keys::os_keychain();
    let variable = |name: &str| env::var_os(name);
    let mut context = Context {
        console,
        catalog: &catalog,
        dir: &dir,
        keychain: keychain.as_ref(),
        variable: &variable,
        probe: &probe::probe,
        served: &probe::served,
        redactor,
    };
    let done = act(&mut context);
    (done, context.redactor)
}

/// What follows setup once it has saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Then {
    /// `openclank setup`: it ends, and says how to go on.
    Exit,
    /// The first `openclank`: the session it set up opens next.
    OpenSession,
}

/// Reports `error`, redacted by `redactor`, and returns the exit code. It
/// is best effort, since stderr may be closed.
fn failed(error: &SetupError, redactor: &Redactor) -> ExitCode {
    report::failure(&format_args!("setup: {error}"), redactor);
    ExitCode::FAILURE
}

/// Sets up one endpoint and model, then, when setup started with no
/// configuration file, offers Context7; `openclank mcp context7` adds it
/// after.
///
/// # Errors
///
/// As [`run`] and [`offer_context7`].
pub(crate) fn set_up(cx: &mut Context<'_>) -> Result<(), SetupError> {
    let first = !cx.dir.join(config::FILE).exists();
    run(cx)?;
    if first {
        offer_context7(cx)?;
    }
    Ok(())
}

/// Sets up one endpoint and model, and returns the model.
///
/// # Errors
///
/// Returns [`SetupError`] when the input ends, the configuration cannot
/// take the change, the model cannot be used, the user declines to save
/// after a failed try, or the key or the configuration cannot be saved.
pub(crate) fn run(cx: &mut Context<'_>) -> Result<ModelRef, SetupError> {
    cx.say(
        "OpenClank setup. Pick an endpoint and a model; nothing is chosen for you, and one model per endpoint is marked as recommended.",
    )?;
    let preset = choose_preset(cx)?;
    let id = endpoint_id(cx, preset)?;
    let base_url = base_url(cx, preset, &id)?;
    let answer = key(cx, preset, &id)?;
    let served = if preset.confirm_base_url {
        served_models(cx, &base_url, &id, &answer)
    } else {
        Vec::new()
    };
    let (model, entry) = choose_model(cx, preset, &id, &served)?;
    let mut endpoint = EndpointConfig {
        protocol: preset.protocol,
        base_url,
        key: None,
        dialect: preset.dialect,
        reasoning_summaries: true,
    };
    endpoint.key = match &answer {
        KeyAnswer::Pasted(_) => Some(KeySource::Keychain),
        KeyAnswer::Variable(name) => Some(KeySource::Env(name.clone())),
        KeyAnswer::None => None,
    };
    let change = Change {
        model: &model,
        endpoint: &endpoint,
        entry: entry.as_ref(),
    };
    // Whatever stops the file taking the change stops setup before the try.
    config::edited(cx.dir, &change)?;
    try_model(cx, &model, &endpoint, entry.as_ref(), &answer)?;
    let committed = commit::commit(cx, &id, answer, &model, endpoint, entry.as_ref())?;
    // Said only once everything is saved, so that a failure to say it
    // cannot leave a key saved behind a configuration that was not.
    if let Some(saved) = committed.key {
        cx.say(&match saved {
            Kept::Keychain => "The key is in the keychain.".to_owned(),
            Kept::File(error) => format!(
                "The keychain could not take the key ({error}); it is in {}, readable by you alone.",
                cx.keys().file(&id).display()
            ),
        })?;
    }
    cx.say(&format!("Saved {}.", committed.path.display()))?;
    Ok(model)
}

/// Asks once whether to add Context7, yes by default; nothing reaches
/// Context7 unless you say yes. Input that ends is a no, and a failure to
/// add it is said; setup succeeds either way.
pub(crate) fn offer_context7(cx: &mut Context<'_>) -> Result<(), SetupError> {
    // Setup has saved by now, so input that ends here declines.
    let answer = match ask(cx, &format!("{CONTEXT7_OFFER} [Y/n]: ")) {
        Ok(answer) => answer.to_ascii_lowercase(),
        Err(SetupError::Ended) => return Ok(()),
        Err(error) => return Err(error),
    };
    if !matches!(answer.as_str(), "" | "y" | "yes") {
        return Ok(());
    }
    let keyed = (cx.variable)(CONTEXT7_KEY).is_some();
    let said = match servers::add_context7(cx.dir, keyed) {
        Ok(said) => said,
        Err(error) => format!("Context7 wasn't added: {error}"),
    };
    Ok(cx.say(&said)?)
}

/// The answer to `prompt`, trimmed; the input ending is an error.
fn ask(cx: &mut Context<'_>, prompt: &str) -> Result<String, SetupError> {
    Ok(cx.ask(prompt)?.trim().to_owned())
}

/// The number of an item in a list of `count`, `default` on an empty
/// answer, asked until it is one.
fn pick(
    cx: &mut Context<'_>,
    prompt: &str,
    count: usize,
    default: usize,
) -> Result<usize, SetupError> {
    loop {
        let answer = ask(cx, prompt)?;
        if answer.is_empty() {
            return Ok(default);
        }
        match answer.parse::<usize>() {
            Ok(number) if (1..=count).contains(&number) => return Ok(number - 1),
            _ => cx.say(&format!("Answer with a number from 1 to {count}."))?,
        }
    }
}

fn choose_preset<'c>(cx: &mut Context<'c>) -> Result<&'c Preset, SetupError> {
    let presets = cx.catalog.presets();
    cx.say("Endpoints:")?;
    for (number, preset) in presets.iter().enumerate() {
        cx.say(&format!("  {}. {}", number + 1, preset.name))?;
    }
    let prompt = format!("Endpoint [1-{}, default 1]: ", presets.len());
    let index = pick(cx, &prompt, presets.len(), 0)?;
    Ok(&presets[index])
}

/// The preset's own identifier, or, for an endpoint without a base URL of
/// its own, a name the user gives it.
fn endpoint_id(cx: &mut Context<'_>, preset: &Preset) -> Result<EndpointId, SetupError> {
    if preset.base_url.is_some() {
        return Ok(preset.id.clone());
    }
    loop {
        let prompt = format!("Name for this endpoint [{}]: ", preset.id);
        let answer = ask(cx, &prompt)?;
        let name = if answer.is_empty() {
            preset.id.to_string()
        } else {
            answer
        };
        if let Ok(id) = EndpointId::try_from(name)
            && id.as_str() != BUILT_IN
        {
            return Ok(id);
        }
        cx.say(&format!("Use {ENDPOINT_ID_RULE}; `{BUILT_IN}` is taken."))?;
    }
}

/// The preset's base URL, or the user's, asked until the adapter can use
/// it.
fn base_url(cx: &mut Context<'_>, preset: &Preset, id: &EndpointId) -> Result<String, SetupError> {
    loop {
        let prompt = match &preset.base_url {
            Some(url) if preset.confirm_base_url => format!("Base URL [{url}]: "),
            Some(url) => return Ok(url.clone()),
            None => "Base URL, such as https://llm.example.com/v1: ".to_owned(),
        };
        let answer = ask(cx, &prompt)?;
        let url = match (&preset.base_url, answer.is_empty()) {
            (Some(url), true) => url.clone(),
            (None, true) => continue,
            (_, false) => answer,
        };
        match check_endpoint(id, preset.protocol, &url) {
            Ok(()) => return Ok(url),
            Err(error) => cx.say(&format!("That URL cannot be used: {error}."))?,
        }
    }
}

/// The key, pasted or named by its variable, asked until it can be used.
fn key(cx: &mut Context<'_>, preset: &Preset, id: &EndpointId) -> Result<KeyAnswer, SetupError> {
    let suggested = preset.key_env.as_deref();
    let prompt = match (preset.key, suggested) {
        (KeyNeed::Required, Some(name)) => {
            format!("Key, or $NAME of the variable that holds it [${name}]: ")
        }
        (KeyNeed::Required, None) => "Key, or $NAME of the variable that holds it: ".to_owned(),
        (KeyNeed::Optional, _) => {
            "Key, $NAME of the variable that holds it, or nothing for none: ".to_owned()
        }
    };
    loop {
        // A key is taken as typed, only its line ending gone: an answer of
        // whitespace is a value to refuse, not an empty one.
        let raw = cx.ask_secret(&prompt)?;
        let variable = if let Some(name) = raw.strip_prefix('$') {
            name.trim().to_owned()
        } else if raw.is_empty() {
            match (preset.key, suggested) {
                (KeyNeed::Optional, _) => return Ok(KeyAnswer::None),
                (KeyNeed::Required, Some(name)) => name.to_owned(),
                (KeyNeed::Required, None) => {
                    cx.say("This endpoint needs a key.")?;
                    continue;
                }
            }
        } else {
            match Key::new(raw) {
                Ok(key) => {
                    key.register(&mut cx.redactor)?;
                    return Ok(KeyAnswer::Pasted(key));
                }
                Err(problem) => {
                    cx.say(&format!("That key cannot be used: {problem}."))?;
                    continue;
                }
            }
        };
        let store = cx.keys();
        match store.read(id, &KeySource::Env(variable.clone())) {
            Ok(key) => {
                key.register(&mut cx.redactor)?;
                return Ok(KeyAnswer::Variable(variable));
            }
            Err(error) => cx.say(&format!("{error}."))?,
        }
    }
}

/// The models the server at `base_url` lists, asked with the key `answer`
/// gives for `id`; none when it lists none it can say.
fn served_models(
    cx: &Context<'_>,
    base_url: &str,
    id: &EndpointId,
    answer: &KeyAnswer,
) -> Vec<ModelId> {
    let key = match answer {
        KeyAnswer::Pasted(key) => Some(key.clone()),
        KeyAnswer::Variable(name) => cx.keys().read(id, &KeySource::Env(name.clone())).ok(),
        KeyAnswer::None => None,
    };
    (cx.served)(base_url, key.as_ref())
        .unwrap_or_default()
        .iter()
        .filter_map(|name| name.parse().ok())
        .collect()
}

/// A model from the endpoint's shortlist, from the models its server
/// `served`, or one the user names, with a new catalog entry for a model
/// the catalog does not know.
fn choose_model(
    cx: &mut Context<'_>,
    preset: &Preset,
    id: &EndpointId,
    served: &[ModelId],
) -> Result<(ModelRef, Option<NewEntry>), SetupError> {
    let shortlist: Vec<&CatalogEntry> = cx.catalog.shortlist(&preset.id).collect();
    let listed = if !shortlist.is_empty() {
        cx.say(&format!("Models on {}, per million tokens:", preset.name))?;
        for (number, entry) in shortlist.iter().enumerate() {
            cx.say(&format!("  {}. {}", number + 1, describe(entry)))?;
        }
        let default = shortlist
            .iter()
            .position(|entry| entry.recommended)
            .unwrap_or(0);
        Some((shortlist.len(), default))
    } else if served.is_empty() {
        None
    } else {
        cx.say(&format!("Models on {}:", preset.name))?;
        for (number, model) in served.iter().enumerate() {
            cx.say(&format!("  {}. {model}", number + 1))?;
        }
        Some((served.len(), 0))
    };
    let prompt = listed.map_or_else(
        || "Model, as the endpoint names it: ".to_owned(),
        |(count, default)| format!("Model [1-{count}, default {}, or its name]: ", default + 1),
    );
    let (name, model_id) = match pick_model(cx, &prompt, listed)? {
        Picked::Listed(index) if shortlist.is_empty() => {
            (served[index].to_string(), served[index].clone())
        }
        Picked::Listed(index) => return Ok((shortlist[index].model.clone(), None)),
        Picked::Named(name, model_id) => (name, model_id),
    };
    let model = ModelRef {
        endpoint: id.clone(),
        model: model_id,
    };
    if cx.catalog.entry(&model).is_some() {
        return Ok((model, None));
    }
    cx.say(&format!(
        "OpenClank does not know its price or limits: its cost shows as price unknown, with {} tokens of context and {} of output, which you can change in the configuration.",
        CatalogEntry::ASSUMED_CONTEXT,
        CatalogEntry::ASSUMED_MAX_OUTPUT
    ))?;
    let entry = NewEntry {
        name,
        context: CatalogEntry::ASSUMED_CONTEXT,
        max_output: CatalogEntry::ASSUMED_MAX_OUTPUT,
    };
    Ok((model, Some(entry)))
}

/// A model the user chose: one listed, by its index, or one they named.
enum Picked {
    Listed(usize),
    Named(String, ModelId),
}

/// The model the user answers `prompt` with: by its name, or, when
/// `listed` gives how many are listed and the default's index, by its
/// number or the default for no answer.
fn pick_model(
    cx: &mut Context<'_>,
    prompt: &str,
    listed: Option<(usize, usize)>,
) -> Result<Picked, SetupError> {
    loop {
        let answer = ask(cx, prompt)?;
        if let Some((count, default)) = listed {
            if answer.is_empty() {
                return Ok(Picked::Listed(default));
            }
            if let Ok(number) = answer.parse::<usize>() {
                if (1..=count).contains(&number) {
                    return Ok(Picked::Listed(number - 1));
                }
                cx.say(&format!(
                    "Answer with a number from 1 to {count}, or the model's name."
                ))?;
                continue;
            }
        }
        match answer.parse::<ModelId>() {
            Ok(model_id) => return Ok(Picked::Named(answer, model_id)),
            Err(_) if answer.is_empty() => {}
            Err(_) => cx.say(&format!(
                "That name is {} bytes; a model name is at most {MAX_MODEL_ID_BYTES}.",
                answer.len()
            ))?,
        }
    }
}

/// One line of the shortlist: the model's name, its price per million
/// tokens and its context.
fn describe(entry: &CatalogEntry) -> String {
    let price = entry.prices.as_ref().map_or_else(
        || "price unknown".to_owned(),
        |prices| format!("${} in, ${} out", prices.input, prices.output),
    );
    let recommended = if entry.recommended {
        ", recommended"
    } else {
        ""
    };
    format!(
        "{}: {price}, {}k context{recommended}",
        entry.name,
        entry.context / 1000
    )
}

/// Tries the model with the key as given; on a failure, the user decides
/// whether to save anyway.
fn try_model(
    cx: &mut Context<'_>,
    model: &ModelRef,
    endpoint: &EndpointConfig,
    entry: Option<&NewEntry>,
    answer: &KeyAnswer,
) -> Result<(), SetupError> {
    let config = Config {
        model: Some(model.clone()),
        mode: None,
        endpoints: BTreeMap::from([(model.endpoint.clone(), endpoint.clone())]),
        models: Vec::new(),
        env_exclude: Vec::new(),
        roles: Roles::default(),
        effort: None,
        view: openclank_core::frontend::View::default(),
        tui: openclank_tui::settings::Screen::default(),
        usage: openclank_tui::settings::UsageShown::default(),
        hooks: openclank_core::hooks::Hooks::default(),
        hooks_unsupported: Vec::new(),
        remote: None,
        theme: openclank_tui::theme::Theme::default(),
        colors: openclank_tui::theme::Overrides::new(),
        network: false,
        max_agents: openclank_core::session::DEFAULT_MAX_AGENTS,
        mcp_servers: BTreeMap::new(),
    };
    let catalog = cx
        .catalog
        .clone()
        .with_entries(entry.map(|entry| entry.entry(model)).into_iter().collect());
    let store = cx.keys();
    let connection = connect::connect_with(
        model,
        config,
        catalog,
        BTreeMap::new(),
        |endpoint| match answer {
            KeyAnswer::Pasted(key) => Ok(Some(key.clone())),
            KeyAnswer::Variable(_) | KeyAnswer::None => endpoint
                .key
                .as_ref()
                .map(|source| store.read(&model.endpoint, source))
                .transpose(),
        },
        &mut cx.redactor,
    )?;
    cx.say(&format!("Trying {model} with a short request..."))?;
    match (cx.probe)(model, &connection) {
        Ok(Answer::Called) => Ok(cx.say("It answered and called the tool.")?),
        Ok(Answer::NoCall) => Ok(cx.say(
            "It answered but didn't call the tool it was offered; OpenClank needs a model that supports tool calls.",
        )?),
        Ok(Answer::CutOff) => Ok(cx.say("It answered.")?),
        Err(failure) => {
            cx.say(&format!("It did not answer: {failure}"))?;
            let save = ask(cx, "Save anyway? [y/N]: ")?;
            if save.eq_ignore_ascii_case("y") || save.eq_ignore_ascii_case("yes") {
                Ok(())
            } else {
                Err(SetupError::NotSaved)
            }
        }
    }
}

#[cfg(test)]
mod tests;
