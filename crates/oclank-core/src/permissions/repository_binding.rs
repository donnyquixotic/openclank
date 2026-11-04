//! Binding documents describe selected scope; live filesystem checks establish it.

use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::record::{
    ContentHash, GitDirectories, IdentityPathError, decode_object, validate_identity_path,
};

/// Maximum bytes read from one persistent worktree-binding document.
pub const MAX_REPOSITORY_BINDING_BYTES: usize = 128 * 1024;

/// Why a binding document was refused, without retaining its contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BindingDecodeError {
    /// Refused before parsing.
    #[error("repository binding exceeds 128 KiB")]
    TooLarge,
    /// Malformed, unsupported or incomplete documents cannot supply a binding.
    #[error("invalid repository binding document")]
    Invalid,
}

/// The complete persisted repository/worktree tuple, without authority to use it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryBinding {
    repository: String,
    worktree: String,
    git: GitDirectories,
}

impl RepositoryBinding {
    /// Checks represented path bounds. The caller separately validates canonical
    /// native identity and current credentials before using this scope.
    ///
    /// # Errors
    ///
    /// Returns [`IdentityPathError`] for an empty, oversized, NUL-, CR- or LF-bearing root.
    pub fn new(
        repository: String,
        worktree: String,
        git: GitDirectories,
    ) -> Result<Self, IdentityPathError> {
        validate_identity_path(&repository)?;
        validate_identity_path(&worktree)?;
        Ok(Self {
            repository,
            worktree,
            git,
        })
    }

    /// Borrows the main-repository root shared by linked worktrees.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// Borrows this worktree's own root.
    #[must_use]
    pub fn worktree(&self) -> &str {
        &self.worktree
    }

    /// Borrows both recorded Git-directory identities.
    #[must_use]
    pub const fn git(&self) -> &GitDirectories {
        &self.git
    }

    /// Derives the full lowercase BLAKE3 rules/baseline key from exact root bytes.
    #[must_use]
    pub fn repository_key(&self) -> ContentHash {
        ContentHash::of(self.repository.as_bytes())
    }

    /// Derives the full lowercase BLAKE3 association key from exact worktree bytes.
    #[must_use]
    pub fn worktree_key(&self) -> ContentHash {
        ContentHash::of(self.worktree.as_bytes())
    }

    /// Checks the byte bound before parsing a strict version-1 document.
    ///
    /// # Errors
    ///
    /// Returns [`BindingDecodeError`] without exposing document text.
    pub fn decode(bytes: &[u8]) -> Result<Self, BindingDecodeError> {
        if bytes.len() > MAX_REPOSITORY_BINDING_BYTES {
            return Err(BindingDecodeError::TooLarge);
        }
        serde_json::from_slice(bytes).map_err(|_| BindingDecodeError::Invalid)
    }
}

impl Serialize for RepositoryBinding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serializer.serialize_struct("RepositoryBinding", 4)?;
        object.serialize_field("version", &1_u8)?;
        object.serialize_field("repository", &self.repository)?;
        object.serialize_field("worktree", &self.worktree)?;
        object.serialize_field("git", &self.git)?;
        object.end()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    version: u8,
    repository: String,
    worktree: String,
    #[serde(deserialize_with = "decode_object")]
    git: GitFields,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitFields {
    git_dir: String,
    common_dir: String,
}

impl<'de> Deserialize<'de> for RepositoryBinding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let Fields {
            version,
            repository,
            worktree,
            git,
        } = decode_object(deserializer)?;
        if version != 1 {
            return Err(de::Error::custom("unsupported repository binding version"));
        }
        let git = GitDirectories::new(git.git_dir, git.common_dir).map_err(de::Error::custom)?;
        Self::new(repository, worktree, git).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests;
