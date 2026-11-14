//! Explicit path alternatives and built-in ancestors cannot silently widen rule authority.

use super::*;

#[test]
fn read_path_alternatives_require_both_destinations_inside_the_worktree() {
    for (value, resolved) in [
        ("/outside/file", "/outside/file"),
        ("alias/file", "/outside/file"),
    ] {
        let mut case = Case::new(
            "version=1\n[[rule]]\nname='read'\nexecutable='/native'\neffect='read'\noptions={allow=['--file=*','--file=path:worktree'],deny=[]}",
        );
        case.argv.push(format!("--file={value}"));
        case.paths.push((value, value, resolved, true));
        let run = case.run();
        no_intent(&run);
        assert_eq!(decisions(&run)[0].decision, Decision::Ask);
    }
}

#[test]
fn a_write_rule_cannot_remove_the_builtin_protected_ancestor_without_consent() {
    for (value, eligible) in [(".oclank", false), (".", false), ("ordinary/file", true)] {
        let mut case = Case::new(
            "version=1\n[[rule]]\nname='remove'\nexecutable='/bin/rm'\neffect='write'\noptions={allow=['-r','-f'],deny=[]}\npositionals={max=1,paths='worktree'}",
        );
        case.program = "/bin/rm";
        case.lookup = "/bin/rm";
        case.argv = vec!["/bin/rm".into(), "-rf".into(), value.into()];
        let run = case.run();
        if eligible {
            assert_eq!(run.spawned, 1);
            assert_eq!(decisions(&run)[0].decision, Decision::Allow);
        } else {
            no_intent(&run);
            assert_eq!(decisions(&run)[0].decision, Decision::Ask);
        }
    }
}
