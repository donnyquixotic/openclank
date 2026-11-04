use std::ffi::OsStr;

use super::*;

#[test]
fn git_locator_grammar_preserves_exact_native_spelling_and_single_terminators() {
    for terminator in ["", "\n", "\r\n"] {
        for path in [
            "../main/./.git//worktrees/branch/",
            " spaced path ",
            "$HOME/~/%ROOT%/é",
        ] {
            let pointer = format!("gitdir: {path}{terminator}");
            assert_eq!(
                target(LocatorKind::Worktree, pointer.as_bytes())
                    .unwrap()
                    .as_os_str(),
                OsStr::new(path)
            );
            let common = format!("{path}{terminator}");
            assert_eq!(
                target(LocatorKind::CommonDirectory, common.as_bytes())
                    .unwrap()
                    .as_os_str(),
                OsStr::new(path)
            );
        }
    }
    let absolute = std::env::temp_dir().join("worktree/.git");
    let absolute = absolute.to_str().unwrap();
    for terminator in ["", "\n", "\r\n"] {
        let bytes = format!("{absolute}{terminator}");
        assert_eq!(
            target(LocatorKind::Backlink, bytes.as_bytes()).unwrap(),
            Path::new(absolute)
        );
    }
}

#[test]
fn git_locator_grammar_requires_exact_worktree_prefix_and_one_nonempty_line() {
    for bytes in [
        b"".as_slice(),
        b"\n",
        b"gitdir:",
        b"gitdir: ",
        b"gitdir: \n",
        b"gitdir: \r\n",
        b"Gitdir: /repo",
        b"gitdir:/repo",
        b"gitdir:\t/repo",
        b" gitdir: /repo",
        b"gitdir: /repo\r",
        b"gitdir: /repo\n\n",
        b"gitdir: /repo\r\n\r\n",
        b"gitdir: /repo\nother",
        b"gitdir: /re\0po",
        b"gitdir: /repo\xff",
    ] {
        assert!(
            matches!(
                target(LocatorKind::Worktree, bytes),
                Err(LocatorError::Invalid)
            ),
            "{bytes:?}"
        );
    }
    for kind in [LocatorKind::CommonDirectory, LocatorKind::Backlink] {
        for bytes in [
            b"".as_slice(),
            b"\n",
            b"\r\n",
            b"/repo\r",
            b"/repo\n\n",
            b"/repo\nother",
            b"/re\0po",
            b"/repo\xff",
        ] {
            assert!(
                matches!(target(kind, bytes), Err(LocatorError::Invalid)),
                "{bytes:?}"
            );
        }
    }
}

#[test]
fn git_locator_grammar_requires_absolute_backlinks_without_expansion() {
    for path in [
        "../worktree/.git",
        ".git",
        "~/worktree/.git",
        "$ROOT/.git",
        "%ROOT%/.git",
    ] {
        assert!(matches!(
            target(LocatorKind::Backlink, path.as_bytes()),
            Err(LocatorError::RelativeBacklink)
        ));
        assert_eq!(
            target(LocatorKind::CommonDirectory, path.as_bytes()).unwrap(),
            Path::new(path)
        );
    }
}

#[test]
fn git_locator_grammar_pins_the_byte_limit_before_parsing() {
    let mut worktree = b"gitdir: ".to_vec();
    worktree.resize(8192, b'x');
    assert_eq!(
        target(LocatorKind::Worktree, &worktree)
            .unwrap()
            .as_os_str()
            .len(),
        8184
    );
    worktree.push(b'x');
    assert!(matches!(
        target(LocatorKind::Worktree, &worktree),
        Err(LocatorError::TooLarge)
    ));
    let mut common = vec![b'x'; 8192];
    assert!(target(LocatorKind::CommonDirectory, &common).is_ok());
    common.push(0xff);
    assert!(matches!(
        target(LocatorKind::CommonDirectory, &common),
        Err(LocatorError::TooLarge)
    ));
}
