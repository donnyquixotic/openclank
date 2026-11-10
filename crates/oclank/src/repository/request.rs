//! A path a model names, resolved lexically to normal components beneath
//! the worktree before anything is opened. A relative path is relative to
//! the worktree root; an absolute one must name the worktree or a path
//! beneath it.

use std::path::{Component, Path};

/// Why a requested path names nothing beneath the worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum OutsideWorktree {
    #[error("The path is outside the repository worktree.")]
    Outside,
    #[error("The path holds a NUL character.")]
    Nul,
}

/// The normal components of `requested` beneath `worktree`, in order; empty
/// for the worktree itself. `.` is dropped and `..` removes the component
/// before it, never leaving the worktree.
pub(crate) fn components<'a>(
    requested: &'a str,
    worktree: &str,
) -> Result<Vec<&'a str>, OutsideWorktree> {
    if requested.contains('\0') {
        return Err(OutsideWorktree::Nul);
    }
    let relative = if Path::new(requested).is_absolute() {
        beneath(requested, worktree).ok_or(OutsideWorktree::Outside)?
    } else {
        requested
    };
    let mut names = Vec::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(name) => names.push(name.to_str().ok_or(OutsideWorktree::Outside)?),
            Component::CurDir => {}
            Component::ParentDir => {
                names.pop().ok_or(OutsideWorktree::Outside)?;
            }
            Component::RootDir | Component::Prefix(_) => return Err(OutsideWorktree::Outside),
        }
    }
    Ok(names)
}

/// The components of `requested` beneath `worktree` as a walk takes them:
/// `.` dropped and `..` kept, for the walk to resolve physically from
/// what it reached. A `..` that would climb above the worktree, counted
/// lexically, is refused before anything is opened.
pub(crate) fn walked_components<'a>(
    requested: &'a str,
    worktree: &str,
) -> Result<Vec<&'a str>, OutsideWorktree> {
    if requested.contains('\0') {
        return Err(OutsideWorktree::Nul);
    }
    let relative = if Path::new(requested).is_absolute() {
        beneath(requested, worktree).ok_or(OutsideWorktree::Outside)?
    } else {
        requested
    };
    let mut names = Vec::new();
    let mut depth = 0_usize;
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(name) => {
                names.push(name.to_str().ok_or(OutsideWorktree::Outside)?);
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                depth = depth.checked_sub(1).ok_or(OutsideWorktree::Outside)?;
                names.push("..");
            }
            Component::RootDir | Component::Prefix(_) => return Err(OutsideWorktree::Outside),
        }
    }
    Ok(names)
}

/// The part of an absolute `requested` path after `worktree`, compared by
/// whole components, so `/work-other` is not beneath `/work` and repeated
/// separators or `.` do not matter.
fn beneath<'a>(requested: &'a str, worktree: &str) -> Option<&'a str> {
    let rest = Path::new(requested).strip_prefix(worktree).ok()?.to_str()?;
    Some(if rest.is_empty() { "." } else { rest })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_normalize_beneath_the_worktree() {
        let work = "/work/proj";
        assert_eq!(components("src/lib.rs", work), Ok(vec!["src", "lib.rs"]));
        assert_eq!(
            components("./src//./lib.rs", work),
            Ok(vec!["src", "lib.rs"])
        );
        assert_eq!(components("src/../README.md", work), Ok(vec!["README.md"]));
        assert_eq!(components(".", work), Ok(vec![]));
        assert_eq!(components("..", work), Err(OutsideWorktree::Outside));
        assert_eq!(
            components("src/../../x", work),
            Err(OutsideWorktree::Outside)
        );
        assert_eq!(components("a\0b", work), Err(OutsideWorktree::Nul));
    }

    #[test]
    fn absolute_paths_must_name_the_worktree_by_whole_components() {
        let work = "/work/proj";
        assert_eq!(
            components("/work/proj/src/lib.rs", work),
            Ok(vec!["src", "lib.rs"])
        );
        assert_eq!(components("/work/proj", work), Ok(vec![]));
        assert_eq!(components("/work/proj/", work), Ok(vec![]));
        assert_eq!(
            components("/work/project/x", work),
            Err(OutsideWorktree::Outside)
        );
        assert_eq!(
            components("/etc/passwd", work),
            Err(OutsideWorktree::Outside)
        );
        assert_eq!(
            components("/work/proj/../other", work),
            Err(OutsideWorktree::Outside)
        );
        assert_eq!(
            components("/work/proj//src/./lib.rs", work),
            Ok(vec!["src", "lib.rs"])
        );
        assert_eq!(components("//work//proj/", work), Ok(vec![]));
    }
}
