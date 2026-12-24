//! The files the tools treat as secret: the built-in names, which nothing
//! removes, and the patterns project configuration adds. A pattern reads as
//! a `.gitignore` line, relative to the directory holding the `.openclank`
//! folder it came from, and covers everything beneath a directory it names.

use std::path::Path;

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::matches_builtin_secret_name;

/// The built-in secret names and the configured patterns.
#[derive(Clone, Debug, Default)]
pub struct Exclusions {
    configured: Vec<Gitignore>,
}

impl Exclusions {
    /// Adds `patterns`, relative to `root`.
    ///
    /// # Errors
    ///
    /// Returns the error of a pattern that is not a valid glob.
    pub fn add(&mut self, root: &Path, patterns: &[String]) -> Result<(), ignore::Error> {
        if patterns.is_empty() {
            return Ok(());
        }
        let mut builder = GitignoreBuilder::new(root);
        builder.case_insensitive(true)?;
        for pattern in patterns {
            builder.add_line(None, pattern)?;
        }
        self.configured.push(builder.build()?);
        Ok(())
    }

    /// Puts back the patterns `last` held relative to `root` in place of
    /// those here.
    pub(super) fn keep(&mut self, root: &Path, last: &Self) {
        self.configured.retain(|set| set.path() != root);
        let kept = last.configured.iter().filter(|set| set.path() == root);
        self.configured.extend(kept.cloned());
    }

    /// Whether the absolute `path` is secret: a built-in name is any of its
    /// components, or a configured pattern names it or a directory above it.
    #[must_use]
    pub fn excludes(&self, path: &Path) -> bool {
        self.names(path, false)
    }

    /// Whether the absolute `path`, a directory, is secret: as
    /// [`excludes`](Self::excludes) says, and also by a pattern that ends in
    /// `/`, which names directories alone.
    pub(crate) fn excludes_directory(&self, path: &Path) -> bool {
        self.names(path, true)
    }

    fn names(&self, path: &Path, directory: bool) -> bool {
        matches_builtin_secret_name(path)
            || self.configured.iter().any(|set| {
                path.starts_with(set.path())
                    && set.matched_path_or_any_parents(path, directory).is_ignore()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured(patterns: &[&str]) -> Exclusions {
        let mut exclusions = Exclusions::default();
        let patterns: Vec<String> = patterns.iter().map(|&p| p.to_owned()).collect();
        exclusions.add(Path::new("/repo"), &patterns).unwrap();
        exclusions
    }

    #[test]
    fn built_in_names_are_excluded_anywhere() {
        let exclusions = Exclusions::default();
        assert!(exclusions.excludes(Path::new("/repo/app/.env")));
        assert!(exclusions.excludes(Path::new("/work/user/.ssh/config")));
        assert!(!exclusions.excludes(Path::new("/repo/.env.example")));
    }

    #[test]
    fn configured_patterns_read_as_gitignore_lines_under_their_root() {
        let exclusions = configured(&["*.p12", "secrets/", "/config/prod.yaml"]);
        assert!(exclusions.excludes(Path::new("/repo/certs/client.P12")));
        assert!(exclusions.excludes(Path::new("/repo/deploy/secrets/token")));
        assert!(exclusions.excludes(Path::new("/repo/config/prod.yaml")));
        assert!(!exclusions.excludes(Path::new("/repo/src/config/prod.yaml")));
        assert!(!exclusions.excludes(Path::new("/elsewhere/client.p12")));
    }

    #[test]
    fn an_invalid_pattern_is_an_error() {
        let mut exclusions = Exclusions::default();
        assert!(
            exclusions
                .add(Path::new("/repo"), &["{a".to_owned()])
                .is_err()
        );
    }
}
