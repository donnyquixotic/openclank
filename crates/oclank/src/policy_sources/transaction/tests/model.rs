//! Power loss retains only synced bytes and directory entries, including directory names.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use super::*;
use crate::policy_sources::Kind;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Op {
    Directory(PathBuf),
    DirectorySync(PathBuf),
    Metadata,
    Canonical,
    Read,
    Lock,
    Create,
    Write,
    FileSync,
    ExistingSync,
    Rename,
    Remove,
}

#[derive(Clone, Copy)]
pub(super) enum Fault {
    Fail,
    Stop,
    Tear(usize),
}

#[derive(Default)]
struct Blob {
    live: Vec<u8>,
    durable: Vec<u8>,
}

struct State {
    dirs: BTreeSet<PathBuf>,
    durable_dirs: BTreeSet<PathBuf>,
    names: BTreeMap<PathBuf, usize>,
    durable_names: BTreeMap<PathBuf, usize>,
    blobs: Vec<Blob>,
    locks: BTreeSet<PathBuf>,
    events: Vec<Op>,
    fault: Option<(usize, Fault)>,
    stopped: bool,
    busy: bool,
    epoch: Instant,
    waited: Duration,
    waits: Vec<Duration>,
}

impl State {
    fn step(&mut self, op: Op) -> io::Result<()> {
        if self.stopped {
            return Err(io::Error::other("stopped"));
        }
        let index = self.events.len();
        self.events.push(op);
        if let Some((at, fault)) = self.fault
            && at == index
        {
            match fault {
                Fault::Fail => {}
                Fault::Stop => self.stopped = true,
                Fault::Tear(_) => panic!("tear must be scheduled on a write"),
            }
            return Err(io::Error::other("injected source failure"));
        }
        Ok(())
    }
    fn insert(&mut self, path: &Path, bytes: &[u8]) -> usize {
        let inode = self.blobs.len();
        self.blobs.push(Blob {
            live: bytes.to_vec(),
            durable: Vec::new(),
        });
        self.names.insert(path.to_path_buf(), inode);
        inode
    }
    fn inode(&self, path: &Path) -> io::Result<usize> {
        self.names
            .get(path)
            .copied()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

#[derive(Clone)]
pub(super) struct Model(Arc<Mutex<State>>);

impl Model {
    pub(super) fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            dirs: BTreeSet::from([PathBuf::from("/")]),
            durable_dirs: BTreeSet::from([PathBuf::from("/")]),
            names: BTreeMap::new(),
            durable_names: BTreeMap::new(),
            blobs: Vec::new(),
            locks: BTreeSet::new(),
            events: Vec::new(),
            fault: None,
            stopped: false,
            busy: false,
            epoch: Instant::now(),
            waited: Duration::ZERO,
            waits: Vec::new(),
        })))
    }
    pub(super) fn plan(&self, at: usize, fault: Fault) {
        let mut state = self.0.lock().unwrap();
        state.events.clear();
        state.fault = Some((at, fault));
    }
    pub(super) fn retry(&self) {
        let mut state = self.0.lock().unwrap();
        state.fault = None;
        state.stopped = false;
        state.events.clear();
    }
    pub(super) fn events(&self) -> Vec<Op> {
        self.0.lock().unwrap().events.clone()
    }
    pub(super) fn put(&self, path: &Path, bytes: &[u8], durable: bool) {
        let mut state = self.0.lock().unwrap();
        for dir in path.ancestors().skip(1) {
            state.dirs.insert(dir.to_path_buf());
            state.durable_dirs.insert(dir.to_path_buf());
        }
        let inode = state.insert(path, bytes);
        if durable {
            state.blobs[inode].durable = bytes.to_vec();
            state.durable_names.insert(path.to_path_buf(), inode);
        }
    }
    pub(super) fn bytes(&self, path: &Path) -> Option<Vec<u8>> {
        let state = self.0.lock().unwrap();
        state
            .names
            .get(path)
            .map(|inode| state.blobs[*inode].live.clone())
    }
    pub(super) fn crash_bytes(&self, path: &Path) -> Option<Vec<u8>> {
        let state = self.0.lock().unwrap();
        if path
            .ancestors()
            .skip(1)
            .any(|dir| !state.durable_dirs.contains(dir))
        {
            return None;
        }
        state
            .durable_names
            .get(path)
            .map(|inode| state.blobs[*inode].durable.clone())
    }
    pub(super) fn unlocked(&self) -> bool {
        self.0.lock().unwrap().locks.is_empty()
    }
    pub(super) fn busy(&self) {
        self.0.lock().unwrap().busy = true;
    }
    pub(super) fn waits(&self) -> Vec<Duration> {
        self.0.lock().unwrap().waits.clone()
    }
}

impl Filesystem for Model {
    fn kind(&self, path: &Path, _follow: bool) -> io::Result<Kind> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::Metadata)?;
        if state.dirs.contains(path) {
            Ok(Kind::Directory)
        } else if state.names.contains_key(path) {
            Ok(Kind::File)
        } else {
            Err(io::ErrorKind::NotFound.into())
        }
    }
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.0.lock().unwrap().step(Op::Canonical)?;
        Ok(path.to_path_buf())
    }
    fn read(&self, path: &Path, _follow: bool) -> io::Result<Vec<u8>> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::Read)?;
        Ok(state.blobs[state.inode(path)?].live.clone())
    }
}

impl DirectoryEffects for Model {
    fn create_directory(&self, path: &Path) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::Directory(path.to_path_buf()))?;
        if state.dirs.contains(path) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if !state.dirs.contains(path.parent().unwrap()) {
            return Err(io::ErrorKind::NotFound.into());
        }
        state.dirs.insert(path.to_path_buf());
        Ok(())
    }
    fn sync_directory(&self, path: &Path) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::DirectorySync(path.to_path_buf()))?;
        let dirs = state
            .dirs
            .iter()
            .filter(|dir| dir.parent() == Some(path))
            .cloned()
            .collect::<Vec<_>>();
        state.durable_dirs.extend(dirs);
        let names = state
            .names
            .iter()
            .filter(|(name, _)| name.parent() == Some(path))
            .map(|(name, inode)| (name.clone(), *inode))
            .collect::<Vec<_>>();
        state
            .durable_names
            .retain(|name, _| name.parent() != Some(path));
        state.durable_names.extend(names);
        Ok(())
    }
}

pub(super) struct ModelFile {
    state: Arc<Mutex<State>>,
    inode: usize,
}

impl Write for ModelFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut state = self.state.lock().unwrap();
        if let Some((at, Fault::Tear(keep))) = state.fault
            && at == state.events.len()
        {
            state.events.push(Op::Write);
            state.blobs[self.inode]
                .live
                .extend_from_slice(&bytes[..keep.min(bytes.len())]);
            state.stopped = true;
            return Err(io::Error::other("torn source write"));
        }
        state.step(Op::Write)?;
        state.blobs[self.inode].live.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct ModelLock {
    state: Arc<Mutex<State>>,
    path: PathBuf,
}
impl Drop for ModelLock {
    fn drop(&mut self) {
        self.state.lock().unwrap().locks.remove(&self.path);
    }
}

impl WriteEffects for Model {
    type File = ModelFile;
    fn try_lock(&self, path: &Path) -> io::Result<Option<LockGuard>> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::Lock)?;
        if state.busy || state.locks.contains(path) {
            return Ok(None);
        }
        if !state.names.contains_key(path) {
            state.insert(path, b"");
        }
        state.locks.insert(path.to_path_buf());
        Ok(Some(Box::new(ModelLock {
            state: self.0.clone(),
            path: path.to_path_buf(),
        })))
    }
    fn now(&self) -> Instant {
        let state = self.0.lock().unwrap();
        state.epoch + state.waited
    }
    fn wait(&self, duration: Duration) {
        let mut state = self.0.lock().unwrap();
        state.waited += duration;
        state.waits.push(duration);
    }
    fn create_new(&self, path: &Path) -> io::Result<ModelFile> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::Create)?;
        if state.names.contains_key(path) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let inode = state.insert(path, b"");
        Ok(ModelFile {
            state: self.0.clone(),
            inode,
        })
    }
    fn sync_file(&self, file: &ModelFile) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::FileSync)?;
        let bytes = state.blobs[file.inode].live.clone();
        state.blobs[file.inode].durable = bytes;
        Ok(())
    }
    fn sync_existing(&self, path: &Path) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::ExistingSync)?;
        let inode = state.inode(path)?;
        state.blobs[inode].durable = state.blobs[inode].live.clone();
        Ok(())
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::Rename)?;
        let inode = state.names.remove(from).ok_or(io::ErrorKind::NotFound)?;
        state.names.insert(to.to_path_buf(), inode);
        Ok(())
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        let mut state = self.0.lock().unwrap();
        state.step(Op::Remove)?;
        state.names.remove(path).ok_or(io::ErrorKind::NotFound)?;
        Ok(())
    }
}
