//! `oclank setup`: picks an endpoint and a model on it, takes the
//! endpoint's key or the name of the variable that holds it, tries the model
//! with a short request, and only then saves the key and writes the
//! configuration. Nothing is chosen for the user; the catalog marks one
//! model per endpoint as recommended. Run again, it changes only the
//! endpoint and the model it sets up.

mod console;
mod probe;

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use oclank_core::provider::{EndpointId, ModelId, ModelRef};
use oclank_core::redact::{RedactError, Redactor, WITHHELD_MESSAGE};
use oclank_providers::catalog::{
    Catalog, CatalogEntry, CatalogError, KeyNeed, MAX_MODEL_ID_BYTES, Preset, is_endpoint_id,
    is_model_id,
};
use oclank_providers::openai::Endpoint;

use crate::config::{
    self, BUILT_IN, Change, Config, ConfigError, EndpointConfig, KeySource, NewEntry,
};
use crate::connect::{self, ConnectError, Connection};
use crate::keys::{self, Key, KeyError, KeyStore, Keychain, KeychainError};
use crate::paths;

pub(crate) use console::{Console, Terminal};

/// The limits setup gives a model the catalog lacks, which the user can
/// raise in the configuration.
const NEW_CONTEXT: u32 = 32_768;
const NEW_MAX_OUTPUT: u32 = 4096;

/// Why setup stopped. No message carries a key.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SetupError {
    #[error("the input ended; nothing was saved")]
    Ended,
    #[error("the terminal: {0}")]
    Terminal(#[from] io::Error),
    #[error("no configuration directory: set OCLANK_CONFIG_DIR")]
    NoConfigDir,
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    Key(#[from] KeyError),
    #[error("the key cannot be withheld: {0}")]
    Redact(#[from] RedactError),
    #[error("nothing was saved")]
    NotSaved,
    #[error("{config}; and the endpoint's earlier key could not be put back: {key}")]
    Restore {
        config: Box<ConfigError>,
        key: Box<KeyError>,
    },
}

/// What setup works with, so that tests can stand in for the terminal,
/// the keychain, the environment and the network.
pub(crate) struct Context<'a> {
    pub(crate) console: &'a mut dyn Console,
    pub(crate) catalog: &'a Catalog,
    /// The configuration directory.
    pub(crate) dir: &'a Path,
    pub(crate) keychain: &'a dyn Keychain,
    pub(crate) variable: &'a dyn Fn(&str) -> Option<OsString>,
    /// Tries the model; the screened failure when it does not answer.
    pub(crate) probe: &'a dyn Fn(&ModelRef, &Connection) -> Result<(), String>,
    /// Holds the key, or a value refused as one, from the moment it is
    /// given, and screens everything setup shows after.
    pub(crate) redactor: Redactor,
}

impl Context<'_> {
    /// Shows `text`, screened.
    fn say(&mut self, text: &str) -> io::Result<()> {
        let line = self.redactor.screen_line(text);
        self.console.say(&line)
    }

    /// The answer to `prompt`, shown screened; the input ending is an
    /// error.
    fn ask(&mut self, prompt: &str) -> Result<String, SetupError> {
        let screened = self.redactor.screen(prompt).into_owned();
        self.console.ask(&screened)?.ok_or(SetupError::Ended)
    }

    /// As [`Context::ask`], for an answer that may be a key. The prompt is
    /// screened with the line ending written after the answer, since that
    /// is the line the terminal shows; and an answer that may be a key is
    /// held before anything more is written, so that nothing written
    /// afterwards, a failure included, can carry it. `$NAME` names a
    /// variable, whose key is held when it is read.
    fn ask_secret(&mut self, prompt: &str) -> Result<String, SetupError> {
        let line = self.redactor.screen_line(prompt);
        let shown = line.strip_suffix('\n').unwrap_or(&line);
        let answer = self.console.ask_secret(shown)?.ok_or(SetupError::Ended)?;
        if !answer.is_empty() && !answer.starts_with('$') {
            keys::hold(&answer, &mut self.redactor)?;
        }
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
    let keychain = keys::os_keychain();
    let variable = |name: &str| env::var_os(name);
    let catalog = match Catalog::seed() {
        Ok(catalog) => catalog,
        Err(error) => return failed(&SetupError::from(error), &Redactor::new()),
    };
    let Some(dir) = paths::config_dir() else {
        return failed(&SetupError::NoConfigDir, &Redactor::new());
    };
    let mut context = Context {
        console: &mut Terminal,
        catalog: &catalog,
        dir: &dir,
        keychain: keychain.as_ref(),
        variable: &variable,
        probe: &probe::probe,
        redactor: Redactor::new(),
    };
    let done = run(&mut context).and_then(|()| match then {
        Then::Exit => Ok(context.say(
            "`oclank` in a repository opens a session there; `oclank doctor` checks the setup.",
        )?),
        Then::OpenSession => Ok(()),
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => failed(&error, &context.redactor),
    }
}

/// What follows setup once it has saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Then {
    /// `oclank setup`: it ends, and says how to go on.
    Exit,
    /// The first `oclank`: the session it set up opens next.
    OpenSession,
}

/// Reports `error`, screened by `redactor`, and returns the exit code. It
/// is best effort, since stderr may be closed.
fn failed(error: &SetupError, redactor: &Redactor) -> ExitCode {
    // A value that could not be held stops setup with nothing that could
    // quote it.
    let line = match error {
        SetupError::Redact(_) | SetupError::Key(KeyError::Redact(_)) => {
            format!("{WITHHELD_MESSAGE}\n")
        }
        error => redactor.screen_line(&format!("oclank: setup: {error}")),
    };
    let _ = io::stderr().lock().write_all(line.as_bytes());
    ExitCode::FAILURE
}

/// Sets up one endpoint and model.
///
/// # Errors
///
/// Returns [`SetupError`] when the input ends, the configuration cannot
/// take the change, the model cannot be used, the user declines to save
/// after a failed try, or the key or the configuration cannot be saved.
pub(crate) fn run(cx: &mut Context<'_>) -> Result<(), SetupError> {
    cx.say(
        "OpenClank setup. Pick an endpoint and a model; nothing is chosen for you, and one model per endpoint is marked as recommended.",
    )?;
    let preset = choose_preset(cx)?;
    let id = endpoint_id(cx, preset)?;
    let base_url = base_url(cx, preset, &id)?;
    let answer = key(cx, preset, &id)?;
    let (model, entry) = choose_model(cx, preset, &id)?;
    let mut endpoint = EndpointConfig {
        protocol: preset.protocol,
        base_url,
        key: None,
        allow_local: preset.allow_local,
        dialect: preset.dialect,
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
    let committed = commit(cx, &id, answer, &model, endpoint, entry.as_ref())?;
    // Said only once everything is saved, so that a failure to say it
    // cannot leave a key saved behind a configuration that was not.
    if let Some(saved) = committed.key {
        cx.say(&match saved {
            Kept::Keychain => "The key is in the keychain.".to_owned(),
            Kept::File(error) => format!(
                "The keychain could not take the key ({error}); it is in {}, readable by you alone.",
                KeyStore::new(cx.keychain, cx.dir, cx.variable).file(&id).display()
            ),
        })?;
    }
    cx.say(&format!("Saved {}.", committed.path.display()))?;
    Ok(())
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
        let prompt = format!("Name for this endpoint [{}]: ", preset.id.0);
        let answer = ask(cx, &prompt)?;
        let name = if answer.is_empty() {
            preset.id.0.clone()
        } else {
            answer
        };
        if is_endpoint_id(&name) && name != BUILT_IN {
            return Ok(EndpointId(name));
        }
        cx.say(&format!(
            "Use up to 32 lowercase letters, digits and hyphens, starting with a letter; `{BUILT_IN}` is taken."
        ))?;
    }
}

/// The preset's base URL, or the user's, asked until the adapter can use
/// it.
fn base_url(cx: &mut Context<'_>, preset: &Preset, id: &EndpointId) -> Result<String, SetupError> {
    loop {
        let prompt = match &preset.base_url {
            Some(url) if preset.allow_local => format!("Base URL [{url}]: "),
            Some(url) => return Ok(url.clone()),
            None => "Base URL, such as https://llm.example.com/v1: ".to_owned(),
        };
        let answer = ask(cx, &prompt)?;
        let url = match (&preset.base_url, answer.is_empty()) {
            (Some(url), true) => url.clone(),
            (None, true) => continue,
            (_, false) => answer,
        };
        let candidate = Endpoint {
            id: id.clone(),
            base_url: url,
            credential: None,
            allow_local: preset.allow_local,
            dialect: preset.dialect,
        };
        match candidate.check() {
            Ok(()) => return Ok(candidate.base_url),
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
        // whitespace is a value to refuse and withhold, not an empty one.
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
                Err(refused) => {
                    refused.value.withhold(&mut cx.redactor)?;
                    cx.say(&format!("That key cannot be used: {}.", refused.problem))?;
                    continue;
                }
            }
        };
        let store = KeyStore::new(cx.keychain, cx.dir, cx.variable);
        match store.read(id, &KeySource::Env(variable.clone())) {
            Ok(key) => {
                key.register(&mut cx.redactor)?;
                return Ok(KeyAnswer::Variable(variable));
            }
            Err(error) => {
                if let KeyError::Unusable {
                    value: Some(value), ..
                } = &error
                {
                    value.withhold(&mut cx.redactor)?;
                }
                cx.say(&format!("{error}."))?;
            }
        }
    }
}

/// A model from the endpoint's shortlist, or, where it has none, one the
/// user names, with a catalog entry for it.
fn choose_model(
    cx: &mut Context<'_>,
    preset: &Preset,
    id: &EndpointId,
) -> Result<(ModelRef, Option<NewEntry>), SetupError> {
    let shortlist: Vec<&CatalogEntry> = cx.catalog.shortlist(&preset.id).collect();
    if shortlist.is_empty() {
        let name = loop {
            let answer = ask(cx, "Model, as the endpoint names it: ")?;
            if is_model_id(&answer) {
                break answer;
            }
            if !answer.is_empty() {
                cx.say(&format!(
                    "That name is {} bytes; a model name is at most {MAX_MODEL_ID_BYTES}.",
                    answer.len()
                ))?;
            }
        };
        cx.say(&format!(
            "OpenClank does not know its price or limits: it is set up unmetered, with {NEW_CONTEXT} tokens of context and {NEW_MAX_OUTPUT} of output, which you can change in the configuration."
        ))?;
        let model = ModelRef {
            endpoint: id.clone(),
            model: ModelId(name.clone()),
        };
        let entry = NewEntry {
            name,
            context: NEW_CONTEXT,
            max_output: NEW_MAX_OUTPUT,
        };
        return Ok((model, Some(entry)));
    }
    cx.say(&format!("Models on {}, per million tokens:", preset.name))?;
    for (number, entry) in shortlist.iter().enumerate() {
        cx.say(&format!("  {}. {}", number + 1, describe(entry)))?;
    }
    let default = shortlist
        .iter()
        .position(|entry| entry.recommended)
        .unwrap_or(0);
    let prompt = format!("Model [1-{}, default {}]: ", shortlist.len(), default + 1);
    let index = pick(cx, &prompt, shortlist.len(), default)?;
    Ok((shortlist[index].model.clone(), None))
}

/// One line of the shortlist.
fn describe(entry: &CatalogEntry) -> String {
    let price = entry.prices.map_or_else(
        || "unpriced".to_owned(),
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
        endpoints: BTreeMap::from([(model.endpoint.clone(), endpoint.clone())]),
        models: entry.map(|entry| entry.entry(model)).into_iter().collect(),
    };
    let store = KeyStore::new(cx.keychain, cx.dir, cx.variable);
    let connection = connect::connect_with(
        model,
        config,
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
        Ok(()) => Ok(cx.say("It answered.")?),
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

/// What a commit left: the configuration's path, and where a pasted key
/// went.
struct Committed {
    path: PathBuf,
    key: Option<Kept>,
}

/// Where a pasted key went.
enum Kept {
    Keychain,
    /// The private file, and why the keychain was passed over.
    File(KeychainError),
}

/// Saves the key and writes the configuration, one process at a time; if
/// the configuration cannot be written, the key the endpoint had before
/// goes back, so that nothing is half saved.
fn commit(
    cx: &mut Context<'_>,
    id: &EndpointId,
    answer: KeyAnswer,
    model: &ModelRef,
    mut endpoint: EndpointConfig,
    entry: Option<&NewEntry>,
) -> Result<Committed, SetupError> {
    let _lock = config::lock(cx.dir)?;
    let store = KeyStore::new(cx.keychain, cx.dir, cx.variable);
    let saved = match answer {
        KeyAnswer::Pasted(key) => Some(store.save(id, &key, &mut cx.redactor)?),
        KeyAnswer::Variable(_) | KeyAnswer::None => None,
    };
    if let Some(saved) = &saved {
        endpoint.key = Some(saved.source.clone());
    }
    let change = Change {
        model,
        endpoint: &endpoint,
        entry,
    };
    match config::write(cx.dir, &change) {
        Ok(path) => Ok(Committed {
            path,
            key: saved.map(|saved| saved.keychain_error.map_or(Kept::Keychain, Kept::File)),
        }),
        Err(config) => match saved {
            Some(saved) => match store.undo(id, saved.undo) {
                Ok(()) => Err(SetupError::Config(config)),
                Err(key) => Err(SetupError::Restore {
                    config: Box::new(config),
                    key: Box::new(key),
                }),
            },
            None => Err(SetupError::Config(config)),
        },
    }
}

#[cfg(test)]
mod tests;
