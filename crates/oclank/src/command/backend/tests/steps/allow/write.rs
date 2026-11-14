//! Actual destructive argv remains behind protected and Git ancestor eligibility checks.

use super::*;

#[test]
fn ordinary_write_rule_refuses_the_main_repository_ancestor_in_a_linked_layout() {
    client::tests::driver("step-allow-write-git-ancestor");
}
#[test]
fn ordinary_write_rule_accepts_a_safe_sibling_in_a_linked_layout() {
    client::tests::driver("step-allow-write-sibling");
}
#[test]
fn ordinary_write_rule_refuses_builtin_ancestors_with_actual_native_facts() {
    for case in ["step-allow-write-config-ancestor", "step-allow-write-root"] {
        client::tests::driver(case);
    }
}

pub(super) fn invocation(work: &Path, data: &Path, case: &str) -> Invocation {
    let private = work.join("main/.git/worktrees/linked");
    fs::create_dir_all(work.join("main/.git/objects")).unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::write(work.join("main/.git/HEAD"), b"retained metadata").unwrap();
    fs::write(work.join("main/.git/config"), b"not evaluated").unwrap();
    fs::write(work.join(".git"), format!("gitdir: {}", private.display())).unwrap();
    fs::write(private.join("HEAD"), b"not read").unwrap();
    fs::write(private.join("commondir"), b"../..").unwrap();
    fs::write(
        private.join("gitdir"),
        work.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    fs::create_dir_all(work.join(".oclank/worktrees")).unwrap();
    fs::write(work.join(".oclank/config.toml"), b"retained config").unwrap();
    fs::create_dir(work.join("sibling")).unwrap();
    fs::write(work.join("sibling/removable"), b"safe target").unwrap();
    let binding = crate::repository::Selection::discover(work, data)
        .unwrap()
        .binding()
        .unwrap();
    assert!(matches!(&binding, Binding::Repository { .. }));
    let target = match case {
        "step-allow-write-git-ancestor" => "main",
        "step-allow-write-config-ancestor" => ".oclank",
        "step-allow-write-root" => ".",
        "step-allow-write-sibling" => "sibling",
        _ => panic!("write fixture mode"),
    };
    let args =
        serde_json::from_value(serde_json::json!({"argv":["/bin/rm","-rf",target],"timeout_s":5}))
            .unwrap();
    let canonical = fs::canonicalize("/bin/rm").unwrap();
    let (policy, commands) = loaded(&format!(
        "version=1\n[[rule]]\nname='remove'\nexecutable={:?}\neffect='write'\noptions={{allow=['-r','-f'],deny=[]}}\npositionals={{max=1,paths='worktree'}}",
        canonical.to_str().unwrap()
    ));
    Invocation {
        args,
        policy,
        commands,
        binding,
        allowed: case == "step-allow-write-sibling",
    }
}

pub(super) fn verify(work: &Path, case: &str) {
    assert_eq!(
        fs::read(work.join("main/.git/HEAD")).unwrap(),
        b"retained metadata"
    );
    assert_eq!(
        fs::read(work.join(".oclank/config.toml")).unwrap(),
        b"retained config"
    );
    assert_eq!(
        work.join("sibling").exists(),
        case != "step-allow-write-sibling"
    );
}
