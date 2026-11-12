use super::*;
use std::ffi::OsString;
use std::sync::Mutex;

pub(super) enum Hook {
    AfterRule {
        rule: PathBuf,
        target: PathBuf,
    },
    AfterResume {
        target: PathBuf,
    },
    BoundaryFailure {
        sync: bool,
    },
    ShutdownFailure {
        sync: bool,
    },
    SettlementFailure {
        outcome: bool,
        sync: bool,
        path: PathBuf,
    },
}

struct State {
    hook: Mutex<Option<Hook>>,
    fail_sync: Mutex<Option<PathBuf>>,
}

struct Hooked(Arc<State>);
struct File {
    path: PathBuf,
    inner: Box<dyn StoreFile>,
    state: Arc<State>,
}

pub(super) fn hooked(hook: Hook) -> Arc<dyn Effects> {
    Arc::new(Hooked(Arc::new(State {
        hook: Mutex::new(Some(hook)),
        fail_sync: Mutex::new(None),
    })))
}

impl StoreFile for File {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let record: Option<Record> = serde_json::from_slice(bytes).ok();
        {
            let mut hook = self.state.hook.lock().unwrap();
            if let Some(Hook::SettlementFailure {
                outcome,
                sync,
                path,
            }) = hook.as_ref()
                && path == &self.path
                && record.as_ref().is_some_and(|record| {
                    if *outcome {
                        matches!(record.body, RecordBody::ToolOutcome(_))
                    } else {
                        matches!(record.body, RecordBody::Reconciled(_))
                    }
                })
            {
                let sync = *sync;
                hook.take();
                if sync {
                    *self.state.fail_sync.lock().unwrap() = Some(self.path.clone());
                } else {
                    return Err(io::Error::other("settlement write fault"));
                }
            }
        }
        let policy = record.as_ref().and_then(|record| match &record.body {
            RecordBody::Policy(policy) => Some(policy.source),
            _ => None,
        });
        if policy == Some(ConfigSource::RulesFile) {
            let mut hook = self.state.hook.lock().unwrap();
            if let Some(Hook::BoundaryFailure { sync }) = hook.as_ref() {
                let sync = *sync;
                hook.take();
                if sync {
                    *self.state.fail_sync.lock().unwrap() = Some(self.path.clone());
                } else {
                    return Err(io::Error::other("boundary write fault"));
                }
            }
        }
        if matches!(
            record.as_ref().map(|record| &record.body),
            Some(RecordBody::Shutdown(_))
        ) {
            let mut hook = self.state.hook.lock().unwrap();
            if let Some(Hook::ShutdownFailure { sync }) = hook.as_ref() {
                let sync = *sync;
                hook.take();
                if sync {
                    *self.state.fail_sync.lock().unwrap() = Some(self.path.clone());
                } else {
                    return Err(io::Error::other("shutdown write fault"));
                }
            }
        }
        self.inner.write_all(bytes)?;
        if policy == Some(ConfigSource::Resume) {
            let mut hook = self.state.hook.lock().unwrap();
            if let Some(Hook::AfterResume { target }) = hook.as_ref() {
                fs::write(target, "version='invalid'").unwrap();
                hook.take();
            }
        }
        Ok(())
    }
    fn size(&mut self) -> io::Result<u64> {
        self.inner.size()
    }
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.inner.truncate(len)
    }
    fn sync_data(&mut self) -> io::Result<()> {
        let mut pending = self.state.fail_sync.lock().unwrap();
        if pending.as_ref() == Some(&self.path) {
            pending.take();
            Err(io::Error::other("boundary sync fault"))
        } else {
            self.inner.sync_data()
        }
    }
}

impl Effects for Hooked {
    fn now(&self) -> String {
        let mut hook = self.0.hook.lock().unwrap();
        if let Some(Hook::AfterRule { rule, target }) = hook.as_ref()
            && rule.exists()
        {
            fs::write(target, "version='invalid'").unwrap();
            hook.take();
        }
        FileSystem.now()
    }
    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        FileSystem.read(path)
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + Send>> {
        FileSystem.open_read(path)
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        FileSystem.list(dir)
    }
    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        FileSystem.create_dir(dir)
    }
    fn create(&self, path: &Path) -> io::Result<Box<dyn StoreFile>> {
        Ok(Box::new(File {
            path: path.to_path_buf(),
            inner: FileSystem.create(path)?,
            state: Arc::clone(&self.0),
        }))
    }
    fn open_append(&self, path: &Path) -> io::Result<Box<dyn StoreFile>> {
        Ok(Box::new(File {
            path: path.to_path_buf(),
            inner: FileSystem.open_append(path)?,
            state: Arc::clone(&self.0),
        }))
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        FileSystem.rename(from, to)
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        FileSystem.remove(path)
    }
    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        FileSystem.sync_dir(dir)
    }
    fn try_lock(&self, path: &Path, owner: &str) -> io::Result<LockAttempt> {
        FileSystem.try_lock(path, owner)
    }
}
