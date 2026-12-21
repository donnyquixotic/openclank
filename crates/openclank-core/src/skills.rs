//! Skills: instructions in a `SKILL.md` file, one directory per skill, from
//! your skills directory, `~/.agents/skills/`, and the project's
//! `.openclank/skills/` and `.agents/skills/`, which other tools read too.
//! Each skill's name and description go in the prompt, and the model reads
//! the file when it uses one; you invoke one with `/name`, which sends its
//! text. The built-in skills are text only, and you invoke them; a skill of
//! yours or the project's with the same name replaces one, which the
//! session notes. Skills are guidance and grant no permissions.

use std::fs;
use std::io;
use std::iter;
use std::path::{Path, PathBuf};

use saphyr::{LoadableYamlNode, Yaml};

use crate::agents::Agents;
use crate::permissions::Exclusions;
use crate::redact::Redactor;

/// The most a `SKILL.md` file may hold.
pub(crate) const MAX_BYTES: u64 = 100 * 1024;

/// The longest name, as the Agent Skills format allows.
pub(crate) const MAX_NAME_CHARS: usize = 64;

/// The most of a description the prompt lists.
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 1024;

/// The skills directories other tools read too, under your home folder and
/// the project, each after OpenClank's own there.
const SHARED: &str = ".agents/skills";

/// The project's own skills directory.
const PROJECT: &str = ".openclank/skills";

/// Where `/name` puts its arguments in a skill's text.
const ARGUMENTS: &str = "$ARGUMENTS";

/// The built-in skills' names and texts. Like Claude Code's skills with
/// side effects, they run only when you type them, so the prompt leaves
/// them out.
const BUILT_IN: [(&str, &str); 6] = [
    ("commit", include_str!("skills/built_in/commit.md")),
    ("create", include_str!("skills/built_in/create.md")),
    ("fix", include_str!("skills/built_in/fix.md")),
    ("pr", include_str!("skills/built_in/pr.md")),
    ("review", include_str!("skills/built_in/review.md")),
    ("test", include_str!("skills/built_in/test.md")),
];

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
    /// The `SKILL.md` in the skill's own directory; `None` for a built-in
    /// skill.
    pub path: Option<PathBuf>,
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

/// The folders a session's skills and agents come from.
#[derive(Clone, Debug)]
pub struct Folders {
    /// Your skills directory, whose links are yours to follow.
    pub skills: Option<PathBuf>,
    /// Your agents directory.
    pub agents: Option<PathBuf>,
    /// Your home folder, whose `.agents/skills/` is yours too.
    pub home: Option<PathBuf>,
    /// The project, whose skills are in `.openclank/skills/` and
    /// `.agents/skills/` and must stay within it, and whose agents are in
    /// `.openclank/agents/`.
    pub project: PathBuf,
    /// The interface's own commands, which no skill may be named.
    pub reserved: &'static [&'static str],
}

impl Folders {
    /// The skills and agents the folders hold, under `exclusions` and
    /// redacted by `redactor`, why each file left out was, and which skill
    /// replaces a built-in one.
    #[must_use]
    pub fn find(
        &self,
        exclusions: &Exclusions,
        redactor: &Redactor,
    ) -> (Skills, Agents, Vec<String>) {
        let (skills, mut left_out) = Skills::discover(self, exclusions, redactor);
        let (agents, agents_left_out) = Agents::discover(self, exclusions, redactor);
        left_out.extend(agents_left_out);
        (skills, agents, left_out)
    }
}

impl Skills {
    /// The skills `folders` hold, yours first; a name both hold is yours,
    /// and within yours or the project's, the one in OpenClank's own
    /// directory. A skill without a valid name and description, too large,
    /// named as a command, its `SKILL.md` a file `exclusions` exclude, or
    /// from the project but leading outside it is left out, and so is a
    /// directory that cannot be read, each with a sentence saying why; a
    /// sentence also names each skill that replaces a built-in one.
    /// `redactor` applies to a skill's text before anything is cut.
    #[must_use]
    pub fn discover(
        folders: &Folders,
        exclusions: &Exclusions,
        redactor: &Redactor,
    ) -> (Self, Vec<String>) {
        let mut found = Self::default();
        let mut problems = Vec::new();
        let project = fs::canonicalize(&folders.project).ok();
        let yours = folders
            .skills
            .clone()
            .into_iter()
            .chain(folders.home.as_ref().map(|home| home.join(SHARED)))
            .map(|root| (root, None));
        let projects = project.iter().flat_map(|within| {
            [PROJECT, SHARED].map(|dir| (folders.project.join(dir), Some(within.as_path())))
        });
        for (root, within) in yours.chain(projects) {
            match found.load_root(&root, within, folders.reserved, exclusions, redactor) {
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
    /// directory when given, and returns why any were left out and which
    /// replace a built-in skill; an absent `root` holds none.
    fn load_root(
        &mut self,
        root: &Path,
        within: Option<&Path>,
        reserved: &[&str],
        exclusions: &Exclusions,
        redactor: &Redactor,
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
            match load(&dir, within, reserved, exclusions, redactor) {
                Ok((skill, _)) if self.get(&skill.name).is_some() => {}
                Ok((skill, _)) => {
                    if BUILT_IN.iter().any(|(built_in, _)| *built_in == skill.name) {
                        left_out.push(format!(
                            "{} replaces the built-in skill {}",
                            dir.join("SKILL.md").display(),
                            skill.name
                        ));
                    }
                    self.skills.push(skill);
                }
                Err(problem) => left_out.push(format!(
                    "the skill in {} is left out: {problem}",
                    dir.display()
                )),
            }
        }
        self.roots.push(resolved);
        Ok(left_out)
    }

    /// How many skills it holds, beside the built-in ones.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.skills.len()
    }

    /// Whether it holds no skill beside the built-in ones.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// Each skill beside the built-in ones, sorted by name.
    #[must_use]
    pub fn as_slice(&self) -> &[Skill] {
        &self.skills
    }

    /// The skill called `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|skill| skill.name == name)
    }

    /// What the prompt says about the skills, or empty when there are none.
    #[must_use]
    pub fn listing(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let skills = self.skills.iter().map(|skill| {
            let description: String = skill
                .description
                .trim_end()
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
        let arguments = arguments.trim();
        let Some(found) = self.get(name) else {
            let (name, body) = BUILT_IN.iter().find(|(built_in, _)| *built_in == name)?;
            return Some(Ok(Invoked {
                name: (*name).to_owned(),
                path: None,
                text: format!(
                    "The user invoked the built-in skill {name}:\n\n{}",
                    with_arguments(body, arguments)
                ),
            }));
        };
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
        let text = format!(
            "The user invoked the skill {} ({}):\n\n{}",
            skill.name,
            skill.path.display(),
            with_arguments(&body_text, arguments)
        );
        Some(Ok(Invoked {
            name: skill.name,
            path: Some(skill.path),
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
    let (lines, body) = frontmatter(&text).ok_or("SKILL.md starts with no frontmatter")?;
    let documents = Yaml::load_from_str(&lines.join("\n"))
        .map_err(|error| format!("its frontmatter is not YAML: {error}"))?;
    let fields = documents.into_iter().next().unwrap_or(Yaml::BadValue);
    let folder = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let name = match fields.as_mapping_get("name") {
        None => folder.to_owned(),
        Some(name) => name.as_str().ok_or("its name is not a string")?.to_owned(),
    };
    if !valid_name(&name) {
        return Err(format!(
            "its name `{name}` is not 1 to {MAX_NAME_CHARS} lowercase letters, digits and hyphens"
        ));
    }
    if reserved.contains(&name.as_str()) {
        return Err(format!("/{name} is a command of its own"));
    }
    let description = field(&fields, "description")
        .filter(|description| !description.trim().is_empty())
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

/// A skill's `body` with `arguments` where it says `$ARGUMENTS`, or after it
/// when it doesn't say.
fn with_arguments(body: &str, arguments: &str) -> String {
    let filled = body.replace(ARGUMENTS, arguments);
    let filled = filled.trim_end();
    if body.contains(ARGUMENTS) || arguments.is_empty() {
        filled.to_owned()
    } else {
        format!("{filled}\n\nARGUMENTS: {arguments}")
    }
}

/// The frontmatter's lines and the text after it: a first line of `---`,
/// then everything up to the next.
pub(crate) fn frontmatter(text: &str) -> Option<(Vec<&str>, &str)> {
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

/// The string `key` holds in the frontmatter, if it holds a string.
pub(crate) fn field(frontmatter: &Yaml<'_>, key: &str) -> Option<String> {
    frontmatter.as_mapping_get(key)?.as_str().map(str::to_owned)
}

pub(crate) fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME_CHARS).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests;
