//! Changes to the configuration: setup's, the chosen model, the endpoint it
//! is on, and an entry for a model the catalog lacks, and the `/config`
//! panel's. A change is made in the file's own text, so whatever else the
//! user wrote, comments included, stays as it was; the result is checked
//! exactly as the configuration is read, and only then replaces the file,
//! whole, through a rename.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use openclank_core::provider::{ModelRef, Protocol, Reasoning};
use openclank_providers::catalog::CatalogEntry;
use openclank_providers::openai::{Dialect, ReasoningField, ReasoningParam};
use toml_edit::{ArrayOfTables, DocumentMut, InlineTable, Item, Table, value};

use super::{ConfigError, EndpointConfig, FILE, KeySource, MAX_BYTES, parse, parse_error, read};
use crate::filesystem;

/// What setup chose.
pub(crate) struct Change<'a> {
    pub(crate) model: &'a ModelRef,
    pub(crate) endpoint: &'a EndpointConfig,
    /// For a model the catalog lacks.
    pub(crate) entry: Option<&'a NewEntry>,
}

/// A model the catalog lacks, as setup describes it: without a price, since
/// setup cannot know one, and with limits the user can raise in the file.
pub(crate) struct NewEntry {
    pub(crate) name: String,
    /// In tokens.
    pub(crate) context: u32,
    /// In tokens.
    pub(crate) max_output: u32,
}

impl NewEntry {
    /// The catalog entry the configuration will hold for `model`.
    pub(crate) fn entry(&self, model: &ModelRef) -> CatalogEntry {
        CatalogEntry {
            model: model.clone(),
            name: self.name.clone(),
            context: self.context,
            max_output: self.max_output,
            prices: None,
            images: false,
            tools: true,
            reasoning: Reasoning::None,
            open_weight: false,
            recommended: false,
            cache_requested: false,
        }
    }
}

/// Makes `change` to the configuration in `dir`, creating it if need be,
/// and returns the file's path.
///
/// # Errors
///
/// As [`edited`], and when the file cannot be written.
pub(crate) fn write(dir: &Path, change: &Change<'_>) -> Result<PathBuf, ConfigError> {
    rewrite(dir, |document| apply(document, change))
}

/// Makes the change `apply` makes to the configuration in `dir`, as it is
/// on disk now, creating it if need be, and returns the file's path.
///
/// # Errors
///
/// As [`write`], with `apply`'s reason when it can't make the change.
pub(crate) fn rewrite(
    dir: &Path,
    apply: impl FnOnce(&mut DocumentMut) -> Result<(), &'static str>,
) -> Result<PathBuf, ConfigError> {
    // A failed save puts back or removes the file a link names, never the
    // link.
    let path = filesystem::resolved(&dir.join(FILE)).map_err(|source| ConfigError::Write {
        path: dir.join(FILE),
        source,
    })?;
    let before = read(&path)?;
    let edited = edit(&path, before.as_deref().unwrap_or_default(), apply)?;
    if let Err(source) = replace(dir, &path, &edited) {
        // The write may have replaced the file before it failed, so what
        // was there goes back, or the new file goes.
        let restored = match &before {
            Some(text) => replace(dir, &path, text),
            None => remove(&path),
        };
        return Err(match restored {
            Ok(()) => ConfigError::Write { path, source },
            Err(restore) => ConfigError::Unrestored {
                path,
                source,
                restore,
            },
        });
    }
    Ok(path)
}

/// What [`rewrite`] would write to the configuration in `dir` after
/// `apply`, refused as it would refuse it, without writing anything.
///
/// # Errors
///
/// As [`rewrite`], short of writing.
pub(crate) fn rewritten(
    dir: &Path,
    apply: impl FnOnce(&mut DocumentMut) -> Result<(), &'static str>,
) -> Result<String, ConfigError> {
    let path = filesystem::resolved(&dir.join(FILE)).map_err(|source| ConfigError::Read {
        path: dir.join(FILE),
        source,
    })?;
    let before = read(&path)?;
    edit(&path, before.as_deref().unwrap_or_default(), apply)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The text the configuration in `dir` would hold with `change` made.
///
/// # Errors
///
/// Returns [`ConfigError`] when the file cannot be read or does not parse,
/// when it keeps its endpoints or model entries in a form setup cannot
/// edit, and when the result would not read back.
pub(crate) fn edited(dir: &Path, change: &Change<'_>) -> Result<String, ConfigError> {
    let path = dir.join(FILE);
    let text = read(&path)?.unwrap_or_default();
    edit(&path, &text, |document| apply(document, change))
}

/// `text`, the file at `path`, with the change `apply` makes, checked as it
/// would be read.
fn edit(
    path: &Path,
    text: &str,
    apply: impl FnOnce(&mut DocumentMut) -> Result<(), &'static str>,
) -> Result<String, ConfigError> {
    let path = path.to_owned();
    let mut document: DocumentMut = text.parse().map_err(|error: toml_edit::TomlError| {
        parse_error(&path, text, error.message(), error.span())
    })?;
    apply(&mut document).map_err(|reason| ConfigError::Edit {
        path: path.clone(),
        reason,
    })?;
    let edited = document.to_string();
    if !u64::try_from(edited.len()).is_ok_and(|len| len <= MAX_BYTES) {
        return Err(ConfigError::TooLarge { path });
    }
    parse(&path, &edited, None)?;
    Ok(edited)
}

fn apply(document: &mut DocumentMut, change: &Change<'_>) -> Result<(), &'static str> {
    let model = change.model;
    document["model"] = value(model.to_string());
    let endpoints = document
        .entry("endpoints")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or("`endpoints` is not a table")?;
    endpoints.insert(
        model.endpoint.as_str(),
        Item::Table(endpoint(change.endpoint)),
    );
    let Some(entry) = change.entry else {
        return Ok(());
    };
    let models = document
        .entry("models")
        .or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()))
        .as_array_of_tables_mut()
        .ok_or("`models` is not written as [[models]] tables")?;
    models.retain(|table| {
        table.get("endpoint").and_then(Item::as_str) != Some(model.endpoint.as_str())
            || table.get("model").and_then(Item::as_str) != Some(model.model.as_str())
    });
    models.push(new_entry(model, entry));
    Ok(())
}

fn endpoint(endpoint: &EndpointConfig) -> Table {
    let mut table = Table::new();
    table["protocol"] = value(match endpoint.protocol {
        Protocol::OpenAiCompatible => "openai_compatible",
        Protocol::OpenAiResponses => "openai_responses",
        Protocol::AnthropicMessages => "anthropic_messages",
    });
    table["base_url"] = value(&endpoint.base_url);
    match &endpoint.key {
        Some(KeySource::Keychain) => table["key"] = value("keychain"),
        Some(KeySource::File) => table["key"] = value("file"),
        Some(KeySource::Env(name)) => {
            let mut source = InlineTable::new();
            source.insert("env", name.as_str().into());
            table["key"] = value(source);
        }
        None => {}
    }
    let dialect = dialect(endpoint.dialect);
    if !dialect.is_empty() {
        table["dialect"] = value(dialect);
    }
    table
}

/// The flags that differ from the reference dialect.
fn dialect(dialect: Dialect) -> InlineTable {
    let Dialect {
        reasoning_param,
        usage_include,
        max_completion_tokens,
        reasoning_delta_field,
    } = dialect;
    let mut table = InlineTable::new();
    match reasoning_param {
        ReasoningParam::ReasoningEffort => {
            table.insert("reasoning_param", "reasoning_effort".into());
        }
        ReasoningParam::ReasoningObject => {
            table.insert("reasoning_param", "reasoning_object".into());
        }
        ReasoningParam::None => {}
    }
    if usage_include {
        table.insert("usage_include", true.into());
    }
    if max_completion_tokens {
        table.insert("max_completion_tokens", true.into());
    }
    match reasoning_delta_field {
        ReasoningField::Reasoning => {
            table.insert("reasoning_delta_field", "reasoning".into());
        }
        ReasoningField::ReasoningContent => {
            table.insert("reasoning_delta_field", "reasoning_content".into());
        }
        ReasoningField::None => {}
    }
    table
}

fn new_entry(model: &ModelRef, entry: &NewEntry) -> Table {
    let CatalogEntry {
        model,
        name,
        context,
        max_output,
        images,
        tools,
        reasoning,
        ..
    } = entry.entry(model);
    let mut table = Table::new();
    table["endpoint"] = value(model.endpoint.as_str());
    table["model"] = value(model.model.as_str());
    table["name"] = value(name);
    table["context"] = value(i64::from(context));
    table["max_output"] = value(i64::from(max_output));
    table["images"] = value(images);
    table["tools"] = value(tools);
    table["reasoning"] = value(match reasoning {
        Reasoning::None => "none",
        Reasoning::Effort => "effort",
        Reasoning::Budget => "budget",
    });
    table
}

/// Replaces the file at `path`, in `dir`, with `text`, whole.
fn replace(dir: &Path, path: &Path, text: &str) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    filesystem::replace(path, text.as_bytes(), None)
}

#[cfg(test)]
mod tests;
