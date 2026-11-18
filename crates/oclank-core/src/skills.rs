//! Skills: instructions in a `SKILL.md` file, one directory per skill, from
//! your skills directory and the project's `.oclank/skills/`. Each skill's
//! name and description go in the prompt, and the model reads the file
//! when it uses one; you invoke one with `/name`, which sends its text.
//! Skills are guidance and grant no permissions.

use std::fs;
use std::io;
use std::iter;
use std::path::{Path, PathBuf};

use crate::permissions::Exclusions;
use crate::redact::Redactor;

/// The most a `SKILL.md` file may hold.
const MAX_BYTES: u64 = 100 * 1024;

/// The longest name, as the Agent Skills format allows.
const MAX_NAME_CHARS: usize = 64;

/// The most of a description the prompt lists.
const MAX_DESCRIPTION_CHARS: usize = 1024;

/// Where `/name` puts its arguments in a skill's text.
const ARGUMENTS: &str = "$ARGUMENTS";

/// One skill, as discovery found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    /// What `/name` invokes: lowercase letters, digits and hyphens.
    pub name: String,
    /// What the skill is for, as the prompt lists it, redacted.
    pub description: String,
    /// The `SKILL.md` in the skill's own directory, links in the directory
    /// resolved: the file the model reads, beside the files it names.
    pub path: PathBuf,
    /// The file `path` names, links resolved, which reads without asking.
    file: PathBuf,
    /// The skill's directory as found, which invoking it reads again.
    dir: PathBuf,
    /// The directory, links resolved, which reads without asking.
    resolved: PathBuf,
    /// The project a project skill must stay within.
    within: Option<PathBuf>,
}

/// A skill `/name` invoked, read again when invoked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invoked {
    /// The skill's name, which its file still gives it.
    pub name: String,
    /// The `SKILL.md` in the skill's own directory.
    pub path: PathBuf,
    /// What the model receives: the skill's text with the arguments.
    pub text: String,
}

/// The skills a session offers, sorted by name, and the directories they
/// come from.
#[derive(Clone, Debug, Default)]
pub struct Skills {
    skills: Vec<Skill>,
    /// Each skills directory that exists, links resolved.
    roots: Vec<PathBuf>,
}

/// Where a session's skills are found, and what they are checked
/// against.
#[derive(Clone, Copy)]
pub struct Sources<'a> {
    /// Your skills directory, whose links are yours to follow.
    pub user: Option<&'a Path>,
    /// The project, whose skills are in `.oclank/skills/` and must stay
    /// within it.
    pub project: &'a Path,
    /// The interface's own commands, which no skill may be named.
    pub reserved: &'a [&'a str],
    /// No skill's `SKILL.md` may be a file these exclude.
    pub exclusions: &'a Exclusions,
    /// Applied to a skill's text before anything is cut.
    pub redactor: &'a Redactor,
}

impl Skills {
    /// The skills `sources` hold, yours first; a name both hold is yours.
    /// A skill without a valid name and description, too large, named as a
    /// command, excluded as a secret, or from the project but leading
    /// outside it is left out, and so is a directory that cannot be read,
    /// each with a sentence saying why.
    #[must_use]
    pub fn discover(sources: &Sources<'_>) -> (Self, Vec<String>) {
        let mut found = Self::default();
        let mut problems = Vec::new();
        let project = fs::canonicalize(sources.project).ok();
        let roots = sources
            .user
            .map(|user| (user.to_owned(), None))
            .into_iter()
            .chain([(sources.project.join(".oclank/skills"), Some(project))]);
        for (root, within) in roots {
            let within = match within {
                Some(Some(project)) => Some(project),
                Some(None) => continue,
                None => None,
            };
            match found.load_root(&root, within.as_deref(), sources) {
                Ok(left_out) => problems.extend(left_out),
                Err(problem) => problems.push(format!(
                    "the skills in {} are left out: {problem}",
                    root.display()
                )),
            }
        }
        found.skills.sort_by(|a, b| a.name.cmp(&b.name));
        (found, problems)
    }

    /// Adds the skills in `root`, which must resolve `within` that
    /// directory when given, and returns why any were left out; an absent
    /// `root` holds none.
    fn load_root(
        &mut self,
        root: &Path,
        within: Option<&Path>,
        sources: &Sources<'_>,
    ) -> Result<Vec<String>, String> {
        // Entries keep the path as given, so an exclusion written for it
        // still matches when the directory is a link.
        let resolved = match fs::canonicalize(root) {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        if within.is_some_and(|within| !resolved.starts_with(within)) {
            return Err("the directory leads outside the project".to_owned());
        }
        let mut dirs = Vec::new();
        for entry in fs::read_dir(root).map_err(|error| error.to_string())? {
            let dir = entry.map_err(|error| error.to_string())?.path();
            if dir.join("SKILL.md").is_file() {
                dirs.push(dir);
            }
        }
        dirs.sort();
        let mut left_out = Vec::new();
        for dir in dirs {
            match load(
                &dir,
                within,
                sources.reserved,
                sources.exclusions,
                sources.redactor,
            ) {
                Ok((skill, _)) if self.get(&skill.name).is_some() => {}
                Ok((skill, _)) => self.skills.push(skill),
                Err(problem) => left_out.push(format!(
                    "the skill in {} is left out: {problem}",
                    dir.display()
                )),
            }
        }
        self.roots.push(resolved);
        Ok(left_out)
    }

    /// The skill called `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|skill| skill.name == name)
    }

    /// What the prompt says about the skills, or empty when there are none.
    #[must_use]
    pub fn listing(&self) -> String {
        if self.skills.is_empty() {
            return String::new();
        }
        let skills = self.skills.iter().map(|skill| {
            let description: String = skill
                .description
                .chars()
                .take(MAX_DESCRIPTION_CHARS)
                .collect();
            format!(
                "- {}: {description} ({})\n",
                skill.name,
                skill.path.display()
            )
        });
        iter::once(
            "Skills: to use one, read its SKILL.md with the read tool and follow it. The user invokes one by typing /name.\n"
                .to_owned(),
        )
        .chain(skills)
        .collect()
    }

    /// The skill `text` invokes, as `/name` and its arguments, read again
    /// under `exclusions` with its text redacted by `redactor`; `None` when
    /// `text` invokes no skill, and why when the skill can no longer be
    /// used.
    #[must_use]
    pub fn invoked(
        &self,
        text: &str,
        exclusions: &Exclusions,
        redactor: &Redactor,
    ) -> Option<Result<Invoked, String>> {
        let line = text.strip_prefix('/')?;
        let (name, arguments) = line.split_at(line.find(char::is_whitespace).unwrap_or(line.len()));
        let found = self.get(name)?;
        let (skill, body_text) = match load(
            &found.dir,
            found.within.as_deref(),
            &[],
            exclusions,
            redactor,
        ) {
            Ok((skill, body)) if skill.name == found.name => (skill, body),
            Ok(_) => return Some(Err(format!("its SKILL.md no longer names it {name}"))),
            Err(problem) => return Some(Err(problem)),
        };
        let arguments = arguments.trim();
        let body = body_text.replace(ARGUMENTS, arguments);
        let body = body.trim_end();
        let body = if body_text.contains(ARGUMENTS) || arguments.is_empty() {
            body.to_owned()
        } else {
            format!("{body}\n\nARGUMENTS: {arguments}")
        };
        let text = format!(
            "The user invoked the skill {} ({}):\n\n{body}",
            skill.name,
            skill.path.display()
        );
        Some(Ok(Invoked {
            name: skill.name,
            path: skill.path,
            text,
        }))
    }

    /// Whether `path`, links resolved, is a skill's `SKILL.md` or inside a
    /// skills directory or a skill's own directory.
    #[must_use]
    pub fn holds(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
            || self
                .skills
                .iter()
                .any(|skill| skill.file == path || path.starts_with(&skill.resolved))
    }
}

/// The skill whose `SKILL.md` is in `dir`, which with its file resolves
/// `within` that directory when given, and its text after the frontmatter,
/// redacted; or why it cannot be offered.
fn load(
    dir: &Path,
    within: Option<&Path>,
    reserved: &[&str],
    exclusions: &Exclusions,
    redactor: &Redactor,
) -> Result<(Skill, String), String> {
    let requested = dir.join("SKILL.md");
    let resolved = fs::canonicalize(dir).map_err(|error| error.to_string())?;
    let path = fs::canonicalize(&requested).map_err(|error| error.to_string())?;
    if within.is_some_and(|within| !resolved.starts_with(within) || !path.starts_with(within)) {
        return Err("it leads outside the project".to_owned());
    }
    if exclusions.excludes(&requested) || exclusions.excludes(&path) {
        return Err("its SKILL.md is excluded as a secret".to_owned());
    }
    let size = fs::metadata(&path)
        .map_err(|error| error.to_string())?
        .len();
    if size > MAX_BYTES {
        return Err(format!("SKILL.md passes {} KiB", MAX_BYTES / 1024));
    }
    let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
    let (fields, body) = frontmatter(&text).ok_or("SKILL.md starts with no frontmatter")?;
    let folder = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let name = field(&fields, "name").unwrap_or_else(|| folder.to_owned());
    if !valid_name(&name) {
        return Err(format!(
            "its name `{name}` is not 1 to {MAX_NAME_CHARS} lowercase letters, digits and hyphens"
        ));
    }
    if reserved.contains(&name.as_str()) {
        return Err(format!("/{name} is a command of its own"));
    }
    let description = field(&fields, "description")
        .filter(|description| !description.is_empty())
        .ok_or("it has no description")?;
    let skill = Skill {
        name,
        description: redactor.redact(&description).into_owned(),
        path: resolved.join("SKILL.md"),
        file: path,
        dir: dir.to_owned(),
        resolved,
        within: within.map(Path::to_owned),
    };
    Ok((skill, redactor.redact(body).into_owned()))
}

/// The frontmatter's lines and the text after it: a first line of `---`,
/// then everything up to the next.
fn frontmatter(text: &str) -> Option<(Vec<&str>, &str)> {
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let mut lines = Vec::new();
    let mut at = 0;
    for line in rest.split_inclusive('\n') {
        at += line.len();
        let line = line.trim_end_matches(['\n', '\r']);
        if line == "---" {
            return Some((lines, &rest[at..]));
        }
        lines.push(line);
    }
    None
}

/// The value of `key` among the frontmatter's `lines`, read as YAML reads
/// a string: quoted, plain with any ` #` comment dropped, or a `|` or `>`
/// block, with its chomping and indentation indicators, of the indented
/// lines after it, kept as lines or folded into one.
fn field(lines: &[&str], key: &str) -> Option<String> {
    let index = lines.iter().position(|line| {
        line.strip_prefix(key)
            .is_some_and(|rest| rest.starts_with(':'))
    })?;
    let value = lines[index][key.len() + 1..].trim();
    let block = |join: &str| {
        lines[index + 1..]
            .iter()
            .take_while(|line| line.is_empty() || line.starts_with([' ', '\t']))
            .map(|line| line.trim())
            .collect::<Vec<_>>()
            .join(join)
            .trim()
            .to_owned()
    };
    let indicator = uncommented(value);
    let is_block = |style: char| {
        indicator.strip_prefix(style).is_some_and(|rest| {
            rest.chars()
                .all(|c| c == '+' || c == '-' || c.is_ascii_digit())
        })
    };
    Some(if is_block('|') {
        block("\n")
    } else if is_block('>') {
        block(" ")
    } else if let Some(quoted) = quoted(value) {
        quoted
    } else {
        indicator.to_owned()
    })
}

/// `value` without a trailing ` #` comment.
fn uncommented(value: &str) -> &str {
    value.find(" #").map_or(value, |at| &value[..at]).trim_end()
}

/// The text of a single- or double-quoted `value`, whatever follows its
/// closing quote, with `''`, `\"` and `\\` unescaped.
fn quoted(value: &str) -> Option<String> {
    let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let mut text = String::new();
    let mut chars = value[1..].chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quote == '"' => text.extend(chars.next()),
            c if c == quote && quote == '\'' && chars.peek() == Some(&'\'') => {
                chars.next();
                text.push('\'');
            }
            c if c == quote => return Some(text),
            c => text.push(c),
        }
    }
    None
}

fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME_CHARS).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests;
