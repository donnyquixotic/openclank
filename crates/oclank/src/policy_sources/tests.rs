//! Collection fixtures pin exact scope selection, safe absence and ordinary file semantics.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use oclank_core::permissions::MAX_POLICY_SOURCE_BYTES;

use super::*;
use crate::fixture::Scratch;

struct Fixture {
    root: Scratch,
    data: PathBuf,
    repository: String,
    worktree: String,
}

impl Fixture {
    fn new() -> Self {
        let root = Scratch::created("policy-source-collection");
        let data = root.join("data");
        fs::create_dir(&data).unwrap();
        let data = fs::canonicalize(data).unwrap();
        let repository = root.join("repo");
        let worktree = root.join("branch");
        fs::create_dir(&repository).unwrap();
        fs::create_dir(&worktree).unwrap();
        Self {
            repository: fs::canonicalize(repository)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
            worktree: fs::canonicalize(worktree)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
            root,
            data,
        }
    }

    fn scope(&self) -> Scope<'_> {
        Scope {
            repository: &self.repository,
            worktree: &self.worktree,
        }
    }

    fn paths(&self) -> [PathBuf; 4] {
        let key = ContentHash::of(self.repository.as_bytes());
        [
            self.data.join("rules/global.toml"),
            self.data.join(format!("rules/{}.toml", key.as_str())),
            self.data
                .join(format!("rules/{}.project.toml", key.as_str())),
            Path::new(&self.worktree).join(".oclank/config.toml"),
        ]
    }

    fn populate(&self) {
        for (index, path) in self.paths().iter().enumerate() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("source {index}")).unwrap();
        }
    }
}

#[derive(Default)]
struct Observed {
    reads: RefCell<BTreeMap<PathBuf, usize>>,
    refused: Option<PathBuf>,
}

#[test]
fn grant_collection_reads_only_the_three_other_sources_once() {
    let fixture = Fixture::new();
    fixture.populate();
    let observed = Observed::default();
    let sources = Collected::selected(
        &observed,
        &fixture.data,
        Some(&fixture.scope()),
        Selection::WithoutRepository,
    )
    .unwrap();
    assert!(sources.get(SourceKind::Repository).is_none());
    assert_eq!(observed.reads.borrow().len(), 3);
    assert!(!observed.reads.borrow().contains_key(&fixture.paths()[1]));
    assert!(observed.reads.borrow().values().all(|count| *count == 1));
}

impl Filesystem for Observed {
    fn kind(&self, path: &Path, follow: bool) -> io::Result<Kind> {
        if self.refused.as_deref() == Some(path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "fixture-secret-never-display",
            ));
        }
        native::Native.kind(path, follow)
    }
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        native::Native.canonicalize(path)
    }
    fn read(&self, path: &Path, follow: bool) -> io::Result<Vec<u8>> {
        *self
            .reads
            .borrow_mut()
            .entry(path.to_path_buf())
            .or_default() += 1;
        native::Native.read(path, follow)
    }
}

#[test]
fn selected_sources_are_read_once_without_creating_a_store() {
    let fixture = Fixture::new();
    let empty = Collected::read(&fixture.data, Some(&fixture.scope())).unwrap();
    for kind in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ] {
        assert!(empty.get(kind).is_none());
    }
    assert_eq!(fs::read_dir(&fixture.data).unwrap().count(), 0);
    fixture.populate();
    fs::write(fixture.data.join("rules/unselected.toml"), "ignore").unwrap();
    let observed = Observed::default();
    let sources = Collected::with(&observed, &fixture.data, Some(&fixture.scope())).unwrap();
    for (index, kind) in [
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            sources.get(kind),
            Some(format!("source {index}").as_bytes())
        );
    }
    assert_eq!(observed.reads.borrow().len(), 4);
    assert!(observed.reads.borrow().values().all(|count| *count == 1));
    assert!(!fixture.data.join("bindings").exists());
    assert_eq!(fs::read_dir(fixture.data.join("rules")).unwrap().count(), 4);
}

#[test]
fn unbound_selects_global_only_and_plain_scope_can_contain_data() {
    let fixture = Fixture::new();
    fixture.populate();
    let observed = Observed::default();
    let sources = Collected::with(&observed, &fixture.data, None).unwrap();
    assert_eq!(
        sources.get(SourceKind::Global),
        Some(b"source 0".as_slice())
    );
    assert!(sources.get(SourceKind::Repository).is_none());
    assert!(sources.get(SourceKind::Baseline).is_none());
    assert!(sources.get(SourceKind::Project).is_none());
    assert_eq!(observed.reads.borrow().len(), 1);
    let root = fs::canonicalize(&fixture.root).unwrap();
    let scope = Scope {
        repository: root.to_str().unwrap(),
        worktree: root.to_str().unwrap(),
    };
    assert!(Collected::read(&fixture.data, Some(&scope)).is_ok());
}

#[test]
fn empty_is_present_and_source_reads_stop_at_the_raw_bound() {
    let fixture = Fixture::new();
    fixture.populate();
    let global = &fixture.paths()[0];
    fs::write(global, "").unwrap();
    assert_eq!(
        Collected::read(&fixture.data, None)
            .unwrap()
            .get(SourceKind::Global),
        Some(b"".as_slice())
    );
    fs::write(global, vec![b'x'; MAX_POLICY_SOURCE_BYTES]).unwrap();
    assert_eq!(
        Collected::read(&fixture.data, None)
            .unwrap()
            .get(SourceKind::Global)
            .unwrap()
            .len(),
        MAX_POLICY_SOURCE_BYTES
    );
    fs::write(global, vec![b'x'; MAX_POLICY_SOURCE_BYTES + 100]).unwrap();
    assert_eq!(
        native::Native.read(global, true).unwrap().len(),
        MAX_POLICY_SOURCE_BYTES + 1
    );
    assert!(matches!(
        Collected::read(&fixture.data, None),
        Err(ReadError {
            kind: SourceKind::Global,
            problem: ReadProblem::TooLarge
        })
    ));
}

#[test]
fn lookup_errors_and_wrong_kinds_never_become_absent() {
    let fixture = Fixture::new();
    fixture.populate();
    for (path, kind) in fixture.paths().into_iter().zip([
        SourceKind::Global,
        SourceKind::Repository,
        SourceKind::Baseline,
        SourceKind::Project,
    ]) {
        let fs = Observed {
            refused: Some(path.clone()),
            ..Observed::default()
        };
        let error = Collected::with(&fs, &fixture.data, Some(&fixture.scope()))
            .err()
            .unwrap();
        assert_eq!(
            error,
            ReadError {
                kind,
                problem: ReadProblem::Io(io::ErrorKind::PermissionDenied)
            }
        );
        assert!(!error.to_string().contains("fixture-secret"));
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(Collected::read(&fixture.data, Some(&fixture.scope())).is_err());
        fs::remove_dir(&path).unwrap();
        fs::write(path, "restored").unwrap();
    }
    fs::remove_dir_all(fixture.data.join("rules")).unwrap();
    fs::write(fixture.data.join("rules"), "not a directory").unwrap();
    assert!(Collected::read(&fixture.data, None).is_err());
}

#[cfg(unix)]
mod links;
