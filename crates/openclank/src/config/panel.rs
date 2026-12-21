//! The file behind `/config`'s panel: your personal configuration, read as a
//! session reads it and changed in its own text, as setup changes it.

use std::path::{Path, PathBuf};

use openclank_core::provider::ModelRef;
use openclank_tui::settings::{
    Change, Personal, ServersChanged, Values, effort_name, mode_name, screen_name, theme_name,
    usage_name, view_name,
};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

use super::{ConfigError, load, rewrite};

/// Your `config.toml` in the configuration directory.
pub(crate) struct PersonalFile {
    dir: PathBuf,
    /// The data directory, whose projects' rules removing a server changes.
    data: PathBuf,
}

impl PersonalFile {
    /// The configuration file in `dir`, which need not exist yet, beside
    /// the data directory `data`.
    pub(crate) fn new(dir: &Path, data: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            data: data.to_owned(),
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
            output: config.view,
            planner: config.roles.planner,
            reviewer: config.roles.reviewer,
            agents: config.roles.agents,
            fallback: config.roles.fallback,
            network: config.network,
            screen: config.tui,
            usage: config.usage,
            theme: config.theme,
            max_agents: config.max_agents,
        }))
    }

    fn save(&self, change: &Change) -> Result<(), String> {
        rewrite(&self.dir, |document| set(document, change))
            .map(drop)
            .map_err(|error: ConfigError| error.to_string())
    }

    fn change_servers(&self, words: &[String]) -> Result<ServersChanged, String> {
        crate::servers::change(&self.dir, &self.data, words)
    }
}

/// Makes `change` in `document`.
fn set(document: &mut DocumentMut, change: &Change) -> Result<(), &'static str> {
    let root = document.as_table_mut();
    let model = |model: &ModelRef| Value::from(model.to_string());
    match change {
        Change::Model(chosen) => put(root, "model", Some(model(chosen))),
        Change::Mode(mode) => put(root, "mode", Some(mode_name(*mode).into())),
        Change::Effort(effort) => put(
            root,
            "effort",
            effort.map(|effort| effort_name(effort).into()),
        ),
        Change::Output(view) => {
            // The new name takes the older one's place.
            put(root, "view", None);
            put(root, "output", Some(view_name(*view).into()));
        }
        Change::Planner(chosen) => put(roles(root)?, "planner", chosen.as_ref().map(model)),
        Change::Reviewer(chosen) => put(roles(root)?, "reviewer", chosen.as_ref().map(model)),
        Change::Agents(chosen) => put(roles(root)?, "agents", chosen.as_ref().map(model)),
        Change::Fallback(chosen) => put(root, "fallback_model", chosen.as_ref().map(model)),
        Change::Network(network) => put(
            table(root, "sandbox").ok_or("`sandbox` is not a table")?,
            "network",
            Some((*network).into()),
        ),
        Change::Screen(screen) => put(root, "tui", Some(screen_name(*screen).into())),
        Change::Usage(usage) => put(root, "usage", Some(usage_name(*usage).into())),
        Change::Theme(theme) => put(root, "theme", Some(theme_name(*theme).into())),
        Change::MaxAgents(count) => put(
            root,
            "max_agents",
            Some(
                i64::try_from(count.get())
                    .map_err(|_| "too many agents")?
                    .into(),
            ),
        ),
    }
    Ok(())
}

fn roles(root: &mut Table) -> Result<&mut dyn TableLike, &'static str> {
    table(root, "roles").ok_or("`roles` is not a table")
}

/// Sets `key` in `table` to `new`, keeping the comments on its line and
/// above it, or removes it, comments and all, for `None`.
fn put(table: &mut dyn TableLike, key: &str, new: Option<Value>) {
    match (table.get_mut(key), new) {
        (Some(item), Some(mut new)) => {
            if let Some(old) = item.as_value() {
                *new.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(new);
        }
        (None, Some(new)) => {
            table.insert(key, Item::Value(new));
        }
        (_, None) => {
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
