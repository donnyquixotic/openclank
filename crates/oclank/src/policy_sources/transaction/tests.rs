//! Every failure cut preserves a whole target; success implies durable bytes and names.

use super::*;

mod model;
mod native;
use model::{Fault, Model, Op};

fn scope() -> Scope<'static> {
    Scope {
        repository: "/repo",
        worktree: "/work",
    }
}
fn target() -> PathBuf {
    Path::new("/data/rules").join(format!("{}.toml", ContentHash::of(b"/repo").as_str()))
}
const OLD: &[u8] = b"version=1\n# old complete document\n";
const NEW: &[u8] = b"version=1\n# new complete document\n";

fn replace(fs: &Model) -> Result<(), TransactionError> {
    Transaction::open(fs, Path::new("/data"), &scope(), Target::Repository)?.replace(NEW)
}

#[test]
fn publication_fault_and_power_loss_sweeps_keep_complete_documents() {
    let good = Model::new();
    good.put(&target(), OLD, true);
    replace(&good).unwrap();
    let events = good.events();
    assert_eq!(good.crash_bytes(&target()).as_deref(), Some(NEW));
    for fault in [Fault::Fail, Fault::Stop] {
        for (cut, event) in events.iter().enumerate() {
            let fs = Model::new();
            fs.put(&target(), OLD, true);
            fs.plan(cut, fault);
            assert!(replace(&fs).is_err(), "cut {cut}: {event:?}");
            assert!(fs.unlocked());
            assert!(matches!(fs.bytes(&target()).as_deref(), Some(OLD | NEW)));
            assert!(matches!(
                fs.crash_bytes(&target()).as_deref(),
                Some(OLD | NEW)
            ));
        }
    }
    let write = events.iter().position(|event| *event == Op::Write).unwrap();
    for keep in 0..NEW.len() {
        let fs = Model::new();
        fs.put(&target(), OLD, true);
        fs.plan(write, Fault::Tear(keep));
        assert!(replace(&fs).is_err());
        assert_eq!(fs.crash_bytes(&target()).as_deref(), Some(OLD));
        assert!(fs.unlocked());
    }
}

#[test]
fn a_failed_parent_sync_is_repeated_for_the_visible_rules_name() {
    let good = Model::new();
    replace(&good).unwrap();
    let events = good.events();
    let parent = events
        .iter()
        .rposition(|event| *event == Op::DirectorySync(PathBuf::from("/data")))
        .unwrap();
    let fs = Model::new();
    fs.plan(parent, Fault::Fail);
    assert!(replace(&fs).is_err());
    assert!(!fs.events().contains(&Op::Lock));
    assert!(fs.kind(Path::new("/data/rules"), false).is_ok());
    fs.retry();
    replace(&fs).unwrap();
    assert!(
        fs.events()
            .contains(&Op::DirectorySync(PathBuf::from("/data")))
    );
    assert_eq!(fs.crash_bytes(&target()).as_deref(), Some(NEW));
}

#[test]
fn already_visible_reuse_syncs_file_and_directory_before_success() {
    let fs = Model::new();
    fs.put(&target(), NEW, false);
    assert!(fs.crash_bytes(&target()).is_none());
    let transaction =
        Transaction::open(&fs, Path::new("/data"), &scope(), Target::Repository).unwrap();
    assert_eq!(transaction.original(), Some(NEW));
    transaction.reuse().unwrap();
    let events = fs.events();
    assert_eq!(events.iter().filter(|event| **event == Op::Read).count(), 1);
    assert!(events.contains(&Op::ExistingSync));
    assert!(!events.contains(&Op::Create));
    assert_eq!(fs.crash_bytes(&target()).as_deref(), Some(NEW));
    for cut in 0..events.len() {
        let fs = Model::new();
        fs.put(&target(), NEW, false);
        fs.plan(cut, Fault::Fail);
        let result = Transaction::open(&fs, Path::new("/data"), &scope(), Target::Repository)
            .and_then(Transaction::reuse);
        assert!(result.is_err());
        assert!(fs.unlocked());
    }
}

#[test]
fn busy_lock_waits_fifty_milliseconds_and_stops_at_five_seconds() {
    let fs = Model::new();
    fs.busy();
    assert!(matches!(
        Transaction::open(&fs, Path::new("/data"), &scope(), Target::Repository),
        Err(TransactionError::LockBusy)
    ));
    assert_eq!(fs.waits(), vec![Duration::from_millis(50); 100]);
    assert!(!fs.events().contains(&Op::Read));
    assert!(fs.unlocked());
}
