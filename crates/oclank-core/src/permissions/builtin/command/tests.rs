use super::*;

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|word| (*word).to_owned()).collect()
}

fn paths(output_outside_git: Option<&str>) -> FloorPathFacts<'_> {
    FloorPathFacts {
        root_targets: RootTargets::RootOrUnavailable,
        output_outside_git,
    }
}

fn assert_hit(program: &str, args: &[&str], index: usize, id: &str) {
    for position in 0..3 {
        let mut names = ["ordinary"; 3];
        names[position] = program;
        let hit = floor_denial(names, &words(args), paths(None)).unwrap();
        assert_eq!((hit.index(), hit.id()), (index, id), "{names:?} {args:?}");
    }
}

#[test]
fn independent_d62_positive_cases_and_d66_additions_bind_every_program_name() {
    for flags in [&["-rf"][..], &["-fr"][..], &["-r", "-f"][..]] {
        for target in ["/", "~", "$HOME"] {
            let mut args = flags.to_vec();
            args.push(target);
            assert_hit("rm", &args, 4, "deny.rm.recursive-force-root");
        }
    }
    for (program, args, index, id) in [
        ("git", "push --force", 0, "deny.git.push-force"),
        ("git", "-C d push -vf", 0, "deny.git.push-force"),
        ("git", "push --force-with-lease=x", 0, "deny.git.push-force"),
        ("git", "branch -- -D x", 1, "deny.git.branch-delete"),
        ("git", "reflog --all expire", 2, "deny.git.reflog-expire"),
        ("git", "gc --prune=now", 3, "deny.git.gc-prune-now"),
        ("git", "gc --prune now", 3, "deny.git.gc-prune-now"),
        (
            "git",
            "gc --prune=now --prune=never",
            3,
            "deny.git.gc-prune-now",
        ),
        ("rm", "-rf /", 4, "deny.rm.recursive-force-root"),
        ("rm", "-r -f -- ~", 4, "deny.rm.recursive-force-root"),
        ("rm", "-rf $HOME", 4, "deny.rm.recursive-force-root"),
        ("sudo", "", 5, "deny.sudo"),
        ("su", "", 6, "deny.su"),
        ("doas", "", 7, "deny.doas"),
        (
            "chmod",
            "-R 755 /root-alias",
            8,
            "deny.chmod.recursive-root",
        ),
        ("chown", "-R owner /", 9, "deny.chown.recursive-root"),
        (
            "curl",
            "-o /metadata/config URL",
            10,
            "deny.curl.git-output",
        ),
        (
            "curl",
            "--output-dir store -o meta/config URL",
            10,
            "deny.curl.git-output",
        ),
        (
            "curl",
            "-o #1/config https://example.invalid/{meta,safe}",
            10,
            "deny.curl.git-output",
        ),
        ("curl", "-O URL", 10, "deny.curl.git-output"),
        ("wget", "-o.git/config URL", 11, "deny.wget.git-output"),
        ("wget", "-O URL", 11, "deny.wget.git-output"),
    ] {
        assert_hit(
            program,
            &args.split_whitespace().collect::<Vec<_>>(),
            index,
            id,
        );
    }
}

#[test]
fn incomplete_conjunctions_literal_roots_and_unrelated_programs_do_not_match() {
    for (program, args) in [
        ("git", vec!["push"]),
        ("git", vec!["push", "--forceful"]),
        ("git", vec!["branch", "-d", "x"]),
        ("git", vec!["expire", "reflog"]),
        ("git", vec!["gc", "--prune=never", "now"]),
        ("git", vec!["gc", "--prune", "never", "now"]),
        ("git", vec!["gc", "--prune=nowhere"]),
        ("rm", vec!["-rf", "./build"]),
        ("rm", vec!["-rf", "//"]),
        ("rm", vec!["-r", "/"]),
        ("rm", vec!["-f", "/"]),
        ("chmod", vec!["755", "/"]),
        ("ordinary", vec!["-rf", "/"]),
        ("wget", vec!["--unknown", "URL"]),
    ] {
        assert_eq!(
            floor_denial([program; 3], &words(&args), paths(None)),
            None,
            "{program} {args:?}"
        );
    }
}

#[test]
fn path_evidence_is_conservative_and_bound_to_the_exact_output_text() {
    let args = words(&["-sSL", "-o", "out.tgz", "URL"]);
    assert_eq!(
        floor_denial(["curl"; 3], &args, paths(Some("out.tgz"))),
        None
    );
    let unrelated = words(&["-o", "out.tgz", ".git/config"]);
    assert_eq!(
        floor_denial(["curl"; 3], &unrelated, paths(Some("out.tgz"))),
        None
    );
    for evidence in [None, Some("another.tgz")] {
        assert_eq!(
            floor_denial(["curl"; 3], &args, paths(evidence))
                .unwrap()
                .index(),
            10
        );
    }
    let args = words(&["-R", "./x"]);
    assert_eq!(
        floor_denial(["chmod"; 3], &args, paths(None))
            .unwrap()
            .index(),
        8
    );
    let checked = FloorPathFacts {
        root_targets: RootTargets::NoRoot,
        output_outside_git: None,
    };
    assert_eq!(floor_denial(["chmod"; 3], &args, checked), None);
    assert_eq!(floor_denial(["ordinary"; 3], &args, paths(None)), None);
}

#[test]
fn earliest_catalog_row_wins_regardless_of_program_name_order() {
    let names = ["sudo", "git", "su"];
    assert_eq!(
        floor_denial(names, &words(&["push", "--force"]), paths(None))
            .unwrap()
            .index(),
        0
    );
    assert_eq!(floor_denial(names, &[], paths(None)).unwrap().index(), 5);
}
