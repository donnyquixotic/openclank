//! Actual filesystem metadata and one real source pass supply private script rechecks and previews.

use super::*;
use oclank_core::permissions::{CommandDecision, CommandRules, SecretExclusions};
use oclank_core::record::{PermissionMode, Policy};
use oclank_core::tools::{PreparedScript, ScriptRefusal};
use std::os::unix::fs::symlink;

mod regressions;
pub(super) use regressions::{regression, unsupported_oracles};

pub(super) fn native(backend: &Backend, root: &Path) {
    let work = root.join("work");
    let data = root.join("data");
    fs::create_dir(data.join("rules")).unwrap();
    fs::create_dir(work.join(".oclank")).unwrap();
    let (snapshot, commands) = loaded(&work, &data);
    let source = "/bin/true | /bin/printf '%s' ok >out";
    let prepared = prepare(backend, source, snapshot.clone());
    let preview = prepared
        .review(&Redactor::new(), &snapshot, &commands)
        .unwrap();
    assert_eq!(prepared.execution_call().argv(), ["/bin/sh", "-c", source]);
    assert!(preview.contains("1. \"/bin/true\" -> lookup"));
    assert!(preview.contains("2. \"/bin/printf\" -> lookup"));
    assert!(preview.contains(&work.join("out").to_string_lossy().to_string()));
    assert!(
        !work.join("out").exists(),
        "metadata preparation ran the script"
    );
    deny_sources(backend, &work, &data, &snapshot);
    path_screens(backend, root, &snapshot);
    equal_policy_refresh(backend, &work, &data, snapshot);
}

fn loaded(work: &Path, data: &Path) -> (Policy, CommandRules) {
    let text = work.to_str().unwrap();
    let scope = crate::policy_sources::Scope {
        repository: text,
        worktree: text,
    };
    let sources = crate::policy_sources::Collected::read(data, Some(&scope))
        .unwrap()
        .validate(Some(&scope), &Redactor::new())
        .unwrap();
    let policy = sources
        .candidate(
            PermissionMode::Ask,
            crate::launch::sandbox(),
            &SecretExclusions::default(),
        )
        .unwrap();
    let commands = sources.commands().unwrap();
    (policy, commands)
}

fn prepare(backend: &Backend, source: &str, snapshot: Policy) -> PreparedScript {
    PreparedScript::prepare(
        ScriptInput::parse(source, 5, &Redactor::new()).unwrap(),
        Arc::new(snapshot),
        backend,
        &stop(5),
    )
    .unwrap()
}

fn deny_sources(backend: &Backend, work: &Path, data: &Path, snapshot: &Policy) {
    let program = work.join("client");
    fs::copy("/bin/true", &program).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let global = data.join("rules/global.toml");
    let repository = data.join("rules").join(format!(
        "{}.toml",
        ContentHash::of(work.to_str().unwrap().as_bytes()).as_str()
    ));
    let project = work.join(".oclank/config.toml");
    let wrong = "version=1\n[[deny]]\nname='other'\nexecutable='/bin/false'";
    let deny = format!(
        "version=1\n[[deny]]\nname='selected'\nexecutable={:?}\nsubcommands=['erase']\nany_arg=['--danger']",
        program.to_str().unwrap()
    );
    for (selected, index) in [(&global, 12), (&repository, 13), (&project, 14)] {
        for path in [&global, &repository, &project] {
            fs::write(path, wrong).unwrap();
        }
        fs::write(selected, &deny).unwrap();
        let (policy, rules) = loaded(work, data);
        for tail in ["erase --danger", "\"$SUBCOMMAND\"", "safe \"$ARGUMENT\""] {
            let source = format!("/bin/true | {} {tail}", program.to_str().unwrap());
            let prepared = prepare(backend, &source, snapshot.clone());
            assert!(
                matches!(prepared.review(&Redactor::new(), &policy, &rules),
                Err(ScriptRefusal::Command { index: 1, decision: CommandDecision::UserDeny(hit) }) if hit == index),
                "{source}"
            );
        }
        let prepared = prepare(
            backend,
            &format!("{} safe; /bin/true", program.to_str().unwrap()),
            snapshot.clone(),
        );
        prepared.review(&Redactor::new(), &policy, &rules).unwrap();
    }
    for path in [&global, &repository, &project] {
        fs::remove_file(path).unwrap();
    }
    let git = work.join("git");
    let curl = work.join("curl");
    symlink("/bin/true", &git).unwrap();
    symlink("/bin/true", &curl).unwrap();
    for (program, tail) in [
        (&git, "push --force"),
        (&git, "status \"$ARGS\""),
        (&curl, "\"$URL\""),
    ] {
        let prepared = prepare(
            backend,
            &format!("{} {tail}; /bin/true", program.to_str().unwrap()),
            snapshot.clone(),
        );
        assert!(matches!(
            prepared.review(&Redactor::new(), snapshot, &CommandRules::default()),
            Err(ScriptRefusal::Command {
                decision: CommandDecision::Floor(_),
                ..
            })
        ));
    }
}

fn path_screens(backend: &Backend, root: &Path, snapshot: &Policy) {
    let work = root.join("work");
    fs::write(work.join(".env"), "fixture-only").unwrap();
    symlink(".env", work.join("alias")).unwrap();
    for source in ["/bin/cat alias; /bin/true", "/bin/true >alias"] {
        let prepared = prepare(backend, source, snapshot.clone());
        assert!(matches!(
            prepared.review(&Redactor::new(), snapshot, &CommandRules::default()),
            Err(ScriptRefusal::Command {
                decision: CommandDecision::SecretExclusion,
                ..
            } | ScriptRefusal::SecretRedirection { .. })
        ));
    }
    for target in [root.join("outside"), root.join("data/result")] {
        let prepared = prepare(
            backend,
            &format!("/bin/true >{}", target.to_str().unwrap()),
            snapshot.clone(),
        );
        assert!(matches!(
            prepared.review(&Redactor::new(), snapshot, &CommandRules::default()),
            Err(ScriptRefusal::OutsideRedirection { .. } | ScriptRefusal::SecretRedirection { .. })
        ));
    }
    symlink("loop", work.join("loop")).unwrap();
    let mut protected = snapshot.clone();
    protected.protected_paths.push("guarded/**".into());
    for source in [
        "/bin/true >guarded/result",
        "/bin/cat guarded/result; /bin/true",
        "/bin/cat loop; /bin/true",
        "/bin/true >/dev/null",
        "/bin/true >loop",
        "/bin/true >\"$TARGET\"",
        "cd /outside; /bin/true >out",
        "f() { /bin/true >out; }; f",
    ] {
        let prepared = prepare(backend, source, snapshot.clone());
        let preview = prepared
            .review(&Redactor::new(), &protected, &CommandRules::default())
            .unwrap();
        if source.contains("guarded") {
            assert!(preview.contains("protected location (fresh consent required)"));
        }
        if source.contains("loop") {
            assert!(
                preview.contains("unresolved native path")
                    || preview.contains("unresolved argument paths [\"loop\"]")
            );
        }
        if source.contains("cd ") || source.contains("f()") {
            assert!(preview.contains("destination confinement is not established"));
        }
    }
    for source in [
        "cd /outside; /bin/true >/outside/out",
        "f() { /bin/true >/outside/out; }; f",
    ] {
        let prepared = prepare(backend, source, snapshot.clone());
        assert!(matches!(
            prepared.review(&Redactor::new(), snapshot, &CommandRules::default()),
            Err(ScriptRefusal::OutsideRedirection { .. })
        ));
    }
    assert!(!root.join("outside").exists());
}

fn equal_policy_refresh(backend: &Backend, work: &Path, data: &Path, snapshot: Policy) {
    let target = work.join("new-command");
    fs::write(
        data.join("rules/global.toml"),
        format!(
            "version=1\n[[deny]]\nname='initially-inactive'\nexecutable={:?}",
            target.to_str().unwrap()
        ),
    )
    .unwrap();
    let (first, inactive) = loaded(work, data);
    assert!(inactive.denies()[0].selector.is_none());
    fs::copy("/bin/true", &target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();
    let source = format!("{} safe; /bin/true", target.to_str().unwrap());
    let prepared = prepare(backend, &source, snapshot);
    prepared
        .review(&Redactor::new(), &first, &inactive)
        .unwrap();
    let (second, current) = loaded(work, data);
    assert_eq!(
        first, second,
        "source activation must leave policy comparison equal"
    );
    assert!(current.denies()[0].selector.is_some());
    assert!(matches!(
        prepared.review(&Redactor::new(), &second, &current),
        Err(ScriptRefusal::Command {
            decision: CommandDecision::UserDeny(12),
            ..
        })
    ));
}
