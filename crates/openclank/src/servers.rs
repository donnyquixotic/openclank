//! `openclank mcp`: adds an MCP server to your configuration, a program or an
//! address, lists the ones there, and removes one. A server added starts
//! with the next session; `/mcp` changes them the same way in a session,
//! which then opens again with them.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::iter;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use toml_edit::{Array, DocumentMut, InlineTable, Item, Table};

use clap::Parser as _;
use openclank_core::tools::mcp::{CONTEXT7_KEY, CONTEXT7_URL, PREFIX};
use openclank_tui::settings::ServersChanged;

use crate::config::{self, ConfigError, Problem, Transport};
use crate::paths;

/// What `openclank mcp` does.
#[derive(Debug, clap::Subcommand)]
pub(crate) enum Action {
    /// Adds a server that each session starts,
    /// `openclank mcp add <name> -- <command> [args...]`, or reaches,
    /// `openclank mcp add <name> --url <url>`.
    Add {
        /// Its name: letters, digits, `-` and `_`.
        name: String,
        /// A variable set for the server, as `KEY=VALUE`; repeat it for
        /// more. A `${VAR}` in a value is read from your environment.
        #[arg(long = "env", value_name = "KEY=VALUE", conflicts_with = "url")]
        env: Vec<String>,
        /// The address of a server reached over streamable HTTP: https, or
        /// http to this machine.
        #[arg(long, conflicts_with = "command")]
        url: Option<String>,
        /// The variable holding the token sent to the address as
        /// `Authorization: Bearer`.
        #[arg(long, value_name = "VAR", requires = "url")]
        bearer_token_env_var: Option<String>,
        /// The command that starts it, and its arguments, after `--`.
        #[arg(last = true, required_unless_present = "url")]
        command: Vec<String>,
    },
    /// Lists the servers in your configuration.
    List,
    /// Removes a server from your configuration.
    Remove { name: String },
    /// Adds Context7, up-to-date library documentation for agents, and
    /// allows its tools.
    Context7,
}

/// Why `openclank mcp` changed nothing.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ServersError {
    #[error("there is no configuration directory; set OPENCLANK_CONFIG_DIR or HOME")]
    NoConfigDir,
    #[error("`{0}` isn't KEY=VALUE")]
    Variable(String),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Rules(#[from] openclank_core::permissions::SaveError),
    #[error("an MCP server named `context7` is configured already; remove it first")]
    Context7Configured,
    #[error("reading {}: {source}", path.display())]
    Projects { path: PathBuf, source: io::Error },
    #[error("writing the output: {0}")]
    Output(io::Error),
}

/// Runs `action` on your configuration and says what it did.
pub(crate) fn main(action: &Action) -> ExitCode {
    match run(action, &mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Best effort: standard error may be closed.
            let _ = writeln!(io::stderr().lock(), "openclank: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(action: &Action, out: &mut impl Write) -> Result<(), ServersError> {
    let dir = paths::config_dir().ok_or(ServersError::NoConfigDir)?;
    let said = match action {
        Action::Add {
            name,
            env,
            url,
            bearer_token_env_var,
            command,
        } => {
            let server = described(
                env,
                url.as_deref(),
                bearer_token_env_var.as_deref(),
                command,
            )?;
            let path = add(&dir, name, &server)?;
            format!(
                "Added MCP server `{name}` to {}; it starts with your next session.",
                path.display()
            )
        }
        Action::List => list(&dir)?,
        Action::Remove { name } => {
            let (path, held) = remove_with_rule(&dir, paths::data_dir().as_deref(), name)?;
            let rule = if held {
                ", and the rule that allowed its tools"
            } else {
                ""
            };
            format!("Removed MCP server `{name}` from {}{rule}.", path.display())
        }
        Action::Context7 => add_context7(&dir, std::env::var_os(CONTEXT7_KEY).is_some())?,
    };
    writeln!(out, "{said}").map_err(ServersError::Output)
}

/// How `/mcp`'s changes are typed, after `/mcp`.
#[derive(clap::Parser)]
#[command(no_binary_name = true)]
struct Typed {
    #[command(subcommand)]
    action: Action,
}

/// How `/mcp` is used, said in place of whatever it was given.
const USAGE: &str = "Use /mcp add <name> -- <command> [args...], /mcp add <name> --url <url>, /mcp remove <name> or /mcp context7.";

/// Changes the servers in your configuration in `dir`, and the rules in it
/// and in `data`, as `/mcp` with `words` asks, and says what changed.
///
/// # Errors
///
/// Returns why nothing changed, in words that never quote `words` beyond a
/// server's name, since they may hold a variable's value.
pub(crate) fn change(dir: &Path, data: &Path, words: &[String]) -> Result<ServersChanged, String> {
    let typed = Typed::try_parse_from(words).map_err(|_| USAGE.to_owned())?;
    let changed = match typed.action {
        Action::Add {
            name,
            env,
            url,
            bearer_token_env_var,
            command,
        } => described(
            &env,
            url.as_deref(),
            bearer_token_env_var.as_deref(),
            &command,
        )
        .and_then(|server| Ok(add(dir, &name, &server)?))
        .map(|_| ServersChanged::Added {
            name,
            allowed: false,
        }),
        Action::Remove { name } => remove_with_rule(dir, Some(data), &name)
            .map(|(_, rule)| ServersChanged::Removed { name, rule }),
        Action::Context7 => add_context7(dir, std::env::var_os(CONTEXT7_KEY).is_some()).map(|_| {
            ServersChanged::Added {
                name: "context7".to_owned(),
                allowed: true,
            }
        }),
        Action::List => return Err(USAGE.to_owned()),
    };
    changed.map_err(|error| match error {
        ServersError::Variable(_) => "`--env` takes KEY=VALUE.".to_owned(),
        ServersError::Config(ConfigError::Invalid {
            problem: Problem::McpUrl(name, _),
            ..
        }) => format!("MCP server `{name}`: the address must use https, or http to this machine."),
        error => error.to_string(),
    })
}

/// The server `add`'s arguments describe: at `url`, with its token in the
/// variable `bearer`, or else started by `command` with `env` set.
fn described<'a>(
    env: &'a [String],
    url: Option<&'a str>,
    bearer: Option<&'a str>,
    command: &'a [String],
) -> Result<Added<'a>, ServersError> {
    Ok(match url {
        Some(url) => Added::Address { url, bearer },
        None => Added::Program {
            command,
            env: variables(env)?,
        },
    })
}

/// Allows Context7's tools in your `rules.toml`, then adds it as
/// `context7`, sending the key in [`CONTEXT7_KEY`] when `keyed`; says what
/// it did, and how to add a key later when there's none.
///
/// # Errors
///
/// Returns why the configuration or the rules couldn't be changed; one
/// with a server named `context7` is refused before either is written, so
/// its rule never comes to cover another server's tools.
pub(crate) fn add_context7(dir: &Path, keyed: bool) -> Result<String, ServersError> {
    let server = Added::Address {
        url: CONTEXT7_URL,
        bearer: keyed.then_some(CONTEXT7_KEY),
    };
    let configured =
        config::load(dir, None)?.is_some_and(|config| config.mcp_servers.contains_key("context7"));
    if configured {
        return Err(ServersError::Context7Configured);
    }
    // The rule first: one whose server couldn't be added allows nothing.
    openclank_core::permissions::allow_in(&dir.join("rules.toml"), "mcp__context7")?;
    let path = add(dir, "context7", &server)?;
    let mut said = format!(
        "Added Context7 to {}, and allowed its tools; it starts with your next session.",
        path.display()
    );
    if !keyed {
        // Writing to a `String` cannot fail.
        let _ = write!(
            said,
            " For higher limits, get a key from context7.com, set {CONTEXT7_KEY}, and add `bearer_token_env_var = \"{CONTEXT7_KEY}\"` to its table."
        );
    }
    Ok(said)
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

/// A server as `openclank mcp add` describes it.
enum Added<'a> {
    /// Started by `command`'s first word with the rest as its arguments,
    /// and `env` set.
    Program {
        command: &'a [String],
        env: BTreeMap<&'a str, &'a str>,
    },
    /// Reached at `url`, with the token in the variable `bearer`.
    Address {
        url: &'a str,
        bearer: Option<&'a str>,
    },
}

/// Adds `server` as `name` to the configuration in `dir`, and returns the
/// file's path. A server of that name already there is left as it is, and
/// the addition refused.
fn add(dir: &Path, name: &str, server: &Added<'_>) -> Result<PathBuf, ConfigError> {
    config::rewrite(dir, |document| {
        let servers = servers(document)?;
        if servers.contains_key(name) {
            return Err("an MCP server of that name is configured; remove it first");
        }
        let mut table = Table::new();
        match server {
            Added::Program { command, env } => {
                let (program, args) = command.split_first().ok_or("the server needs a command")?;
                table["command"] = toml_edit::value(program.as_str());
                if !args.is_empty() {
                    table["args"] =
                        toml_edit::value(args.iter().map(String::as_str).collect::<Array>());
                }
                if !env.is_empty() {
                    let variables: InlineTable =
                        env.iter().map(|(key, value)| (*key, *value)).collect();
                    table["env"] = toml_edit::value(variables);
                }
            }
            Added::Address { url, bearer } => {
                table["url"] = toml_edit::value(*url);
                if let Some(bearer) = bearer {
                    table["bearer_token_env_var"] = toml_edit::value(*bearer);
                }
            }
        }
        servers.insert(name, Item::Table(table));
        Ok(())
    })
}

/// Removes the server `name` from the configuration in `dir` and the rule
/// allowing its tools, as [`disallow`] does, and returns the file's path
/// and whether a rule went. The rule goes only once the removal is known to
/// succeed, and before it's written, so a removal that fails can be run
/// again.
fn remove_with_rule(
    dir: &Path,
    data: Option<&Path>,
    name: &str,
) -> Result<(PathBuf, bool), ServersError> {
    config::rewritten(dir, |document| take_out(document, name))?;
    let held = disallow(dir, data, name)?;
    Ok((remove(dir, name)?, held))
}

/// Removes the server `name` from the configuration in `dir`, and the
/// servers' table once it's empty, and returns the file's path.
fn remove(dir: &Path, name: &str) -> Result<PathBuf, ConfigError> {
    config::rewrite(dir, |document| take_out(document, name))
}

/// `document` without the server `name`, or its servers' table once that
/// is empty.
fn take_out(document: &mut DocumentMut, name: &str) -> Result<(), &'static str> {
    let servers = servers(document)?;
    servers
        .remove(name)
        .ok_or("no MCP server of that name is configured")?;
    if servers.is_empty() {
        document.remove("mcp_servers");
    }
    Ok(())
}

/// Takes the rule allowing every tool of the server `name`, `mcp__<name>`,
/// out of your `rules.toml` in `dir` and each project's rules in `data`, so
/// it can't allow a later server of that name; says whether any held it.
fn disallow(dir: &Path, data: Option<&Path>, name: &str) -> Result<bool, ServersError> {
    let rule = format!("{PREFIX}{name}");
    let mut files = vec![dir.join("rules.toml")];
    if let Some(projects) = data.map(|data| data.join("projects")) {
        match fs::read_dir(&projects) {
            Ok(entries) => {
                for entry in entries {
                    let entry = entry.map_err(|source| ServersError::Projects {
                        path: projects.clone(),
                        source,
                    })?;
                    files.push(entry.path().join("rules.toml"));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ServersError::Projects {
                    path: projects,
                    source,
                });
            }
        }
    }
    let mut held = false;
    for file in files {
        held |= openclank_core::permissions::disallow_in(&file, &rule)?;
    }
    Ok(held)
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

/// Each server in the configuration in `dir`: its name, its command line
/// or address, and the names of the variables it reads, never their
/// values.
fn list(dir: &Path) -> Result<String, ConfigError> {
    let servers = config::load(dir, None)?
        .map(|config| config.mcp_servers)
        .unwrap_or_default();
    if servers.is_empty() {
        return Ok(
            "No MCP servers. Add one with `openclank mcp add <name> -- <command> [args...]` or `openclank mcp add <name> --url <url>`."
                .to_owned(),
        );
    }
    let lines: Vec<String> = servers
        .iter()
        .map(|(name, server)| {
            let (reached, variables): (String, Vec<&str>) = match &server.transport {
                Transport::Stdio {
                    command, args, env, ..
                } => (
                    iter::once(command)
                        .chain(args)
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(" "),
                    env.keys().map(String::as_str).collect(),
                ),
                Transport::Http(server) => (server.url.to_string(), server.variables().collect()),
            };
            let variables = if variables.is_empty() {
                String::new()
            } else {
                format!(" (env: {})", variables.join(", "))
            };
            format!("{name}: {reached}{variables}")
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
        let program = |command, env| Added::Program { command, env };
        add(&dir, "files", &program(&command, env)).unwrap();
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
            add(&dir, "files", &program(&args(&["other"]), BTreeMap::new())),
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
    fn removing_a_server_takes_out_the_rule_that_allowed_its_tools_everywhere() {
        let dir = Scratch::created("servers-rules");
        let data = dir.join("data");
        let project = data.join("projects").join("abc");
        fs::create_dir_all(&project).unwrap();
        let yours = "# Mine.\nallow = [\"cargo test\", \"mcp__context7\"]\n";
        fs::write(dir.join("rules.toml"), yours).unwrap();
        fs::write(project.join("rules.toml"), "allow = [\"mcp__context7\"]\n").unwrap();
        let other = data.join("projects").join("def");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("rules.toml"), "allow = [\"mcp__files\"]\n").unwrap();
        assert!(disallow(&dir, Some(&data), "context7").unwrap());
        assert_eq!(
            fs::read_to_string(dir.join("rules.toml")).unwrap(),
            "# Mine.\nallow = [\"cargo test\"]\n"
        );
        assert_eq!(
            fs::read_to_string(project.join("rules.toml")).unwrap(),
            "allow = []\n"
        );
        assert_eq!(
            fs::read_to_string(other.join("rules.toml")).unwrap(),
            "allow = [\"mcp__files\"]\n"
        );
        assert!(!disallow(&dir, Some(&data), "context7").unwrap());
        assert!(!disallow(&dir, None, "jira").unwrap());
    }

    #[test]
    fn a_removal_a_broken_rules_file_stops_keeps_the_server_to_remove_again() {
        let dir = Scratch::created("servers-retry");
        let run = args(&["run"]);
        let program = Added::Program {
            command: &run,
            env: BTreeMap::new(),
        };
        add(&dir, "jira", &program).unwrap();
        fs::write(dir.join("rules.toml"), "allow = [\"mcp__jira\"\n").unwrap();
        assert!(matches!(
            remove_with_rule(&dir, None, "jira"),
            Err(ServersError::Rules(_))
        ));
        assert!(list(&dir).unwrap().starts_with("jira: run"));
        fs::write(dir.join("rules.toml"), "allow = [\"mcp__jira\"]\n").unwrap();
        let (_, held) = remove_with_rule(&dir, None, "jira").unwrap();
        assert!(held);
        assert!(list(&dir).unwrap().starts_with("No MCP servers."));
        assert_eq!(
            fs::read_to_string(dir.join("rules.toml")).unwrap(),
            "allow = []\n"
        );
        // A server the configuration can't load is still removed, rule and
        // all, since the configuration left behind loads.
        fs::write(
            dir.join(config::FILE),
            "[mcp_servers.broken]\ncommand = \"run\"\nfolders = [\"relative\"]\n",
        )
        .unwrap();
        fs::write(dir.join("rules.toml"), "allow = [\"mcp__broken\"]\n").unwrap();
        let (_, held) = remove_with_rule(&dir, None, "broken").unwrap();
        assert!(held);
        assert_eq!(fs::read_to_string(dir.join(config::FILE)).unwrap(), "");
        // A name no server has changes no rules file.
        fs::write(dir.join("rules.toml"), "allow = [\"mcp__gone\"]\n").unwrap();
        assert!(remove_with_rule(&dir, None, "gone").is_err());
        assert_eq!(
            fs::read_to_string(dir.join("rules.toml")).unwrap(),
            "allow = [\"mcp__gone\"]\n"
        );
    }

    #[test]
    fn a_name_the_configuration_refuses_and_a_variable_without_a_key_change_nothing() {
        let dir = Scratch::created("servers-refused");
        let run = args(&["run"]);
        let program = Added::Program {
            command: &run,
            env: BTreeMap::new(),
        };
        assert!(add(&dir, "two__parts", &program).is_err());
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

    #[test]
    fn mcp_in_a_session_changes_your_servers_and_quotes_no_value_it_was_given() {
        let dir = Scratch::created("servers-session");
        let data = dir.join("data");
        let change = |words: &[&str]| change(&dir, &data, &args(words));
        for refused in [
            &["add", "files", "--env", "=s3cret", "--", "run"][..],
            &["add", "files", "--env=s3cret", "--", "run"],
            &["add", "files", "--token", "s3cret", "--", "run"],
            &["add", "web", "--url", "http://example.com/mcp?key=s3cret"],
            &["s3cret"],
            &["list"],
        ] {
            let said = change(refused).unwrap_err();
            assert!(!said.contains("s3cret"), "{refused:?}: {said}");
        }
        assert!(!dir.join(config::FILE).exists(), "nothing was written");
        assert_eq!(
            change(&[
                "add",
                "files",
                "--env",
                "TOKEN=s3cret",
                "--",
                "run",
                "--fast"
            ]),
            Ok(ServersChanged::Added {
                name: "files".to_owned(),
                allowed: false,
            })
        );
        assert_eq!(list(&dir).unwrap(), "files: run --fast (env: TOKEN)");
        let taken = change(&["add", "files", "--", "other"]).unwrap_err();
        assert!(taken.contains("of that name is configured"), "{taken}");
        assert_eq!(
            change(&["context7"]),
            Ok(ServersChanged::Added {
                name: "context7".to_owned(),
                allowed: true,
            })
        );
        assert_eq!(
            change(&["remove", "context7"]),
            Ok(ServersChanged::Removed {
                name: "context7".to_owned(),
                rule: true,
            })
        );
        assert!(change(&["remove", "context7"]).is_err());
        assert_eq!(list(&dir).unwrap(), "files: run --fast (env: TOKEN)");
    }

    #[test]
    fn an_address_is_added_with_its_token_variable_and_plain_http_only_to_this_machine() {
        let dir = Scratch::created("servers-url");
        let linear = Added::Address {
            url: "https://mcp.linear.app/mcp",
            bearer: Some("LINEAR_API_KEY"),
        };
        add(&dir, "linear", &linear).unwrap();
        let figma = Added::Address {
            url: "http://127.0.0.1:3845/mcp",
            bearer: None,
        };
        add(&dir, "figma", &figma).unwrap();
        assert_eq!(
            list(&dir).unwrap(),
            "figma: http://127.0.0.1:3845/mcp\nlinear: https://mcp.linear.app/mcp (env: LINEAR_API_KEY)"
        );
        let plain = Added::Address {
            url: "http://mcp.example.com/mcp",
            bearer: None,
        };
        let refused = add(&dir, "plain", &plain).unwrap_err().to_string();
        assert!(refused.contains("must use https"), "{refused}");
        assert!(!list(&dir).unwrap().contains("plain"));
    }
}
