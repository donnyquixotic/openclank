//! Original suffixes resume only after nested link-target traversal steps have been consumed.

use std::ffi::OsStr;

use super::{NativeComponent, NativePath, NativePathError};

/// The spelling that supplied a step, without any claim of filesystem presence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PathOrigin {
    Original,
    LinkTarget,
}

/// A borrowed traversal step and its original-input or link-target origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PathStep<'path> {
    pub(crate) component: NativeComponent<'path>,
    pub(crate) origin: PathOrigin,
}

struct Frame {
    path: NativePath,
    origin: PathOrigin,
}

/// Pending native spellings, without concatenation, filesystem lookup or completed alias evidence.
///
/// The selecting walk retains original alias observations separately and checks its existing
/// cancellation/deadline on every step. No additional link-count or aggregate-path budget is added.
pub(crate) struct PathRemainders {
    frames: Vec<Frame>,
}

impl PathRemainders {
    /// Retains the original native input as the bottom traversal frame.
    pub(crate) fn new(input: &OsStr) -> Result<Self, NativePathError> {
        let mut pending = Self { frames: Vec::new() };
        pending.push(input, PathOrigin::Original)?;
        Ok(pending)
    }

    /// Retains a link target ahead of the current suffix; failure leaves existing frames intact.
    pub(crate) fn push_link(&mut self, target: &OsStr) -> Result<(), NativePathError> {
        self.push(target, PathOrigin::LinkTarget)
    }

    /// Reports pending steps even when the most recent target has just been consumed.
    pub(crate) fn has_more(&self) -> bool {
        self.frames.iter().any(|frame| frame.path.has_more())
    }

    /// Lends one step; a link's terminal-directory requirement retains its link-target origin.
    ///
    /// The caller consumes a borrowed name before pushing another target. This origin distinguishes
    /// an unresolved target component from a resumed original suffix; it proves neither is absent.
    pub(crate) fn next_step(&mut self) -> Option<PathStep<'_>> {
        while self
            .frames
            .last()
            .is_some_and(|frame| !frame.path.has_more())
        {
            self.frames.pop();
        }
        let frame = self.frames.last_mut()?;
        Some(PathStep {
            component: frame.path.next_component()?,
            origin: frame.origin,
        })
    }

    fn push(&mut self, path: &OsStr, origin: PathOrigin) -> Result<(), NativePathError> {
        let path = NativePath::new(path)?;
        self.frames.try_reserve(1)?;
        self.frames.push(Frame { path, origin });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
