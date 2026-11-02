//! An in-memory file system with the worst legal crash behavior.
//!
//! Bytes survive a crash only once their file was synced, and names only
//! once their directory was. A test counts the store's steps, stops or fails
//! it at any one of them, and reopens what `SimFs::crash` leaves.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use super::effects::{Effects, LockAttempt, StoreFile};

type Inode = usize;

#[derive(Clone, Debug, Default)]
struct Contents {
    live: Vec<u8>,
    durable: Vec<u8>,
}

/// What happens at the planned step.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Fault {
    /// That step returns an error and everything after it works.
    Fail,
    /// That step and all after it fail, as if the process died.
    Stop,
    /// A write persists this many bytes, then the process dies.
    TornWrite(usize),
}

#[derive(Debug, Default)]
struct State {
    inodes: Vec<Contents>,
    live_names: BTreeMap<PathBuf, Inode>,
    durable_names: BTreeMap<PathBuf, Inode>,
    locks: BTreeMap<PathBuf, String>,
    steps: usize,
    fault: Option<(usize, Fault)>,
    stopped: bool,
    clock: u64,
}

enum Step {
    Run,
    Tear(usize),
}

impl State {
    /// Counts one effect and applies any fault planned for it.
    fn step(&mut self) -> io::Result<Step> {
        if self.stopped {
            return Err(stopped());
        }
        let step = self.steps;
        self.steps += 1;
        match self.fault {
            Some((at, Fault::Fail)) if at == step => Err(io::Error::other("injected failure")),
            Some((at, Fault::Stop)) if at == step => {
                self.stopped = true;
                Err(stopped())
            }
            Some((at, Fault::TornWrite(keep))) if at == step => Ok(Step::Tear(keep)),
            _ => Ok(Step::Run),
        }
    }

    fn inode(&self, path: &Path) -> io::Result<Inode> {
        self.live_names
            .get(path)
            .copied()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    }
}

fn stopped() -> io::Error {
    io::Error::other("the process is gone")
}

/// A shared handle to a simulated file system.
#[derive(Clone, Debug, Default)]
pub(crate) struct SimFs {
    state: Arc<Mutex<State>>,
}

impl SimFs {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// How many effects have run, which bounds a crash-at-every-step loop.
    pub(crate) fn steps(&self) -> usize {
        self.state().steps
    }

    /// Plans `fault` for the step numbered `at`, counted from zero.
    pub(crate) fn plan(&self, at: usize, fault: Fault) {
        let mut state = self.state();
        state.steps = 0;
        state.fault = Some((at, fault));
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.state().stopped
    }

    /// The file system a restart finds: durable names with durable bytes,
    /// plus `keep_unsynced` more bytes of each file's unsynced tail.
    pub(crate) fn crash(&self, keep_unsynced: usize) -> Self {
        let state = self.state();
        let mut next = State::default();
        for (path, inode) in &state.durable_names {
            let Contents { live, durable } = &state.inodes[*inode];
            let extra = live.len().saturating_sub(durable.len()).min(keep_unsynced);
            let keep = if live.starts_with(durable) {
                live[..durable.len() + extra].to_vec()
            } else {
                durable.clone()
            };
            next.inodes.push(Contents {
                live: keep.clone(),
                durable: keep,
            });
            let new_inode = next.inodes.len() - 1;
            next.live_names.insert(path.clone(), new_inode);
            next.durable_names.insert(path.clone(), new_inode);
        }
        next.clock = state.clock;
        Self {
            state: Arc::new(Mutex::new(next)),
        }
    }

    /// Writes a file straight to durable state, for arranging a test.
    pub(crate) fn put(&self, path: &Path, bytes: &[u8]) {
        let mut state = self.state();
        state.inodes.push(Contents {
            live: bytes.to_vec(),
            durable: bytes.to_vec(),
        });
        let inode = state.inodes.len() - 1;
        state.live_names.insert(path.to_path_buf(), inode);
        state.durable_names.insert(path.to_path_buf(), inode);
    }

    pub(crate) fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let state = self.state();
        state
            .live_names
            .iter()
            .map(|(path, inode)| (path.clone(), state.inodes[*inode].live.clone()))
            .collect()
    }
}

struct SimFile {
    fs: SimFs,
    inode: Inode,
}

impl StoreFile for SimFile {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut state = self.fs.state();
        let inode = self.inode;
        match state.step()? {
            Step::Run => {
                state.inodes[inode].live.extend_from_slice(bytes);
                Ok(())
            }
            Step::Tear(keep) => {
                let contents = &mut state.inodes[inode];
                contents
                    .live
                    .extend_from_slice(&bytes[..keep.min(bytes.len())]);
                contents.durable.clone_from(&contents.live);
                state.stopped = true;
                Err(stopped())
            }
        }
    }

    fn size(&mut self) -> io::Result<u64> {
        let mut state = self.fs.state();
        state.step()?;
        Ok(state.inodes[self.inode].live.len() as u64)
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        let mut state = self.fs.state();
        state.step()?;
        let live = &mut state.inodes[self.inode].live;
        live.truncate(usize::try_from(len).unwrap());
        Ok(())
    }

    fn sync_data(&mut self) -> io::Result<()> {
        let mut state = self.fs.state();
        state.step()?;
        let contents = &mut state.inodes[self.inode];
        contents.durable.clone_from(&contents.live);
        Ok(())
    }
}

impl Effects for SimFs {
    fn now(&self) -> String {
        let mut state = self.state();
        state.clock += 1;
        format!("2026-11-03T09:00:00.{:03}Z", state.clock % 1000)
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let state = self.state();
        if state.stopped {
            return Err(stopped());
        }
        Ok(state.inodes[state.inode(path)?].live.clone())
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        let state = self.state();
        if state.stopped {
            return Err(stopped());
        }
        let names: BTreeSet<OsString> = state
            .live_names
            .keys()
            .filter(|path| path.parent() == Some(dir))
            .filter_map(|path| path.file_name().map(ToOwned::to_owned))
            .collect();
        Ok(names.into_iter().collect())
    }

    fn create_dir_all(&self, _dir: &Path) -> io::Result<()> {
        self.state().step().map(|_| ())
    }

    fn create(&self, path: &Path) -> io::Result<Box<dyn StoreFile>> {
        let mut state = self.state();
        state.step()?;
        state.inodes.push(Contents::default());
        let inode = state.inodes.len() - 1;
        state.live_names.insert(path.to_path_buf(), inode);
        drop(state);
        Ok(Box::new(SimFile {
            fs: self.clone(),
            inode,
        }))
    }

    fn open_append(&self, path: &Path) -> io::Result<Box<dyn StoreFile>> {
        let mut state = self.state();
        state.step()?;
        let inode = state.inode(path)?;
        drop(state);
        Ok(Box::new(SimFile {
            fs: self.clone(),
            inode,
        }))
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let mut state = self.state();
        state.step()?;
        let inode = state.inode(from)?;
        state.live_names.remove(from);
        state.live_names.insert(to.to_path_buf(), inode);
        Ok(())
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        let mut state = self.state();
        state.step()?;
        state.inode(path)?;
        state.live_names.remove(path);
        Ok(())
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        let mut state = self.state();
        state.step()?;
        let in_dir = |path: &PathBuf| path.parent() == Some(dir);
        state.durable_names.retain(|path, _| !in_dir(path));
        let live: Vec<_> = state
            .live_names
            .iter()
            .filter(|(path, _)| in_dir(path))
            .map(|(path, inode)| (path.clone(), *inode))
            .collect();
        state.durable_names.extend(live);
        Ok(())
    }

    fn try_lock(&self, path: &Path, owner: &str) -> io::Result<LockAttempt> {
        let mut state = self.state();
        if let Some(holder) = state.locks.get(path) {
            return Ok(LockAttempt::Busy {
                owner: holder.clone(),
            });
        }
        state.locks.insert(path.to_path_buf(), owner.to_owned());
        drop(state);
        Ok(LockAttempt::Held(Box::new(SimLock {
            fs: self.clone(),
            path: path.to_path_buf(),
        })))
    }
}

struct SimLock {
    fs: SimFs,
    path: PathBuf,
}

impl Drop for SimLock {
    fn drop(&mut self) {
        self.fs.state().locks.remove(&self.path);
    }
}

#[test]
fn a_crash_keeps_only_what_was_synced() {
    let fs = SimFs::new();
    let dir = Path::new("/d");
    let path = dir.join("f");
    let mut file = fs.create(&path).unwrap();
    file.write_all(b"synced").unwrap();
    file.sync_data().unwrap();
    assert!(
        fs.crash(0).snapshot().is_empty(),
        "the name was never synced"
    );

    fs.sync_dir(dir).unwrap();
    file.write_all(b"-unsynced").unwrap();
    assert_eq!(fs.crash(0).snapshot()[&path], b"synced");
    assert_eq!(fs.crash(3).snapshot()[&path], b"synced-un");
}

#[test]
fn a_rename_survives_a_crash_only_after_its_directory_sync() {
    let fs = SimFs::new();
    let dir = Path::new("/d");
    fs.put(&dir.join("a"), b"x");
    fs.rename(&dir.join("a"), &dir.join("b")).unwrap();
    assert!(fs.crash(0).snapshot().contains_key(&dir.join("a")));
    fs.sync_dir(dir).unwrap();
    let after = fs.crash(0).snapshot();
    assert!(after.contains_key(&dir.join("b")));
    assert!(!after.contains_key(&dir.join("a")));
}

#[test]
fn a_planned_stop_fails_that_step_and_every_later_one() {
    let fs = SimFs::new();
    let path = Path::new("/d/f");
    fs.plan(1, Fault::Stop);
    let mut file = fs.create(path).unwrap();
    assert!(file.write_all(b"x").is_err());
    assert!(fs.is_stopped());
    assert!(file.sync_data().is_err());
    assert_eq!(fs.steps(), 2, "steps stop counting with the process");
}

#[test]
fn a_planned_failure_passes_and_later_steps_work() {
    let fs = SimFs::new();
    let path = Path::new("/d/f");
    fs.plan(1, Fault::Fail);
    let mut file = fs.create(path).unwrap();
    assert!(file.write_all(b"x").is_err());
    assert!(file.write_all(b"y").is_ok());
    assert_eq!(fs.snapshot()[path], b"y");
}

#[test]
fn a_torn_write_persists_a_prefix_and_ends_the_process() {
    let fs = SimFs::new();
    let dir = Path::new("/d");
    let path = dir.join("f");
    let mut file = fs.create(&path).unwrap();
    fs.sync_dir(dir).unwrap();
    fs.plan(0, Fault::TornWrite(2));
    assert!(file.write_all(b"abcdef").is_err());
    assert!(fs.is_stopped());
    assert_eq!(fs.crash(0).snapshot()[&path], b"ab");
}

#[test]
fn a_lock_excludes_until_its_guard_drops_and_never_survives_a_crash() {
    let fs = SimFs::new();
    let path = Path::new("/d/lock");
    let guard = fs.try_lock(path, "pid 1").unwrap();
    let LockAttempt::Busy { owner } = fs.try_lock(path, "pid 2").unwrap() else {
        panic!("the lock is held");
    };
    assert_eq!(owner, "pid 1");
    assert!(matches!(
        fs.crash(0).try_lock(path, "pid 3").unwrap(),
        LockAttempt::Held(_)
    ));
    drop(guard);
    assert!(matches!(
        fs.try_lock(path, "pid 2").unwrap(),
        LockAttempt::Held(_)
    ));
}
