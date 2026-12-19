//! `AGENTS.md` guidance: at session start, the personal file and each file
//! from the repository's top down to the workspace; later, a nested file the
//! first time the model works beneath it.

use std::fs;
use std::path::{Path, PathBuf};

use crate::permissions::Exclusions;
use crate::redact::Redactor;
use crate::workspace::{Location, Workspace};

const FILE: &str = "AGENTS.md";

/// The most guidance a session starts with, and the most one nested file adds.
const MAX_BYTES: usize = 32 * 1024;

/// The guidance a session starts with, labeled by source, and the names of
/// the repository's files in it, from its top down.
pub(super) fn at_start(
    workspace: &Workspace,
    personal: Option<&Path>,
    exclusions: &Exclusions,
) -> (String, Vec<String>) {
    let top = workspace.project_root();
    let mut dirs: Vec<&Path> = workspace
        .root()
        .ancestors()
        .take_while(|dir| dir.starts_with(top))
        .collect();
    dirs.reverse();
    let personal = personal.map(|file| (file.to_owned(), file.display().to_string(), None));
    let repository = dirs.into_iter().map(|dir| {
        let scope = dir.strip_prefix(top).unwrap_or(dir);
        (dir.join(FILE), shown(scope), Some(scope))
    });
    let mut text = String::new();
    let mut project = Vec::new();
    for (file, name, scope) in personal.into_iter().chain(repository) {
        // The personal file is named by the user; repository files must stay
        // within the repository.
        let within = scope.map(|_| top);
        let Some(content) = permitted(&file, within, exclusions) else {
            continue;
        };
        let entry = labeled(&name, scope, &content);
        if text.len() + entry.len() > MAX_BYTES {
            text.push_str("[More guidance was omitted: the files pass 32 KiB in total.]\n");
            break;
        }
        text.push_str(&entry);
        if scope.is_some() {
            project.push(name);
        }
    }
    (text, project)
}

/// Each `AGENTS.md` strictly beneath the workspace on the way to `location`,
/// outermost first, labeled as the model receives it, and redacted by
/// `redactor` before it is cut.
pub(super) fn nested(
    workspace: &Workspace,
    location: &Location,
    exclusions: &Exclusions,
    redactor: &Redactor,
) -> Vec<(PathBuf, String)> {
    if !location.inside() {
        return Vec::new();
    }
    let mut dirs: Vec<&Path> = location
        .directory()
        .ancestors()
        .take_while(|dir| *dir != workspace.root() && dir.starts_with(workspace.root()))
        .collect();
    dirs.reverse();
    dirs.into_iter()
        .filter_map(|dir| {
            let file = dir.join(FILE);
            let content = permitted(&file, Some(workspace.root()), exclusions)?;
            let scope = dir.strip_prefix(workspace.root()).unwrap_or(dir);
            let mut entry = redactor
                .redact(&labeled(&shown(scope), Some(scope), &content))
                .into_owned();
            if entry.len() > MAX_BYTES {
                let cut = entry.floor_char_boundary(MAX_BYTES);
                entry.truncate(cut);
                entry.push_str("\n[The rest of this guidance was cut at 32 KiB.]\n\n");
            }
            Some((file, entry))
        })
        .collect()
}

/// The text of the guidance `file`, when it resolves to a regular file inside
/// `within`, if set, and no exclusion names the file or what it resolves to.
fn permitted(file: &Path, within: Option<&Path>, exclusions: &Exclusions) -> Option<String> {
    let resolved = fs::canonicalize(file).ok()?;
    let allowed = fs::metadata(&resolved).is_ok_and(|metadata| metadata.is_file())
        && within.is_none_or(|dir| resolved.starts_with(dir))
        && !exclusions.excludes(file)
        && !exclusions.excludes(&resolved);
    allowed
        .then(|| fs::read_to_string(&resolved).ok())
        .flatten()
}

/// The file's name relative to `scope`'s repository or workspace.
fn shown(scope: &Path) -> String {
    if scope.as_os_str().is_empty() {
        FILE.to_owned()
    } else {
        format!("{}/{FILE}", scope.display())
    }
}

fn labeled(name: &str, scope: Option<&Path>, content: &str) -> String {
    let end = if content.ends_with('\n') { "" } else { "\n" };
    let applies = match scope {
        None => {
            return format!(
                "The user's own guidance from {name} (applies to every project):\n{content}{end}\n"
            );
        }
        Some(scope) if scope.as_os_str().is_empty() => "the whole repository".to_owned(),
        Some(scope) => format!("{}/", scope.display()),
    };
    format!("Repository guidance from {name} (applies to {applies}):\n{content}{end}\n")
}
