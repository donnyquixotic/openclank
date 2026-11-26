//! The files the tools treat as secret: the built-in names, which nothing
//! removes, and the patterns project configuration adds. A pattern reads as
//! a `.gitignore` line, relative to the directory holding the `.openclank`
//! folder it came from, and covers everything beneath a directory it names.

use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::matches_builtin_secret_name;

/// The built-in secret names and the configured patterns.
#[derive(Clone, Debug, Default)]
pub struct Exclusions {
    configured: Vec<Gitignore>,
    /// Each root with its patterns, as added.
    added: Vec<(PathBuf, Vec<String>)>,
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
        self.added.push((root.to_owned(), patterns.to_vec()));
        Ok(())
    }

    /// Covers the same paths beneath `to` as beneath `from`, for a checkout
    /// of the repository at `from`: each pattern added under it is added
    /// again under the same folder of `to`, and still covers `from`.
    ///
    /// # Errors
    ///
    /// Returns the error of a pattern that is not a valid glob, which
    /// [`Exclusions::add`] took before.
    pub fn also_under(&mut self, from: &Path, to: &Path) -> Result<(), ignore::Error> {
        let moved: Vec<(PathBuf, Vec<String>)> = self
            .added
            .iter()
            .filter_map(|(root, patterns)| {
                let within = root.strip_prefix(from).ok()?;
                Some((to.join(within), patterns.clone()))
            })
            .collect();
        for (root, patterns) in moved {
            self.add(&root, &patterns)?;
        }
        Ok(())
    }

    /// Whether the absolute `path` is secret: a built-in name is any of its
    /// components, or a configured pattern names it or a directory above it.
    #[must_use]
    pub fn excludes(&self, path: &Path) -> bool {
        matches_builtin_secret_name(path)
            || self.configured.iter().any(|set| {
                path.starts_with(set.path())
                    && set.matched_path_or_any_parents(path, false).is_ignore()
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
    fn a_checkout_is_covered_as_the_repository_is_and_the_repository_still_is() {
        let mut exclusions = configured(&["/config/production.json"]);
        exclusions
            .also_under(
                Path::new("/repo"),
                Path::new("/repo/.openclank/worktrees/w"),
            )
            .unwrap();
        assert!(exclusions.excludes(Path::new("/repo/config/production.json")));
        assert!(exclusions.excludes(Path::new(
            "/repo/.openclank/worktrees/w/config/production.json"
        )));
        assert!(!exclusions.excludes(Path::new("/repo/.openclank/worktrees/w/config/dev.json")));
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
