use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;
use crate::fixture::Scratch;

fn classify_path(
    path: &Path,
    field: SourceField,
    root: Option<&Path>,
) -> Result<LiteralProjection, LiteralError> {
    classify(
        LiteralCommandSelector::compile(path.to_str().ok_or(LiteralError::Unrepresentable)?)
            .map_err(|_| LiteralError::Unrepresentable)?,
        field,
        root,
    )
}

#[test]
fn literal_classification_uses_kind_execute_access_and_true_absence() {
    let scratch = Scratch::created("literal-classification");
    let root = fs::canonicalize(&scratch).unwrap();
    let program = root.join("program");
    fs::write(&program, b"not an executable body").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&root, root.join("alias")).unwrap();
    assert!(
        matches!(classify_path(&root.join("alias/program"),SourceField::Deny,None),Ok(LiteralProjection::Present(name)) if name==program.to_str().unwrap())
    );
    for path in [root.join("absent"), root.join("absent/subdir/tool")] {
        assert!(matches!(
            classify_path(&path, SourceField::Deny, None),
            Ok(LiteralProjection::Absent)
        ));
        assert_eq!(
            classify_path(&path, SourceField::Rule, Some(&root)).err(),
            Some(LiteralError::InsideWorktree)
        );
    }
    assert_eq!(
        classify_path(&program, SourceField::Rule, Some(&root)).err(),
        Some(LiteralError::InsideWorktree)
    );
    fs::set_permissions(&program, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(classify_path(&program, SourceField::Deny, None).is_err());
    assert_eq!(
        classify_path(&root, SourceField::Deny, None).err(),
        Some(LiteralError::WrongKind)
    );
    symlink(root.join("absent"), root.join("broken")).unwrap();
    symlink("loop", root.join("loop")).unwrap();
    for path in ["broken", "broken/child", "loop", "loop/child"] {
        assert!(
            classify_path(&root.join(path), SourceField::Deny, None).is_err(),
            "{path}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn special_files_are_not_opened_and_unrepresentable_targets_refuse() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let scratch = Scratch::created("literal-kind");
    let root = fs::canonicalize(&scratch).unwrap();
    let fifo = root.join("fifo");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRUSR).unwrap();
    assert_eq!(
        classify_path(&fifo, SourceField::Deny, None).err(),
        Some(LiteralError::WrongKind)
    );
    let program = root.join(OsString::from_vec(b"program-\xff".to_vec()));
    fs::write(&program, "body").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let alias = root.join("alias");
    symlink(&program, &alias).unwrap();
    assert_eq!(
        classify_path(&alias, SourceField::Deny, None).err(),
        Some(LiteralError::Unrepresentable)
    );
}

#[test]
fn a_program_change_after_classification_is_left_for_the_next_load() {
    use oclank_core::permissions::{SourceEnvelope, SourceKind};
    use oclank_core::redact::Redactor;

    let scratch = Scratch::created("literal-lifetime");
    let program = fs::canonicalize(&scratch).unwrap().join("program");
    fs::write(&program, "body is never read").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let text = format!(
        "version=1\n[[deny]]\nname='program'\nexecutable={:?}",
        program.to_str().unwrap()
    );
    let redactor = Redactor::new();
    let source = SourceEnvelope::parse(SourceKind::Global, Some(text.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&redactor)
        .unwrap();
    let projected = source
        .project_literals(&redactor, |selector, field| {
            let result = classify(selector, field, None)?;
            fs::remove_file(&program).map_err(LiteralError::from)?;
            Ok::<_, LiteralError>(result)
        })
        .unwrap();
    assert!(!program.exists());
    assert_eq!(projected.deny[0].0["executable"], program.to_str().unwrap());
}
