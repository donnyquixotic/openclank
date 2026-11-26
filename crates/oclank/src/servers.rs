//! `oclank mcp`: adds a local MCP server to your configuration, lists the
//! ones there, and removes one, as `claude mcp` and `codex mcp` do. A server
//! added starts with the next session.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::iter;
use std::path::Path;
use std::process::ExitCode;

use toml_edit::{Array, DocumentMut, InlineTable, Item, Table};

use crate::config::{self, ConfigError};
use crate::paths;

/// What `oclank mcp` does.
#[derive(Debug, clap::Subcommand)]
pub(crate) enum Action {
    /// Adds a server that each session starts:
    /// `oclank mcp add <name> -- <command> [args...]`.
    Add {
        /// Its name: letters, digits, `-` and `_`.
        name: String,
        /// A variable set for the server, as `KEY=VALUE`; repeat it for
        /// more. A `${VAR}` in a value is read from your environment.
        #[arg(long = "env", value_name = "KEY=VALUE")]
        env: Vec<String>,
        /// The command that starts it, and its arguments, after `--`.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Lists the servers in your configuration.
    List,
    /// Removes a server from your configuration.
    Remove { name: String },
}

/// Why `oclank mcp` changed nothing.
#[derive(Debug, thiserror::Error)]
enum ServersError {
    #[error("there is no configuration directory; set OCLANK_CONFIG_DIR or HOME")]
    NoConfigDir,
    #[error("`{0}` isn't KEY=VALUE")]
    Variable(String),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("writing the output: {0}")]
    Output(io::Error),
}

/// Runs `action` on your configuration and says what it did.
pub(crate) fn main(action: &Action) -> ExitCode {
    match run(action, &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Best effort: standard error may be closed.
            let _ = writeln!(io::stderr().lock(), "oclank: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(action: &Action, out: &mut impl Write) -> Result<(), ServersError> {
    let dir = paths::config_dir().ok_or(ServersError::NoConfigDir)?;
    let said = match action {
        Action::Add { name, env, command } => {
            let path = add(&dir, name, command, &variables(env)?)?;
            format!(
                "Added MCP server `{name}` to {}; it starts with your next session.",
                path.display()
            )
        }
        Action::List => list(&dir)?,
        Action::Remove { name } => {
            let path = remove(&dir, name)?;
            format!("Removed MCP server `{name}` from {}.", path.display())
        }
    };
    writeln!(out, "{said}").map_err(ServersError::Output)
}

/// `env`'s `KEY=VALUE`s, by key.
fn variables(env: &[String]) -> Result<BTreeMap<&str, &str>, ServersError> {
    env.iter()
        .map(|pair| match pair.split_once('=') {
            Some((key, value)) if !key.is_empty() => Ok((key, value)),
            _ => Err(ServersError::Variable(pair.clone())),
        })
        .collect()
}

/// Adds the server `name`, started by `command`'s first word with the rest
/// as its arguments and `env` set, to the configuration in `dir`, and
/// returns the file's path. A server of that name already there is left as
/// it is, and the addition refused.
fn add(
    dir: &Path,
    name: &str,
    command: &[String],
    env: &BTreeMap<&str, &str>,
) -> Result<std::path::PathBuf, ConfigError> {
    config::rewrite(dir, |document| {
        let servers = servers(document)?;
        if servers.contains_key(name) {
            return Err("an MCP server of that name is configured; remove it first");
        }
        let (program, args) = command.split_first().ok_or("the server needs a command")?;
        let mut server = Table::new();
        server["command"] = toml_edit::value(program.as_str());
        if !args.is_empty() {
            server["args"] = toml_edit::value(args.iter().map(String::as_str).collect::<Array>());
        }
        if !env.is_empty() {
            let variables: InlineTable = env.iter().map(|(key, value)| (*key, *value)).collect();
            server["env"] = toml_edit::value(variables);
        }
        servers.insert(name, Item::Table(server));
        Ok(())
    })
}

/// Removes the server `name` from the configuration in `dir`, and the
/// servers' table once it's empty, and returns the file's path.
fn remove(dir: &Path, name: &str) -> Result<std::path::PathBuf, ConfigError> {
    config::rewrite(dir, |document| {
        let servers = servers(document)?;
        servers
            .remove(name)
            .ok_or("no MCP server of that name is configured")?;
        if servers.is_empty() {
            document.remove("mcp_servers");
        }
        Ok(())
    })
}

/// The `[mcp_servers]` table, made when the file has none.
fn servers(document: &mut DocumentMut) -> Result<&mut Table, &'static str> {
    let servers = document
        .entry("mcp_servers")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or("`mcp_servers` is not a table")?;
    Ok(servers)
}

/// Each server in the configuration in `dir`: its name, its command line,
/// and the names of the variables set for it, never their values.
fn list(dir: &Path) -> Result<String, ConfigError> {
    let servers = config::load(dir, None)?
        .map(|config| config.mcp_servers)
        .unwrap_or_default();
    if servers.is_empty() {
        return Ok(
            "No MCP servers. Add one with `oclank mcp add <name> -- <command> [args...]`."
                .to_owned(),
        );
    }
    let lines: Vec<String> = servers
        .iter()
        .map(|(name, server)| {
            let words: Vec<&str> = iter::once(server.command.as_str())
                .chain(server.args.iter().map(String::as_str))
                .collect();
            let env = if server.env.is_empty() {
                String::new()
            } else {
                let names: Vec<&str> = server.env.keys().map(String::as_str).collect();
                format!(" (env: {})", names.join(", "))
            };
            format!("{name}: {}{env}", words.join(" "))
        })
        .collect();
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::fixture::Scratch;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|&word| word.to_owned()).collect()
    }

    #[test]
    fn add_list_and_remove_change_only_the_servers_table() {
        let dir = Scratch::created("servers");
        fs::write(dir.join(config::FILE), "# Mine.\nmodel = \"echo/echo\"\n").unwrap();
        let pairs = args(&["ROOT=/tmp/try", "TOKEN=${GITHUB_TOKEN}"]);
        let env = variables(&pairs).unwrap();
        let command = args(&[
            "npx",
            "-y",
            "@modelcontextprotocol/server-filesystem",
            "/tmp/try",
        ]);
        add(&dir, "files", &command, &env).unwrap();
        assert_eq!(
            list(&dir).unwrap(),
            "files: npx -y @modelcontextprotocol/server-filesystem /tmp/try (env: ROOT, TOKEN)"
        );
        let text = fs::read_to_string(dir.join(config::FILE)).unwrap();
        assert!(
            text.starts_with("# Mine.\nmodel = \"echo/echo\"\n"),
            "{text}"
        );
        assert!(matches!(
            add(&dir, "files", &args(&["other"]), &BTreeMap::new()),
            Err(ConfigError::Edit { .. })
        ));
        remove(&dir, "files").unwrap();
        assert_eq!(
            fs::read_to_string(dir.join(config::FILE)).unwrap(),
            "# Mine.\nmodel = \"echo/echo\"\n"
        );
        assert!(list(&dir).unwrap().starts_with("No MCP servers."));
        assert!(matches!(
            remove(&dir, "files"),
            Err(ConfigError::Edit { .. })
        ));
    }

    #[test]
    fn a_name_the_configuration_refuses_and_a_variable_without_a_key_change_nothing() {
        let dir = Scratch::created("servers-refused");
        assert!(add(&dir, "two__parts", &args(&["run"]), &BTreeMap::new()).is_err());
        assert!(!dir.join(config::FILE).exists());
        assert!(matches!(
            variables(&args(&["=value"])),
            Err(ServersError::Variable(_))
        ));
        assert!(matches!(
            variables(&args(&["NOVALUE"])),
            Err(ServersError::Variable(_))
        ));
    }
}
