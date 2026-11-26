//! The catalog a session reads, and `openclank models refresh`, which saves
//! OpenRouter's list of models in the data directory, where every later
//! catalog reads it. Nothing else fetches it: OpenClank reaches OpenRouter's
//! list only when asked.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use openclank_core::redact::Redactor;
use openclank_providers::catalog::{Catalog, CatalogEntry, CatalogError, RefreshError, download};

use crate::{connect, filesystem, launch, paths, report};

/// The refreshed list's file in the data directory.
const REFRESHED: &str = "catalog/openrouter.json";

/// What `openclank models` does.
#[derive(Debug, clap::Subcommand)]
pub(crate) enum Action {
    /// Downloads OpenRouter's list of models, with their prices and limits,
    /// for every later session.
    Refresh,
}

/// Why the catalog cannot be read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LoadError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("reading {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error(
        "{}: {source}; run `openclank models refresh` again, or delete the file",
        path.display()
    )]
    Refreshed { path: PathBuf, source: CatalogError },
}

/// Why the list was not refreshed.
#[derive(Debug, thiserror::Error)]
enum RefreshFailure {
    #[error("no data directory: set OPENCLANK_DATA_DIR")]
    NoDataDir,
    #[error(transparent)]
    Proxy(#[from] openclank_providers::ProxyError),
    #[error("starting the runtime: {0}")]
    Runtime(io::Error),
    #[error(transparent)]
    Download(#[from] RefreshError),
    #[error(transparent)]
    Listing(CatalogError),
    #[error("saving {}: {source}", path.display())]
    Save { path: PathBuf, source: io::Error },
}

/// The catalog as it ships, with the list refreshed into `data`, if any,
/// and the user's `entries` over both.
pub(crate) fn load(data: Option<&Path>, entries: Vec<CatalogEntry>) -> Result<Catalog, LoadError> {
    let mut catalog = Catalog::seed()?;
    if let Some(path) = data.map(|data| data.join(REFRESHED)) {
        match fs::read_to_string(&path) {
            Ok(listing) => {
                catalog = catalog
                    .with_openrouter(&listing)
                    .map_err(|source| LoadError::Refreshed { path, source })?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(LoadError::Read { path, source }),
        }
    }
    Ok(catalog.with_entries(entries))
}

/// Runs `openclank models` and returns its exit code.
pub(crate) fn main(action: &Action) -> ExitCode {
    let Action::Refresh = action;
    match refresh() {
        Ok(path) => {
            let line = format!("Saved OpenRouter's list of models to {}.\n", path.display());
            // The exit code says it was saved even when stdout is closed.
            let _ = io::stdout().lock().write_all(line.as_bytes());
            ExitCode::SUCCESS
        }
        Err(error) => {
            report::failure(&error, &Redactor::new());
            ExitCode::FAILURE
        }
    }
}

/// Downloads the list, checks that the catalog reads it, and saves it.
fn refresh() -> Result<PathBuf, RefreshFailure> {
    let data = paths::data_dir().ok_or(RefreshFailure::NoDataDir)?;
    let proxy = connect::proxy()?;
    let runtime = launch::runtime().map_err(RefreshFailure::Runtime)?;
    let listing = runtime.block_on(download(&proxy))?;
    Catalog::seed()
        .and_then(|catalog| catalog.with_openrouter(&listing))
        .map_err(RefreshFailure::Listing)?;
    let path = data.join(REFRESHED);
    save(&path, listing.as_bytes()).map_err(|source| RefreshFailure::Save {
        path: path.clone(),
        source,
    })?;
    Ok(path)
}

fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        filesystem::create_data_directory(dir)?;
    }
    filesystem::replace_whole(path, bytes, |staged| {
        OpenOptions::new().write(true).create_new(true).open(staged)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::Scratch;

    const LISTING: &str = r#"{"data": [{"id": "vendor/fresh", "name": "Fresh",
        "context_length": 4096, "pricing": {"prompt": "0", "completion": "0"}}]}"#;

    #[test]
    fn a_refreshed_list_joins_the_catalog_under_the_users_entries() {
        let data = Scratch::created("models");
        let fresh = "openrouter/vendor/fresh".parse().unwrap();
        assert!(
            load(Some(&data), Vec::new())
                .unwrap()
                .entry(&fresh)
                .is_none()
        );
        save(&data.join(REFRESHED), LISTING.as_bytes()).unwrap();
        assert_eq!(
            load(Some(&data), Vec::new())
                .unwrap()
                .entry(&fresh)
                .unwrap()
                .context,
            4096
        );
        assert!(load(None, Vec::new()).unwrap().entry(&fresh).is_none());
    }

    #[test]
    fn a_damaged_list_names_its_file_and_the_way_out() {
        let data = Scratch::created("models");
        save(&data.join(REFRESHED), b"<html>").unwrap();
        let error = load(Some(&data), Vec::new()).unwrap_err().to_string();
        assert!(error.contains("openrouter.json"), "{error}");
        assert!(error.contains("openclank models refresh"), "{error}");
    }
}
