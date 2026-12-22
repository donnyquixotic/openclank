//! The names Tab may complete an `@path` with: one directory's entries, only
//! those a message can attach and the tools read without asking.

use std::fs;

use super::{Location, Workspace};
use crate::permissions::Exclusions;

/// The most matching names looked up in one directory, so a huge one can't
/// hold up a key; those past it are left out.
const MAX_ENTRIES: usize = 2_000;

impl Workspace {
    /// The names in `directory`, written as in an `@path` up to its last
    /// `/`, that start with `prefix`, sorted, a directory's with a `/` after
    /// it. A name `exclusions` exclude is left out as if it weren't there,
    /// and so is one with whitespace, which ends an `@path`, and, unless
    /// `prefix` starts with a dot, one that does. A directory outside the
    /// workspace or that can't be read has none.
    #[must_use]
    pub fn entries(&self, directory: &str, prefix: &str, exclusions: &Exclusions) -> Vec<String> {
        let entries = self
            .locate(directory)
            .ok()
            .filter(Location::inside)
            .and_then(|location| fs::read_dir(location.path()).ok());
        let mut names: Vec<String> = entries
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| {
                name.starts_with(prefix)
                    && (prefix.starts_with('.') || !name.starts_with('.'))
                    && !name.contains(char::is_whitespace)
            })
            .take(MAX_ENTRIES)
            .filter_map(|name| self.entry(directory, name, exclusions))
            .collect();
        names.sort_unstable();
        names
    }

    /// `name` in `directory`, with a `/` after it for a directory; `None`
    /// when `exclusions` exclude it, or what it links to.
    fn entry(&self, directory: &str, mut name: String, exclusions: &Exclusions) -> Option<String> {
        let location = self.locate(&format!("{directory}{name}")).ok()?;
        if !location.path.is_dir() {
            return (!self.is_excluded(&location, exclusions)).then_some(name);
        }
        let excluded = exclusions.excludes_directory(&self.root.join(&location.requested))
            || exclusions.excludes_directory(&location.path);
        name.push('/');
        (!excluded).then_some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;
    use crate::workspace::plain;

    fn none() -> Exclusions {
        Exclusions::default()
    }

    #[test]
    fn entries_are_the_names_that_start_so_sorted_with_directories_marked() {
        let root = Scratch::new();
        for file in [
            "src/b.rs",
            "src/app.rs",
            "src/app/x.rs",
            "src/App.rs",
            "a b",
            ".github/x",
        ] {
            root.file(file, "");
        }
        let workspace = Workspace::open(&root, &[]).unwrap();
        let entries = |directory, prefix| workspace.entries(directory, prefix, &none());
        assert_eq!(entries("", ""), ["src/"]);
        assert_eq!(entries("", "."), [".github/"]);
        assert_eq!(
            entries("", "a"),
            [""; 0],
            "@ can't name a path with a space"
        );
        assert_eq!(entries("src/", "app"), ["app.rs", "app/"]);
        assert_eq!(entries("src/../src/", "b"), ["b.rs"]);
        let absolute = format!("{}/src/", plain(&root).display());
        assert_eq!(entries(&absolute, "b"), ["b.rs"]);
        assert_eq!(entries("gone/", ""), [""; 0]);
        assert_eq!(entries("src/b.rs/", ""), [""; 0]);
    }

    #[test]
    fn an_excluded_name_is_absent_wherever_it_is_named_from() {
        let root = Scratch::new();
        for file in [
            ".env",
            ".env.example",
            ".ssh/config",
            "secrets/token",
            "seen/notes",
        ] {
            root.file(file, "");
        }
        let workspace = Workspace::open(&root, &[]).unwrap();
        let mut exclusions = none();
        exclusions.add(&root, &["secrets/".to_owned()]).unwrap();
        let entries = |directory, prefix| workspace.entries(directory, prefix, &exclusions);
        assert_eq!(entries("", ".e"), [".env.example"]);
        assert_eq!(entries("", ".ssh"), [""; 0]);
        assert_eq!(entries("", "se"), ["seen/"]);
        for directory in [".ssh/", "secrets/"] {
            assert_eq!(entries(directory, ""), [""; 0], "{directory}");
        }
    }

    #[test]
    fn a_directory_outside_the_workspace_has_no_entries() {
        let root = Scratch::new();
        root.file("work/x.rs", "");
        root.file("beside/y.rs", "");
        let workspace = Workspace::open(&root.join("work"), &[]).unwrap();
        for directory in [
            "../",
            "../beside/",
            &format!("{}/beside/", plain(&root).display()),
        ] {
            assert_eq!(
                workspace.entries(directory, "", &none()),
                [""; 0],
                "{directory}"
            );
        }
        assert_eq!(workspace.entries("../work/", "", &none()), ["x.rs"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_named_but_not_listed_outside_the_workspace_and_hides_what_is_excluded() {
        use std::os::unix::fs::symlink;

        let root = Scratch::new();
        root.file("beside/y.rs", "");
        root.file("work/.env", "");
        root.file("work/.ssh/config", "");
        let work = root.join("work");
        symlink(root.join("beside"), work.join("out")).unwrap();
        symlink(work.join(".env"), work.join("settings")).unwrap();
        symlink(work.join(".ssh"), work.join("keys")).unwrap();
        let workspace = Workspace::open(&work, &[]).unwrap();
        assert_eq!(workspace.entries("", "", &none()), ["out/"]);
        assert_eq!(workspace.entries("out/", "", &none()), [""; 0]);
        // Listing here would tell that `.ssh` exists.
        assert_eq!(workspace.entries(".ssh/../", "", &none()), [""; 0]);
    }

    #[test]
    fn the_bound_counts_only_the_names_that_match() {
        let root = Scratch::new();
        for at in 0..=MAX_ENTRIES {
            root.file(&format!("f{at}"), "");
        }
        for at in 0..20 {
            root.file(&format!("g{at}"), "");
        }
        let workspace = Workspace::open(&root, &[]).unwrap();
        assert_eq!(workspace.entries("", "g", &none()).len(), 20);
        assert_eq!(workspace.entries("", "f", &none()).len(), MAX_ENTRIES);
    }
}
