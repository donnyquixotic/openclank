//! What this session's reads found of the files they returned, which an
//! edit or a write must still find before it replaces a file. Held in
//! memory only and bounded: eviction, like process exit or a new session,
//! means the file is read again before it is replaced.

use oclank_core::record::{ContentHash, Mode, PathRef};

use crate::filesystem::identity::context::descendants::regular::RetainedRegular;

/// How many files a session keeps observations of; each holds one
/// descriptor, and the least recently recorded is evicted first.
const MAX_OBSERVATIONS: usize = 256;

/// A file as a complete read in this session found it.
pub(super) struct Observation {
    object: RetainedRegular,
    /// Of every byte, whatever range the read returned.
    hash: ContentHash,
}

impl Observation {
    /// `object` holding bytes whose hash is `hash`.
    pub(super) const fn new(object: RetainedRegular, hash: ContentHash) -> Self {
        Self { object, hash }
    }
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "Sessions get no write backend until installation and undo baselines exist"
    )
)]
impl Observation {
    /// The object read, held so that it cannot be reused for another file.
    pub(super) const fn object(&self) -> &RetainedRegular {
        &self.object
    }

    /// The hash of every byte the read acquired.
    pub(super) const fn hash(&self) -> &ContentHash {
        &self.hash
    }

    /// The mode Git records for the file as it was observed.
    pub(super) const fn mode(&self) -> Mode {
        if self.object.owner_executable() {
            Mode::Executable
        } else {
            Mode::Regular
        }
    }
}

/// Observations by stored spelling, least recently recorded first, each
/// with the other spellings it was read through.
#[derive(Default)]
pub(super) struct Observations(Vec<Recorded>);

struct Recorded {
    path: PathRef,
    /// Requested spellings that resolved to `path` through a link; a read
    /// of any of them retires the observation. Kept when it is retired, so
    /// a later read through another of them still finds it.
    aliases: Vec<PathRef>,
    /// `None` once retired.
    observation: Option<Observation>,
}

impl Observations {
    /// Forgets the observation of `path`, as stored or as a spelling it was
    /// read through; the spellings stay known.
    pub(super) fn retire(&mut self, path: &str) {
        for recorded in &mut self.0 {
            if recorded.path == path || recorded.aliases.iter().any(|alias| alias == path) {
                recorded.observation = None;
            }
        }
    }

    /// Records `observation` of `path`, read through `alias` when a link
    /// was followed, replacing an earlier one and keeping its aliases.
    pub(super) fn record(
        &mut self,
        path: PathRef,
        alias: Option<PathRef>,
        observation: Observation,
    ) {
        let mut aliases = Vec::new();
        if let Some(index) = self.0.iter().position(|recorded| recorded.path == path) {
            aliases = self.0.remove(index).aliases;
        }
        if let Some(alias) = alias
            && alias != path
            && !aliases.contains(&alias)
        {
            aliases.push(alias);
        }
        if self.0.len() == MAX_OBSERVATIONS {
            self.0.remove(0);
        }
        self.0.push(Recorded {
            path,
            aliases,
            observation: Some(observation),
        });
    }

    /// The observation of `path`, a stored spelling.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "Sessions get no write backend until installation and undo baselines exist"
        )
    )]
    pub(super) fn get(&self, path: &str) -> Option<&Observation> {
        self.0
            .iter()
            .find(|recorded| recorded.path == path)
            .and_then(|recorded| recorded.observation.as_ref())
    }
}
