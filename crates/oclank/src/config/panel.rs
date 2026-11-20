//! The file behind `/config`'s panel: your personal configuration, read as a
//! session reads it and changed in its own text, as setup changes it.

use std::path::{Path, PathBuf};

use oclank_core::provider::ModelRef;
use oclank_tui::settings::{Change, Personal, Values, effort_name, mode_name, view_name};
use toml_edit::{DocumentMut, Item, Table, TableLike, value};

use super::{ConfigError, load, rewrite};

/// Your `config.toml` in the configuration directory.
pub(crate) struct PersonalFile {
    dir: PathBuf,
}

impl PersonalFile {
    /// The configuration file in `dir`, which need not exist yet.
    pub(crate) fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
        }
    }
}

impl Personal for PersonalFile {
    fn read(&self) -> Result<Values, String> {
        let config = load(&self.dir, None).map_err(|error| error.to_string())?;
        Ok(config.map_or_else(Values::default, |config| Values {
            model: config.model,
            mode: config.mode,
            effort: config.effort,
            view: config.view,
            planner: config.roles.planner,
            reviewer: config.roles.reviewer,
            agents: config.roles.agents,
            network: config.network,
        }))
    }

    fn save(&self, change: &Change) -> Result<(), String> {
        rewrite(&self.dir, |document| set(document, change))
            .map(drop)
            .map_err(|error: ConfigError| error.to_string())
    }
}

/// Makes `change` in `document`.
fn set(document: &mut DocumentMut, change: &Change) -> Result<(), &'static str> {
    let root = document.as_table_mut();
    match change {
        Change::Model(model) => root["model"] = value(model.to_string()),
        Change::Mode(mode) => root["mode"] = value(mode_name(*mode)),
        Change::Effort(effort) => put(root, "effort", effort.map(effort_name)),
        Change::View(view) => root["view"] = value(view_name(*view)),
        Change::Planner(model) => put(roles(root)?, "planner", model_name(model.as_ref())),
        Change::Reviewer(model) => put(roles(root)?, "reviewer", model_name(model.as_ref())),
        Change::Agents(model) => put(roles(root)?, "agents", model_name(model.as_ref())),
        Change::Network(network) => {
            table(root, "sandbox")
                .ok_or("`sandbox` is not a table")?
                .insert("network", value(*network));
        }
    }
    Ok(())
}

fn model_name(model: Option<&ModelRef>) -> Option<String> {
    model.map(ToString::to_string)
}

fn roles(root: &mut Table) -> Result<&mut dyn TableLike, &'static str> {
    table(root, "roles").ok_or("`roles` is not a table")
}

/// Sets `key` in `table` to `text`, or removes it for `None`.
fn put(table: &mut dyn TableLike, key: &str, text: Option<impl Into<String>>) {
    match text {
        Some(text) => {
            table.insert(key, value(text.into()));
        }
        None => {
            table.remove(key);
        }
    }
}

/// The table `name` in `root`, written as a table or inline, made if need
/// be; `None` when `name` holds a value.
fn table<'a>(root: &'a mut Table, name: &str) -> Option<&'a mut dyn TableLike> {
    root.entry(name)
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_like_mut()
}

#[cfg(test)]
mod tests;
