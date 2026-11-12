use super::*;

#[test]
fn every_shell_and_launcher_name_binds_in_each_program_position() {
    for (catalog, names, expected) in [
        (
            SHELLS.as_slice(),
            "sh ash bash dash zsh ksh ksh93 mksh csh tcsh fish pwsh",
            MandatoryApproval::Shell,
        ),
        (
            LAUNCHERS.as_slice(),
            "env nice nohup timeout time stdbuf setsid chroot xargs parallel flock ionice chrt taskset unshare nsenter script watch strace command exec busybox toybox ssh",
            MandatoryApproval::Launcher,
        ),
    ] {
        let golden = names.split_whitespace().collect::<Vec<_>>();
        assert_eq!(catalog, golden);
        for name in golden {
            for position in 0..3 {
                let mut programs = ["ordinary"; 3];
                programs[position] = name;
                assert_eq!(
                    mandatory_approval(programs, None),
                    Some(expected),
                    "{programs:?}"
                );
                assert_eq!(
                    mandatory_approval(programs, Some("status")),
                    Some(expected),
                    "{programs:?}"
                );
            }
        }
    }
}

#[test]
fn git_read_exception_requires_all_three_exact_names_and_the_first_argument() {
    let reads = [
        "status",
        "diff",
        "log",
        "show",
        "blame",
        "ls-files",
        "rev-parse",
    ];
    assert_eq!(GIT_READ, reads);
    for read in reads {
        assert_eq!(mandatory_approval(["git"; 3], Some(read)), None);
        for alias in ["g", "git-lfs", "git-", "Git"] {
            for position in 0..3 {
                let mut names = ["git"; 3];
                names[position] = alias;
                assert_eq!(
                    mandatory_approval(names, Some(read)),
                    Some(MandatoryApproval::Git),
                    "{names:?} {read}"
                );
            }
        }
    }
    for argument in [
        None,
        Some("push"),
        Some("-C"),
        Some("--version"),
        Some("Status"),
        Some("status "),
    ] {
        assert_eq!(
            mandatory_approval(["git"; 3], argument),
            Some(MandatoryApproval::Git)
        );
    }
    for name in ["git", "git-lfs", "git-"] {
        for position in 0..3 {
            let mut names = ["ordinary"; 3];
            names[position] = name;
            assert_eq!(
                mandatory_approval(names, Some("status")),
                Some(MandatoryApproval::Git)
            );
        }
    }
}

#[test]
fn form_precedence_and_fixed_reasons_do_not_depend_on_name_position() {
    for names in [
        ["git", "env", "sh"],
        ["sh", "git", "env"],
        ["env", "sh", "git"],
    ] {
        assert_eq!(
            mandatory_approval(names, Some("status")),
            Some(MandatoryApproval::Shell)
        );
    }
    assert_eq!(
        mandatory_approval(["git", "env", "ordinary"], None),
        Some(MandatoryApproval::Launcher)
    );
    for (form, reason) in [
        (
            MandatoryApproval::Shell,
            "Command runs a shell and asks every time.",
        ),
        (
            MandatoryApproval::Launcher,
            "Command launches another command and asks every time.",
        ),
        (
            MandatoryApproval::Git,
            "Git command outside the read subcommands asks every time.",
        ),
    ] {
        assert_eq!(form.reason(), reason);
    }
}

#[test]
fn names_are_exact_and_arguments_do_not_select_a_form() {
    for name in [
        "Sh",
        "BASH",
        "mybash",
        "bash5",
        "sshx",
        "gitx",
        "libgit",
        "git_foo",
        r"folder\git",
        "ordinary",
    ] {
        assert_eq!(mandatory_approval([name; 3], Some("git")), None, "{name}");
    }
    assert_eq!(mandatory_approval(["ordinary"; 3], Some("sh")), None);
}
