//! Skills: instructions in a `SKILL.md` file, one directory per skill, from
//! your skills directory and the project's `.oclank/skills/`. Each skill's
//! name and description go in the prompt, and the model reads the file
//! when it uses one; you invoke one with `/name`, which sends its text.
//! Skills are guidance and grant no permissions.

use std::fs;
use std::iter;
use std::path::{Path, PathBuf};

/// The most a `SKILL.md` file may hold.
const MAX_BYTES: u64 = 100 * 1024;

/// The longest name, as the Agent Skills format allows.
const MAX_NAME_CHARS: usize = 64;

/// The most of a description the prompt lists.
const MAX_DESCRIPTION_CHARS: usize = 1024;

/// Where `/name` puts its arguments in a skill's text.
const ARGUMENTS: &str = "$ARGUMENTS";

/// One skill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skill {
    /// What `/name` invokes: lowercase letters, digits and hyphens.
    pub name: String,
    /// What the skill is for, as the prompt lists it.
    pub description: String,
    /// The `SKILL.md` file, links resolved.
    pub path: PathBuf,
    /// The file's text after its frontmatter.
    pub body: String,
}

/// The skills a session offers, sorted by name, and the directories they
/// come from.
#[derive(Clone, Debug, Default)]
pub struct Skills {
    skills: Vec<Skill>,
    /// Each skills directory that exists, links resolved.
    roots: Vec<PathBuf>,
}

impl Skills {
    /// The skills in `user` and then `project`, each a directory of skill
    /// directories. A name both hold is yours. A skill without a valid
    /// name and description, too large, or named as one of `reserved` is
    /// left out, with a sentence saying why.
    #[must_use]
    pub fn discover(user: Option<&Path>, project: &Path, reserved: &[&str]) -> (Self, Vec<String>) {
        let mut found = Self::default();
        let mut problems = Vec::new();
        for root in user.into_iter().chain([project]) {
            let Ok(root) = fs::canonicalize(root) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(&root) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = entries
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| path.join("SKILL.md").is_file())
                .collect();
            dirs.sort();
            for dir in dirs {
                match load(&dir, reserved) {
                    Ok(skill) if found.get(&skill.name).is_some() => {}
                    Ok(skill) => found.skills.push(skill),
                    Err(problem) => problems.push(format!(
                        "the skill in {} is left out: {problem}",
                        dir.display()
                    )),
                }
            }
            found.roots.push(root);
        }
        found.skills.sort_by(|a, b| a.name.cmp(&b.name));
        (found, problems)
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

    /// The skill `text` invokes, as `/name` and its arguments, with the text
    /// the model receives for it.
    #[must_use]
    pub fn invoked(&self, text: &str) -> Option<(&Skill, String)> {
        let line = text.strip_prefix('/')?;
        let (name, arguments) = line.split_at(line.find(char::is_whitespace).unwrap_or(line.len()));
        let skill = self.get(name)?;
        let arguments = arguments.trim();
        let body = skill.body.replace(ARGUMENTS, arguments);
        let body = body.trim_end();
        let body = if skill.body.contains(ARGUMENTS) || arguments.is_empty() {
            body.to_owned()
        } else {
            format!("{body}\n\nARGUMENTS: {arguments}")
        };
        let message = format!(
            "The user invoked the skill {} ({}):\n\n{}",
            skill.name,
            skill.path.display(),
            body
        );
        Some((skill, message))
    }

    /// Whether `path`, links resolved, is inside a skills directory.
    #[must_use]
    pub fn holds(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
    }
}

/// The skill whose `SKILL.md` is in `dir`, or why it is left out.
fn load(dir: &Path, reserved: &[&str]) -> Result<Skill, String> {
    let path = fs::canonicalize(dir.join("SKILL.md")).map_err(|error| error.to_string())?;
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
    Ok(Skill {
        name,
        description,
        path,
        body: body.to_owned(),
    })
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

/// The value of `key` among the frontmatter's `lines`: one line of text,
/// quoted or not, or a `>` or `|` block of the indented lines after it,
/// folded into one line or kept as lines.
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
    Some(match value {
        ">" | ">-" => block(" "),
        "|" | "|-" => block("\n"),
        _ => unquoted(value).to_owned(),
    })
}

fn unquoted(value: &str) -> &str {
    ['"', '\'']
        .iter()
        .find_map(|&quote| value.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(value)
}

fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME_CHARS).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests;
