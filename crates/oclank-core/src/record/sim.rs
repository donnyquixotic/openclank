//! An in-memory file system with the worst legal crash behavior.
//!
//! Bytes survive a crash only once their file was synced, and names only
//! once their directory was, a new directory's own name included. A test
//! counts the store's steps, stops or fails it at any one of them, and
//! reopens what `SimFs::crash` leaves.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use super::effects::{Effects, LockAttempt, StoreFile};

mod reading;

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
    /// That step returns `Interrupted`; the next attempt can proceed.
    Interrupt,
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
    live_dirs: BTreeSet<PathBuf>,
    durable_dirs: BTreeSet<PathBuf>,
    locks: BTreeSet<PathBuf>,
    steps: usize,
    fault: Option<(usize, Fault)>,
    stopped: bool,
    short_write: Option<usize>,
    /// Writes to let pass before `short_write` applies.
    writes_before_short: usize,
    unsyncable_dirs: BTreeMap<PathBuf, io::ErrorKind>,
    removed_dirs: BTreeSet<PathBuf>,
    clock: u64,
}

enum Step {
    Run,
    Tear(usize),
}

impl State {
    /// Counts one effect, for anything but a write. A fault that only a write
    /// can honor must not pass here unnoticed, or a sweep would claim
    /// coverage it never had.
    fn step(&mut self) -> io::Result<()> {
        match self.write_step()? {
            Step::Run => Ok(()),
            Step::Tear(_) => panic!("a write fault planned on another effect"),
        }
    }

    /// Counts one write and applies any fault planned for it.
    fn write_step(&mut self) -> io::Result<Step> {
        if self.stopped {
            return Err(stopped());
        }
        let step = self.steps;
        self.steps += 1;
        match self.fault {
            Some((at, Fault::Fail)) if at == step => Err(io::Error::other("injected failure")),
            Some((at, Fault::Interrupt)) if at == step => Err(io::ErrorKind::Interrupted.into()),
            Some((at, Fault::Stop)) if at == step => {
                self.stopped = true;
                Err(stopped())
            }
            Some((at, Fault::TornWrite(keep))) if at == step => Ok(Step::Tear(keep)),
            _ => Ok(Step::Run),
        }
    }

    /// Whether `path` sits under a directory whose name a crash would lose.
    /// A directory no test created is taken to have always existed, and a
    /// root has no parent that could lose its name.
    fn under_lost_dir(&self, path: &Path) -> bool {
        path.ancestors()
            .skip(1)
            .filter(|dir| dir.parent().is_some())
            .any(|dir| self.live_dirs.contains(dir) && !self.durable_dirs.contains(dir))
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

    /// Makes the next write keep `keep` bytes and still report success.
    pub(crate) fn shorten_next_write(&self, keep: usize) {
        self.state().short_write = Some(keep);
    }

    /// Shortens the write after the next `passing` writes to one byte.
    pub(crate) fn shorten_write_after(&self, passing: usize) {
        let mut state = self.state();
        state.writes_before_short = passing;
        state.short_write = Some(1);
    }

    /// Makes every sync of `dir` fail from now on, with `kind`.
    pub(crate) fn fail_syncs_of(&self, dir: &Path, kind: io::ErrorKind) {
        self.state().unsyncable_dirs.insert(dir.to_path_buf(), kind);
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
        let dirs: BTreeSet<PathBuf> = state
            .durable_dirs
            .iter()
            .filter(|dir| !state.under_lost_dir(dir))
            .cloned()
            .collect();
        let mut next = State {
            live_dirs: dirs.clone(),
            durable_dirs: dirs,
            ..State::default()
        };
        for (path, inode) in &state.durable_names {
            if state.under_lost_dir(path) {
                continue;
            }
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

    /// Makes a directory and its parents durable, for arranging a test.
    pub(crate) fn put_dir(&self, dir: &Path) {
        let mut state = self.state();
        for dir in dir.ancestors() {
            state.live_dirs.insert(dir.to_path_buf());
            state.durable_dirs.insert(dir.to_path_buf());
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

    /// Deletes a directory from durable state, for arranging a test.
    pub(crate) fn remove_dir_for_test(&self, dir: &Path) {
        let mut state = self.state();
        state.live_dirs.remove(dir);
        state.durable_dirs.remove(dir);
        state.removed_dirs.insert(dir.to_path_buf());
    }

    /// Deletes a file from durable state, for arranging a test.
    pub(crate) fn remove_for_test(&self, path: &Path) {
        let mut state = self.state();
        state.live_names.remove(path);
        state.durable_names.remove(path);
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
        match state.write_step()? {
            Step::Run => {
                let kept = if state.writes_before_short > 0 {
                    state.writes_before_short -= 1;
                    bytes.len()
                } else {
                    state.short_write.take().unwrap_or(bytes.len())
                };
                let kept = &bytes[..kept.min(bytes.len())];
                state.inodes[inode].live.extend_from_slice(kept);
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
        let mut state = self.state();
        state.step()?;
        Ok(state.inodes[state.inode(path)?].live.clone())
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + Send>> {
        reading::open(self, path)
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        let mut state = self.state();
        state.step()?;
        let names: BTreeSet<OsString> = state
            .live_names
            .keys()
            .chain(&state.live_dirs)
            .filter(|path| path.parent() == Some(dir))
            .filter_map(|path| path.file_name().map(ToOwned::to_owned))
            .collect();
        Ok(names.into_iter().collect())
    }

    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        let mut state = self.state();
        state.step()?;
        let Some(parent) = dir.parent().filter(|_| dir != Path::new(".")) else {
            return Err(io::ErrorKind::AlreadyExists.into());
        };
        if state.live_dirs.contains(dir) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if parent.parent().is_some() && !state.live_dirs.contains(parent) {
            return Err(io::ErrorKind::NotFound.into());
        }
        state.live_dirs.insert(dir.to_path_buf());
        state.removed_dirs.remove(dir);
        Ok(())
    }

    fn create(&self, path: &Path) -> io::Result<Box<dyn StoreFile>> {
        let mut state = self.state();
        state.step()?;
        if path
            .parent()
            .is_some_and(|dir| state.removed_dirs.contains(dir))
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        let inode = if let Some(inode) = state.live_names.get(path).copied() {
            state.inodes[inode].live.clear();
            inode
        } else {
            state.inodes.push(Contents::default());
            let inode = state.inodes.len() - 1;
            state.live_names.insert(path.to_path_buf(), inode);
            inode
        };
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
        if let Some(kind) = state.unsyncable_dirs.get(dir) {
            return Err((*kind).into());
        }
        if dir.as_os_str().is_empty() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let dir = if dir == Path::new(".") {
            Path::new("")
        } else {
            dir
        };
        let in_dir = |path: &PathBuf| path.parent() == Some(dir);
        state.durable_names.retain(|path, _| !in_dir(path));
        let live: Vec<_> = state
            .live_names
            .iter()
            .filter(|(path, _)| in_dir(path))
            .map(|(path, inode)| (path.clone(), *inode))
            .collect();
        state.durable_names.extend(live);
        let dirs: Vec<_> = state
            .live_dirs
            .iter()
            .filter(|d| in_dir(d))
            .cloned()
            .collect();
        state.durable_dirs.extend(dirs);
        Ok(())
    }

    fn try_lock(&self, path: &Path, owner: &str) -> io::Result<LockAttempt> {
        let mut state = self.state();
        state.step()?;
        if path
            .parent()
            .is_some_and(|dir| state.removed_dirs.contains(dir))
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        if state.locks.contains(path) {
            let holder = &state.inodes[state.inode(path)?].live;
            return Ok(LockAttempt::Busy {
                owner: String::from_utf8_lossy(holder).into_owned(),
            });
        }
        state.locks.insert(path.to_path_buf());
        let inode = state.live_names.get(path).copied().unwrap_or_else(|| {
            state.inodes.push(Contents::default());
            state.inodes.len() - 1
        });
        state.live_names.insert(path.to_path_buf(), inode);
        state.inodes[inode].live = owner.as_bytes().to_vec();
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

#[cfg(test)]
mod tests;
