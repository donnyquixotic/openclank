use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use oclank_core::record::{
    Inspected, Inspector, LockAttempt, NewSession, OpenError, ParentRef, Writer, open,
};
use oclank_core::redact::Redactor;

use super::*;
use crate::fixture::Scratch;
use crate::store::FileSystem;

struct Fixture {
    _scratch: Scratch,
    data: PathBuf,
    effects: Arc<dyn Effects>,
    redactor: Arc<Redactor>,
    binding: Binding,
}

impl Fixture {
    fn new() -> Self {
        let scratch = Scratch::created("session-selection");
        let data = scratch.join("data");
        fs::create_dir_all(data.join("sessions")).unwrap();
        Self {
            binding: Binding::Plain(scratch.join("work").to_str().unwrap().into()),
            _scratch: scratch,
            data,
            effects: Arc::new(FileSystem),
            redactor: Arc::new(Redactor::new()),
        }
    }

    fn session(&self, parent: Option<ParentRef>) -> Layout {
        let id = SessionId::generate();
        let layout = Layout::new(self.data.join("sessions").join(id.to_string()));
        let mut session: NewSession = self.binding.clone().session(id);
        session.parent = parent;
        drop(
            Writer::create(
                Arc::clone(&self.effects),
                Arc::clone(&self.redactor),
                layout.clone(),
                session,
            )
            .unwrap(),
        );
        layout
    }

    fn header(layout: &Layout, change: impl FnOnce(&mut Header)) {
        let mut record: Record =
            serde_json::from_slice(&fs::read(layout.segment(1)).unwrap()).unwrap();
        let RecordBody::Header(header) = &mut record.body else {
            panic!("fixture header")
        };
        change(header);
        let mut bytes = serde_json::to_vec(&record).unwrap();
        bytes.push(b'\n');
        fs::write(layout.segment(1), bytes).unwrap();
    }

    fn latest(&self) -> Result<Layout, Error> {
        latest(self.effects.as_ref(), &self.data, &self.binding)
    }
}

struct NoInspection;
impl Inspector for NoInspection {
    fn inspect(&self, _: &str) -> Inspected {
        panic!("selection performs no effect inspection")
    }
}

#[test]
fn explicit_roots_are_read_only_and_children_are_rejected_before_recovery() {
    let f = Fixture::new();
    let layout = f.session(None);
    let before = fs::read(layout.segment(1)).unwrap();
    assert!(root(f.effects.as_ref(), &layout).is_ok());
    assert_eq!(fs::read(layout.segment(1)).unwrap(), before);
    let child = f.session(Some(ParentRef {
        session: root(f.effects.as_ref(), &layout).unwrap().session,
        op: Seq(9),
    }));
    let mut bytes = fs::read(child.segment(1)).unwrap();
    bytes.extend_from_slice(b"{torn");
    fs::write(child.segment(1), &bytes).unwrap();
    let lock = fs::read(child.lock()).unwrap();
    let refused = crate::policy_sources::resume::recover(
        &f.effects,
        &f.redactor,
        &child,
        &f.data,
        &NoInspection,
        |_| panic!("child rejection loads no sources"),
    );
    assert!(matches!(
        refused,
        Err(crate::policy_sources::resume::RecoverError::Selection(
            Error::Child
        ))
    ));
    assert_eq!(fs::read(child.segment(1)).unwrap(), bytes, "no repair");
    assert_eq!(fs::read(child.lock()).unwrap(), lock, "no writer");
    assert!(!f.data.join("rules").exists());
}

#[test]
fn continue_uses_uuid_order_and_only_first_headers_of_matching_roots() {
    let f = Fixture::new();
    let old = f.session(None);
    Fixture::header(&old, |header| {
        header.created_at = "2099-01-01T00:00:00.000Z".into();
    });
    let newest = f.session(None);
    Fixture::header(&newest, |header| {
        header.created_at = "2000-01-01T00:00:00.000Z".into();
    });
    fs::write(newest.segment(2), b"corrupt later segment\n").unwrap();
    f.session(Some(ParentRef {
        session: root(f.effects.as_ref(), &newest).unwrap().session,
        op: Seq(9),
    }));
    let other = f.session(None);
    Fixture::header(&other, |header| header.worktree.push_str("-elsewhere"));
    let other_repository = f.session(None);
    Fixture::header(&other_repository, |header| {
        header.repository.push_str("-elsewhere");
    });
    let before = fs::read(newest.segment(1)).unwrap();
    assert_eq!(f.latest().unwrap(), newest);
    assert_eq!(fs::read(newest.segment(1)).unwrap(), before);
    let unbound = match &f.binding {
        Binding::Plain(path) => Binding::Unbound(path.clone()),
        _ => unreachable!("plain fixture"),
    };
    assert_eq!(
        latest(f.effects.as_ref(), &f.data, &unbound).unwrap(),
        newest
    );
}

#[test]
fn unreadable_first_headers_are_skipped_without_repairing_them() {
    let f = Fixture::new();
    let root = f.session(None);
    let malformed = f.session(None);
    fs::write(malformed.segment(1), b"not a header\n").unwrap();
    let oversized = f.session(None);
    let bytes = vec![b'x'; MAX_LINE_BYTES + 10];
    fs::write(oversized.segment(1), &bytes).unwrap();
    let incomplete = f.session(None);
    let mut torn = fs::read(incomplete.segment(1)).unwrap();
    torn.pop();
    fs::write(incomplete.segment(1), &torn).unwrap();
    let mismatched = f.session(None);
    Fixture::header(&mismatched, |header| header.session = SessionId::generate());
    let missing = f.session(None);
    fs::remove_file(missing.segment(1)).unwrap();
    assert_eq!(f.latest().unwrap(), root);
    assert_eq!(fs::read(oversized.segment(1)).unwrap(), bytes);
    assert_eq!(fs::read(incomplete.segment(1)).unwrap(), torn);
    assert!(!missing.segment(1).exists());
}

#[test]
fn invalid_header_metadata_is_rejected_without_writes_and_skipped_in_selection() {
    let f = Fixture::new();
    let valid = f.session(None);
    for (field, value) in [
        ("seq", serde_json::json!(2)),
        ("first_seq", serde_json::json!(2)),
        ("segment", serde_json::json!(2)),
        ("previous", serde_json::json!("records-000000.jsonl")),
        (
            "session",
            serde_json::json!("00000000-0000-4000-8000-000000000000"),
        ),
    ] {
        let mut invalid = f.session(None);
        let mut record: serde_json::Value =
            serde_json::from_slice(&fs::read(invalid.segment(1)).unwrap()).unwrap();
        record[field] = value;
        if field == "session" {
            let renamed = f
                .data
                .join("sessions")
                .join(record[field].as_str().unwrap());
            fs::rename(invalid.dir(), &renamed).unwrap();
            invalid = Layout::new(renamed);
        }
        let mut bytes = serde_json::to_vec(&record).unwrap();
        bytes.push(b'\n');
        fs::write(invalid.segment(1), &bytes).unwrap();
        let lock = fs::read(invalid.lock()).unwrap();
        assert!(matches!(
            root(f.effects.as_ref(), &invalid),
            Err(Error::InvalidHeader)
        ));
        assert_eq!(f.latest().unwrap(), valid);
        assert_eq!(fs::read(invalid.segment(1)).unwrap(), bytes);
        assert_eq!(fs::read(invalid.lock()).unwrap(), lock);
    }
}

#[test]
fn locked_or_corrupt_winner_is_never_replaced_with_an_older_session() {
    let f = Fixture::new();
    f.session(None);
    let winner = f.session(None);
    let LockAttempt::Held(guard) = f.effects.try_lock(&winner.lock(), "fixture owner").unwrap()
    else {
        panic!("fixture lock")
    };
    assert_eq!(f.latest().unwrap(), winner);
    assert!(matches!(
        open(
            Arc::clone(&f.effects),
            Arc::clone(&f.redactor),
            winner.clone()
        ),
        Err(OpenError::InUse { .. })
    ));
    drop(guard);
    fs::write(winner.segment(2), b"corrupt\n").unwrap();
    assert_eq!(f.latest().unwrap(), winner);
    assert!(matches!(
        open(Arc::clone(&f.effects), Arc::clone(&f.redactor), winner),
        Err(OpenError::Corrupt { .. })
    ));
}

#[test]
fn a_newer_schema_winner_is_selected_for_the_locked_openers_refusal() {
    let f = Fixture::new();
    f.session(None);
    let winner = f.session(None);
    Fixture::header(&winner, |header| header.schema = u32::MAX);
    assert_eq!(f.latest().unwrap(), winner);
    assert!(matches!(
        open(Arc::clone(&f.effects), Arc::clone(&f.redactor), winner),
        Err(OpenError::NewerSchema { .. })
    ));
}

#[test]
fn missing_sessions_and_directory_errors_are_distinct_and_create_nothing() {
    let f = Fixture::new();
    assert!(matches!(f.latest(), Err(Error::NoSession)));
    let absent = f.data.join("absent");
    assert!(matches!(
        latest(f.effects.as_ref(), &absent, &f.binding),
        Err(Error::NoSession)
    ));
    assert!(!absent.exists());
    fs::remove_dir(f.data.join("sessions")).unwrap();
    fs::write(f.data.join("sessions"), b"not a directory").unwrap();
    assert!(matches!(f.latest(), Err(Error::Io(_))));
    assert_eq!(
        fs::read(f.data.join("sessions")).unwrap(),
        b"not a directory"
    );
    let layout = Layout::new(absent.join(SessionId::generate().to_string()));
    assert!(matches!(
        root(f.effects.as_ref(), &layout),
        Err(Error::Io(_))
    ));
    assert!(!absent.exists());
}
