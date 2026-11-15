//! Native path regressions preserve lossless coordinates and independent W provenance.

use super::*;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;

pub(in crate::command::backend::tests::script) fn regression(
    backend: &Backend,
    root: &Path,
    case: &str,
) {
    let work = root.join("work");
    let snapshot =
        oclank_core::permissions::builtin_policy(PermissionMode::Ask, crate::launch::sandbox());
    if case == "script-screening-non-utf8" {
        non_utf8_paths(backend, &work, &snapshot);
    } else {
        protected_coordinates(backend, root, &snapshot);
    }
}

fn non_utf8_paths(backend: &Backend, work: &Path, snapshot: &Policy) {
    let native = work.join(OsString::from_vec(b"native-\xff".to_vec()));
    fs::write(&native, b"fixture").unwrap();
    let alias = work.join("alias");
    symlink(&native, &alias).unwrap();
    let prepared = prepare(backend, "/bin/cat alias; /bin/true", snapshot.clone());
    assert!(matches!(
        prepared.review(&Redactor::new(), snapshot, &CommandRules::default()),
        Err(ScriptRefusal::Preview)
    ));

    let literal_replacement = work.join("native-�");
    fs::write(&literal_replacement, b"fixture").unwrap();
    fs::remove_file(&alias).unwrap();
    symlink(&literal_replacement, &alias).unwrap();
    let prepared = prepare(backend, "/bin/cat alias; /bin/true", snapshot.clone());
    let preview = prepared
        .review(&Redactor::new(), snapshot, &CommandRules::default())
        .unwrap();
    for (coordinate, path) in [("lexical", &alias), ("resolved", &literal_replacement)] {
        assert!(
            preview.contains(&format!(
                "{coordinate}: absolute {}",
                serde_json::to_string(path.to_str().unwrap()).unwrap()
            )),
            "{preview}"
        );
    }
}

fn protected_coordinates(backend: &Backend, root: &Path, snapshot: &Policy) {
    let work = root.join("work");
    fs::create_dir(work.join("guarded")).unwrap();
    let target = work.join("guarded/file");
    fs::write(&target, b"fixture").unwrap();
    let alias = root.join("outside-alias");
    symlink(&target, &alias).unwrap();
    let prepared = prepare(
        backend,
        &format!("/bin/cat {}; /bin/true", alias.to_str().unwrap()),
        snapshot.clone(),
    );
    let mut live = snapshot.clone();
    live.protected_paths.push("guarded/**".into());
    let preview = prepared
        .review(&Redactor::new(), &live, &CommandRules::default())
        .unwrap();
    assert!(
        preview.contains("protected location (fresh consent required)"),
        "{preview}"
    );
    assert!(preview.contains(&format!(
        "lexical: absolute {}; outside W",
        serde_json::to_string(alias.to_str().unwrap()).unwrap()
    )));
    assert!(preview.contains(&format!(
        "resolved: absolute {}; W-relative \"guarded/file\"",
        serde_json::to_string(target.to_str().unwrap()).unwrap()
    )));

    symlink("loop", work.join("guarded/loop")).unwrap();
    let prepared = prepare(
        backend,
        "/bin/cat guarded/loop; /bin/true",
        snapshot.clone(),
    );
    let preview = prepared
        .review(&Redactor::new(), &live, &CommandRules::default())
        .unwrap();
    assert!(preview.contains("path resolution unavailable; retained coordinates follow"));
    assert!(preview.contains("W-relative \"guarded/loop\"; names a protected location"));
}

pub(in crate::command::backend::tests::script) fn unsupported_oracles(backend: &Backend) {
    let safe = ScriptInput::parse("/bin/true", 5, &Redactor::new()).unwrap();
    let prepared = backend
        .prepare_invocation(safe.execution_call(), &stop(5))
        .unwrap();
    for (source, expected) in [
        ("/bin/cat <<EOF\nfixture\nEOF", "fixture\n"),
        ("/bin/printf '%s' fi\\\nxture", "fixture"),
        (
            r#"/bin/printf '%s' "${SCRIPT_UNSET:-fallback}""#,
            "fallback",
        ),
        ("/bin/printf '%s' 'function'", "function"),
    ] {
        let observed = oracle(source, &prepared);
        assert_eq!(
            observed,
            (expected.as_bytes().to_vec(), Vec::new()),
            "{source}"
        );
        assert!(matches!(
            ScriptInput::parse(source, 5, &Redactor::new()),
            Err(ScriptInputError::Unsupported(_))
        ));
    }
}
