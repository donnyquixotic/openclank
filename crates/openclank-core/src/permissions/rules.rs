//! Permission rules and the files they live in. A rule pairs a decision
//! with a command prefix. Your global `rules.toml` holds allow, ask and deny
//! rules and the hosts `web_fetch` reaches without asking; the per-project
//! file in the data directory holds what "always" saved; and every
//! `.openclank/config.toml` from the Git root down to the workspace may add ask
//! and deny rules and secret exclusions, never allow rules or hosts, so a
//! repository can only narrow what you allowed.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml_edit::{Array, DocumentMut};

use super::Decision;
use super::Exclusions;
use super::autonomy::{ANY_HOST, Autonomy};
use super::command::{Part, Word, join, word_lists, words};
use crate::hash::ContentHash;
use crate::staged;
use crate::tools::mcp::server_rule;
use crate::workspace::{Workspace, plain};

/// How many characters of the project's path name its rules file, beside
/// the hash; its end, since that is the part that tells projects apart.
const MAX_NAME_CHARS: usize = 80;

/// A decision for every command that starts with the rule's words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    decision: Decision,
    prefix: Vec<Word>,
    /// The file the rule was read from.
    source: PathBuf,
}

/// The rules in force, with the secret exclusions read beside them.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    entries: Vec<Rule>,
    /// Hosts `web_fetch` reaches without asking, as `url` writes a host,
    /// each with the file that lists it.
    fetch: Vec<(String, PathBuf)>,
    exclusions: Exclusions,
    problems: Vec<String>,
}

/// Where a workspace's rules are read from, and "always" writes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleFiles {
    global: Option<PathBuf>,
    project: PathBuf,
    /// Every `.openclank/config.toml` from the Git root down to the workspace.
    configs: Vec<PathBuf>,
}

/// Why a rule's text is not a rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a rule is a command prefix: plain words, no operators or assignments")]
pub struct InvalidRule;

/// Why rules could not be saved; each names the file.
#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("{}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{}: {message}", path.display())]
    Invalid { path: PathBuf, message: String },
    #[error("there's no configuration directory to keep your rules in")]
    NoGlobal,
}

/// A rules file: the global one or a project's.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RulesFile {
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default)]
    ask: Vec<String>,
    #[serde(default)]
    deny: Vec<String>,
    #[serde(default)]
    fetch: Vec<String>,
}

/// A repository's `.openclank/config.toml`, which can only narrow.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectConfig {
    #[serde(default)]
    ask: Vec<String>,
    #[serde(default)]
    deny: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
}

/// The rule among `rules` whose prefix reaches furthest, the first of
/// those that tie: a rule naming a file a command reads, as `rg -f.env`,
/// is the one that lets it read the file where `rg` alone wouldn't.
pub(super) fn most_specific<'a>(rules: impl Iterator<Item = &'a Rule>) -> Option<&'a Rule> {
    rules.fold(None, |best: Option<&Rule>, rule| match best {
        Some(best) if best.prefix.len() >= rule.prefix.len() => Some(best),
        _ => Some(rule),
    })
}

impl Rule {
    /// Reads a rule's command prefix from `text`.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidRule`] for text that is not plain words.
    pub fn parse(decision: Decision, text: &str, source: &Path) -> Result<Self, InvalidRule> {
        let prefix = words(text)
            .filter(|words| !words.is_empty())
            .ok_or(InvalidRule)?;
        Ok(Self {
            decision,
            prefix,
            source: source.to_owned(),
        })
    }

    /// Reads the rules `text` lists, separated by `;`, as an edited
    /// "always" answer gives them.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidRule`] when any of them is not plain words, or none
    /// is given.
    pub fn parse_list(
        decision: Decision,
        text: &str,
        source: &Path,
    ) -> Result<Vec<Self>, InvalidRule> {
        let lists = word_lists(text).ok_or(InvalidRule)?;
        Ok(lists
            .into_iter()
            .map(|prefix| Self {
                decision,
                prefix,
                source: source.to_owned(),
            })
            .collect())
    }

    /// Allow, ask or deny.
    #[must_use]
    pub const fn decision(&self) -> Decision {
        self.decision
    }

    /// The file the rule was read from, or that "always" saved it to.
    #[must_use]
    pub fn source(&self) -> &Path {
        &self.source
    }

    /// The words a matching command starts with.
    pub(super) fn words(&self) -> &[Word] {
        &self.prefix
    }

    /// Whether the prefix reaches the word at `index`, so the rule names it.
    #[must_use]
    pub const fn reaches(&self, index: usize) -> bool {
        index < self.prefix.len()
    }

    /// Whether `part` starts with the rule's words.
    #[must_use]
    pub fn matches(&self, part: &Part) -> bool {
        self.starts(part.words().iter().map(Word::text))
    }

    /// Whether `words` start with the rule's words.
    fn starts<'w>(&self, words: impl ExactSizeIterator<Item = &'w str>) -> bool {
        words.len() >= self.prefix.len()
            && self
                .prefix
                .iter()
                .zip(words)
                .all(|(rule, word)| rule.text() == word)
    }
}

impl fmt::Display for Rule {
    /// The prefix as a shell would read it back.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&join(&self.prefix))
    }
}

impl Rules {
    /// The rules, in the order their files were read.
    #[must_use]
    pub fn rules(&self) -> &[Rule] {
        &self.entries
    }

    /// The most specific rule with `decision` that `part` starts with.
    #[must_use]
    pub fn matching(&self, decision: Decision, part: &Part) -> Option<&Rule> {
        most_specific(
            self.entries
                .iter()
                .filter(|rule| rule.decision == decision && rule.matches(part)),
        )
    }

    /// The most specific rule with `decision` that `words` start with.
    #[must_use]
    pub(super) fn matching_words(&self, decision: Decision, words: &[&str]) -> Option<&Rule> {
        most_specific(
            self.entries
                .iter()
                .filter(|rule| rule.decision == decision && rule.starts(words.iter().copied())),
        )
    }

    /// The first rule with `decision` that names the MCP tool `name`
    /// exactly, as `mcp__github__search` does, or its whole server, as
    /// `mcp__github` does.
    #[must_use]
    pub fn matching_tool(&self, decision: Decision, name: &str) -> Option<&Rule> {
        let server = server_rule(name);
        self.entries.iter().find(|rule| {
            let text = rule.to_string();
            rule.decision == decision && (text == name || Some(text.as_str()) == server)
        })
    }

    /// The secret exclusions: the built-in names and the configured
    /// patterns.
    #[must_use]
    pub const fn exclusions(&self) -> &Exclusions {
        &self.exclusions
    }

    /// What is wrong with a file that could not be read, each naming its
    /// file; the rules and exclusions from it are those last read.
    #[must_use]
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// Puts back the rules and hosts `last` held from the file at `path` in
    /// place of what it added.
    fn keep(&mut self, path: &Path, last: &Self) {
        self.entries.retain(|rule| rule.source != path);
        let entries = last.entries.iter().filter(|rule| rule.source == path);
        self.entries.extend(entries.cloned());
        self.fetch.retain(|(_, source)| source != path);
        let fetch = last.fetch.iter().filter(|(_, source)| source == path);
        self.fetch.extend(fetch.cloned());
    }

    fn add(&mut self, path: &Path, decision: Decision, texts: &[String]) {
        for text in texts {
            match Rule::parse(decision, text, path) {
                Ok(rule) => self.entries.push(rule),
                Err(error) => self
                    .problems
                    .push(format!("{}: `{text}`: {error}", plain(path).display())),
            }
        }
    }

    /// Adds rules that "always" saved.
    pub fn extend(&mut self, rules: impl IntoIterator<Item = Rule>) {
        self.entries.extend(rules);
    }

    /// Whether `switch` is on: `global` holds every rule and host it adds.
    #[must_use]
    pub fn switched_on(&self, switch: Autonomy, global: &Path) -> bool {
        let allowed = |prefix: &&str| {
            self.entries.iter().any(|rule| {
                rule.decision == Decision::Allow
                    && rule.source == global
                    && rule.to_string() == *prefix
            })
        };
        let fetched = |host: &&str| {
            self.fetch
                .iter()
                .any(|(listed, source)| listed == host && source == global)
        };
        switch.allow().iter().all(allowed) && switch.fetch().iter().all(fetched)
    }

    /// Whether a file lists `host` for `web_fetch`.
    #[must_use]
    pub fn allows_fetch(&self, host: &str) -> bool {
        self.fetch.iter().any(|(listed, _)| listed == host)
    }

    /// The hosts files list for `web_fetch`, each with its file, in the
    /// order read.
    pub fn fetch_hosts(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.fetch
            .iter()
            .map(|(host, source)| (host.as_str(), source.as_path()))
    }

    /// Adds a host that "always" saved to `source`.
    pub fn allow_fetch(&mut self, host: String, source: &Path) {
        self.fetch.push((host, source.to_owned()));
    }

    /// Adds the hosts a file lists; one that is not a host, as `url` writes
    /// it, is a problem.
    fn add_hosts(&mut self, path: &Path, hosts: &[String]) {
        for host in hosts {
            match url::Host::parse(host) {
                _ if host == ANY_HOST => self.fetch.push((host.clone(), path.to_owned())),
                Ok(parsed) if parsed.to_string() == *host => {
                    self.fetch.push((host.clone(), path.to_owned()));
                }
                _ => self.problems.push(format!(
                    "{}: fetch `{host}`: a host is a lowercase name or address, \
                     without a scheme or path",
                    plain(path).display()
                )),
            }
        }
    }
}

impl RuleFiles {
    /// The files for `workspace`: `rules.toml` in the configuration
    /// directory, the project's file in the data directory, named for the
    /// Git root or else the workspace, and the project configuration files.
    #[must_use]
    pub fn new(workspace: &Workspace, config: Option<&Path>, data: &Path) -> Self {
        let top = workspace.project_root();
        // The readable name alone could be shared by two paths, so the hash
        // of the whole path keeps each project's file its own.
        // Kept short, so the name with its hash stays within a file name's
        // limit however deep the project is.
        let name: String = top
            .to_string_lossy()
            .chars()
            .rev()
            .take(MAX_NAME_CHARS)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let hash = ContentHash::of(top.as_os_str().as_encoded_bytes());
        let key = format!("{name}-{}", &hash.as_str()[..16]);
        let mut configs: Vec<PathBuf> = workspace
            .root()
            .ancestors()
            .take_while(|dir| dir.starts_with(top))
            .map(|dir| dir.join(".openclank").join("config.toml"))
            .collect();
        configs.reverse();
        Self {
            global: config.map(|dir| dir.join("rules.toml")),
            project: data.join("projects").join(key).join("rules.toml"),
            configs,
        }
    }

    /// The file "always" saves rules to.
    #[must_use]
    pub fn project(&self) -> &Path {
        &self.project
    }

    /// Your global `rules.toml`; `None` without a configuration directory.
    #[must_use]
    pub fn global(&self) -> Option<&Path> {
        self.global.as_deref()
    }

    /// Every `.openclank/config.toml` that applies, from the Git root down,
    /// whether or not it exists.
    #[must_use]
    pub fn configs(&self) -> &[PathBuf] {
        &self.configs
    }

    /// Reads every file. A missing file holds no rules; one that cannot be
    /// read or holds an invalid entry is a problem, and adds nothing.
    #[must_use]
    pub fn load(&self) -> Rules {
        self.reload(&Rules::default())
    }

    /// Reads every file again as [`load`](Self::load) does, but one that is
    /// a problem keeps the rules, hosts and exclusions `last` held from it.
    #[must_use]
    pub fn reload(&self, last: &Rules) -> Rules {
        let mut rules = Rules::default();
        for path in self.global.iter().chain([&self.project]) {
            let earlier = rules.problems.len();
            if let Some(file) = read::<RulesFile>(path, &mut rules.problems) {
                rules.add(path, Decision::Allow, &file.allow);
                rules.add(path, Decision::Ask, &file.ask);
                rules.add(path, Decision::Deny, &file.deny);
                rules.add_hosts(path, &file.fetch);
            }
            if rules.problems.len() > earlier {
                rules.keep(path, last);
            }
        }
        for path in &self.configs {
            let earlier = rules.problems.len();
            let root = path.ancestors().nth(2).unwrap_or(path);
            if let Some(config) = read::<ProjectConfig>(path, &mut rules.problems) {
                rules.add(path, Decision::Ask, &config.ask);
                rules.add(path, Decision::Deny, &config.deny);
                if let Err(error) = rules.exclusions.add(root, &config.exclude) {
                    rules
                        .problems
                        .push(format!("{}: {error}", plain(path).display()));
                }
            }
            if rules.problems.len() > earlier {
                rules.keep(path, last);
                rules.exclusions.keep(root, &last.exclusions);
            }
        }
        rules
    }

    /// Adds `rules` to the project's `allow` list, keeping what the file
    /// holds, comments included.
    ///
    /// # Errors
    ///
    /// Returns the failure to read, parse or write the file.
    pub fn save(&self, rules: &[Rule]) -> Result<(), SaveError> {
        edit(
            &self.project,
            "allow",
            rules.iter().map(ToString::to_string).collect(),
            true,
        )
        .map(drop)
    }

    /// Adds `host` to the hosts the project's file lets `web_fetch` reach,
    /// as [`save`](Self::save) adds rules.
    ///
    /// # Errors
    ///
    /// Returns the failure to read, parse or write the file.
    pub fn save_fetch(&self, host: &str) -> Result<(), SaveError> {
        edit(&self.project, "fetch", vec![host.to_owned()], true).map(drop)
    }

    /// Turns `switch` on or off in your global `rules.toml`: adds the rules
    /// and hosts it lists, or takes out exactly those, keeping the rest of
    /// the file, comments included.
    ///
    /// # Errors
    ///
    /// Returns the failure to read, parse or write the file, and
    /// [`SaveError::NoGlobal`] without a configuration directory.
    pub fn switch(&self, switch: Autonomy, on: bool) -> Result<(), SaveError> {
        let path = self.global.as_deref().ok_or(SaveError::NoGlobal)?;
        let texts = |list: &[&str]| {
            list.iter()
                .map(|text| (*text).to_owned())
                .collect::<Vec<_>>()
        };
        edit(path, "allow", texts(switch.allow()), on)?;
        edit(path, "fetch", texts(switch.fetch()), on).map(drop)
    }
}

/// Adds `rule` to the allow list of the rules file at `path`, your global
/// `rules.toml`, as a switch adds its rules.
///
/// # Errors
///
/// Returns the failure to read, parse or write the file.
pub fn allow_in(path: &Path, rule: &str) -> Result<(), SaveError> {
    edit(path, "allow", vec![rule.to_owned()], true).map(drop)
}

/// Takes `rule` out of the allow list of the rules file at `path`, and says
/// whether the file held it; a file that doesn't is left as it is.
///
/// # Errors
///
/// Returns the failure to read, parse or write the file.
pub fn disallow_in(path: &Path, rule: &str) -> Result<bool, SaveError> {
    edit(path, "allow", vec![rule.to_owned()], false)
}

/// Adds to the list `key` in the file at `path` each of `texts` it lacks, or
/// with `add` false takes out every entry that is one of them, keeping what
/// the file holds, comments included, and says whether it changed the
/// list; a file it doesn't change isn't written.
fn edit(path: &Path, key: &str, texts: Vec<String>, add: bool) -> Result<bool, SaveError> {
    if texts.is_empty() {
        return Ok(false);
    }
    let io = |source| SaveError::Io {
        path: path.to_owned(),
        source,
    };
    let invalid = |message: String| SaveError::Invalid {
        path: path.to_owned(),
        message,
    };
    let mut document = match fs::read_to_string(path) {
        Ok(text) => text
            .parse::<DocumentMut>()
            .map_err(|error| invalid(error.message().to_owned()))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !add => return Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => DocumentMut::new(),
        Err(error) => return Err(io(error)),
    };
    if !add && !document.contains_key(key) {
        return Ok(false);
    }
    let list = document
        .entry(key)
        .or_insert_with(|| toml_edit::value(Array::new()))
        .as_array_mut()
        .ok_or_else(|| invalid(format!("`{key}` is not a list")))?;
    // A rule is the same rule however its words are spaced, so an entry is
    // known by what it reads as, as matching knows it.
    let identity = |text: &str| match key {
        "allow" => Rule::parse(Decision::Allow, text, path)
            .map_or_else(|_| text.to_owned(), |rule| rule.to_string()),
        _ => text.to_owned(),
    };
    let before = list.len();
    for text in texts {
        let wanted = identity(&text);
        let same =
            |value: &toml_edit::Value| value.as_str().is_some_and(|held| identity(held) == wanted);
        if add {
            if !list.iter().any(same) {
                list.push(text);
            }
        } else {
            list.retain(|value| !same(value));
        }
    }
    if list.len() == before {
        return Ok(false);
    }
    staged::replace(path, document.to_string().as_bytes(), None).map_err(io)?;
    Ok(true)
}

/// The file at `path` parsed, `None` when it is missing, or when it is a
/// problem, which is noted.
fn read<T: for<'de> Deserialize<'de>>(path: &Path, problems: &mut Vec<String>) -> Option<T> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            problems.push(format!("{}: {error}", plain(path).display()));
            return None;
        }
    };
    toml::from_str(&text)
        .map_err(|error| {
            let line = error
                .span()
                .map_or(1, |span| text[..span.start].matches('\n').count() + 1);
            problems.push(format!(
                "{}, line {line}: {}",
                plain(path).display(),
                error.message()
            ));
        })
        .ok()
}

#[cfg(test)]
mod tests;
