//! The operating system behind the session store: the real file system, the
//! clock, and where sessions live on each platform.

use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use oclank_core::record::{Effects, LockAttempt, StoreFile};

/// Who holds a lock whose note cannot be read.
const UNREADABLE_OWNER: &str = "another process, whose note cannot be read while it holds the lock";

/// The real file system.
#[derive(Debug)]
pub(crate) struct FileSystem;

/// A file opened for append, and where it is.
struct Appending {
    file: File,
    path: PathBuf,
}

impl StoreFile for Appending {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)
    }

    fn size(&mut self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    fn truncate(&mut self, len: u64) -> io::Result<()> {
        // Windows does not let an append-only handle move the end of a file,
        // so the cut goes through a write handle; appends then land at the
        // new end on every platform, and a sync covers the one file.
        OpenOptions::new()
            .write(true)
            .open(&self.path)?
            .set_len(len)
    }

    fn sync_data(&mut self) -> io::Result<()> {
        self.file.sync_data()
    }
}

fn open_append(path: &Path) -> io::Result<Box<dyn StoreFile>> {
    let file = OpenOptions::new().append(true).open(path)?;
    Ok(Box::new(Appending {
        file,
        path: path.to_owned(),
    }))
}

impl Effects for FileSystem {
    fn now(&self) -> String {
        timestamp(SystemTime::now())
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
    }

    fn list(&self, dir: &Path) -> io::Result<Vec<OsString>> {
        fs::read_dir(dir)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect()
    }

    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        fs::create_dir(dir)
    }

    fn create(&self, path: &Path) -> io::Result<Box<dyn StoreFile>> {
        // The standard library opens nothing both truncated and for append,
        // so the file is emptied first and then opened again.
        File::create(path)?;
        open_append(path)
    }

    fn open_append(&self, path: &Path) -> io::Result<Box<dyn StoreFile>> {
        open_append(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        sync_dir(dir)
    }

    fn try_lock(&self, path: &Path, owner: &str) -> io::Result<LockAttempt> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => {
                file.set_len(0)?;
                file.write_all(owner.as_bytes())?;
                Ok(LockAttempt::Held(Box::new(file)))
            }
            Err(TryLockError::WouldBlock) => Ok(LockAttempt::Busy {
                // The holder's note is informational, and Windows locks the
                // file against reading too; the lock is held either way.
                owner: fs::read_to_string(path).unwrap_or_else(|_| UNREADABLE_OWNER.to_owned()),
            }),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// A directory opens on Windows only with backup semantics, and its entries
/// are flushed like a file's contents.
#[cfg(windows)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    // `FILE_FLAG_BACKUP_SEMANTICS` from the Windows API.
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .write(true)
        .custom_flags(BACKUP_SEMANTICS)
        .open(dir)?
        .sync_all()
}

/// `time` as RFC 3339 UTC with milliseconds; a time before 1970 reads as
/// 1970, which only a broken clock gives.
fn timestamp(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
    let (year, month, day) = civil_from_days(seconds / 86_400);
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    let millis = since.subsec_millis();
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// The proleptic Gregorian date `days` after 1970-01-01, by Howard
/// Hinnant's `civil_from_days`
/// (<https://howardhinnant.github.io/date_algorithms.html#civil_from_days>).
const fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + (month <= 2) as u64;
    (year, month, day)
}

/// Where sessions and the rest of the user's data live: `OCLANK_DATA_DIR`,
/// made absolute against the working directory, or the platform's data
/// directory; `None` when neither can be found.
pub(crate) fn data_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("OCLANK_DATA_DIR").filter(|dir| !dir.is_empty()) {
        return env::current_dir().ok().map(|cwd| cwd.join(dir));
    }
    platform_data_dir().map(|dir| dir.join("oclank"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_data_dir() -> Option<PathBuf> {
    let xdg = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute());
    xdg.or_else(|| home().map(|home| home.join(".local").join("share")))
}

#[cfg(target_os = "macos")]
fn platform_data_dir() -> Option<PathBuf> {
    home().map(|home| home.join("Library").join("Application Support"))
}

#[cfg(windows)]
fn platform_data_dir() -> Option<PathBuf> {
    env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

#[cfg(unix)]
fn home() -> Option<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

#[cfg(test)]
mod tests;
