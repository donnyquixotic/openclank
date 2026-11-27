use std::collections::HashMap;
use std::fs;

use super::*;
use crate::permissions::RuleFiles;
use crate::record::PermissionMode::{AutoEdit, FullAuto, ReadOnly};
use crate::scratch::Scratch;

use Decision::{Allow, Ask, Deny};
use PermissionMode::Ask as AskMode;

/// A repository at `repo` with a `src` directory, global rules from
/// `global`, and `config` as its `.openclank/config.toml` when given.
struct Fixture {
    _scratch: Scratch,
    workspace: Workspace,
    files: RuleFiles,
    /// `src/scratch.rs` and `../outside.rs` as the session wrote them, and
    /// `src/changed.rs` and `src/swapped.rs`, changed since, the second to
    /// text of the same length.
    created: HashMap<PathBuf, Written>,
}

fn fixture(global: &str, config: Option<&str>) -> Fixture {
    let scratch = Scratch::new();
    scratch.file("config/rules.toml", global);
    scratch.file("repo/src/main.rs", "");
    for (path, now) in [
        ("repo/src/scratch.rs", "made"),
        ("outside.rs", "made"),
        ("repo/src/changed.rs", "replaced"),
        ("repo/src/swapped.rs", "mine"),
    ] {
        scratch.file(path, now);
    }
    fs::create_dir_all(scratch.join("repo/.git")).unwrap();
    fs::create_dir_all(scratch.join("data")).unwrap();
    for program in [
        "bin/cargo",
        "bin/node",
        "bin/time",
        "bin/exec",
        "repo/bin/devtool",
        "repo/bin/climbs",
    ] {
        scratch.file(program, "");
    }
    if let Some(config) = config {
        scratch.file("repo/.openclank/config.toml", config);
    }
    let workspace = Workspace::open(&scratch.join("repo"), &[]).unwrap();
    let files = RuleFiles::new(
        &workspace,
        Some(&scratch.join("config")),
        &scratch.join("data"),
    );
    let created = [
        workspace.root().join("src/scratch.rs"),
        scratch.join("outside.rs"),
        workspace.root().join("src/changed.rs"),
        workspace.root().join("src/swapped.rs"),
    ]
    .into_iter()
    .map(|path| (fs::canonicalize(path).unwrap(), Written::of(b"made")))
    .collect();
    Fixture {
        _scratch: scratch,
        workspace,
        created,
        files,
    }
}

impl Fixture {
    fn verdict(&self, mode: PermissionMode, command: &str) -> Verdict {
        self.verdict_in(Shell::Posix, mode, command, false)
    }

    /// The verdict on `command` in `shell`, for a call that asks to leave
    /// the sandbox when `leaving`.
    fn verdict_in(
        &self,
        shell: Shell,
        mode: PermissionMode,
        command: &str,
        leaving: bool,
    ) -> Verdict {
        let rules = self.files.load();
        // The `PATH` finds `cargo` and `node` outside the workspace,
        // `devtool` inside it, `climbs` through `..` into it, and `dangling`
        // where nothing resolves.
        let outside = self.workspace.root().parent().unwrap();
        let locate = |program: &str| match program {
            "cargo" | "node" | "time" | "exec" => Some(outside.join("bin").join(program)),
            // As a PowerShell command names them, an extension included.
            "cargo.exe" => Some(outside.join("bin/cargo")),
            "devtool" | "git.cmd" => Some(self.workspace.root().join("bin/devtool")),
            "climbs" => Some(outside.join("bin/../repo/bin/climbs")),
            "dangling" => Some(outside.join("missing/dangling")),
            _ => None,
        };
        let context = Context {
            mode,
            rules: &rules,
            workspace: &self.workspace,
            project_rules: self.files.project(),
            locate: &locate,
            created: &self.created,
            shell,
        };
        if leaving {
            decide_outside_sandbox(command, &context)
        } else {
            decide(command, &context)
        }
    }

    fn check(&self, rows: &[(PermissionMode, &str, Decision)]) {
        for &(mode, command, expected) in rows {
            let verdict = self.verdict(mode, command);
            assert_eq!(
                verdict.decision, expected,
                "{mode:?} `{command}`: {verdict:?}"
            );
        }
    }

    fn always(&self, mode: PermissionMode, command: &str) -> Vec<String> {
        self.verdict(mode, command)
            .always
            .iter()
            .map(ToString::to_string)
            .collect()
    }
}

const RULES: &str = r#"
allow = ["cargo test", "cat .env.local", "cat notes", "git push origin feature"]
ask = ["cargo publish"]
deny = ["make clean"]
"#;

#[test]
fn modes_decide_commands_no_rule_covers() {
    fixture("", None).check(&[
        (ReadOnly, "ls -la", Allow),
        (ReadOnly, "cargo build", Ask),
        (AskMode, "git status", Allow),
        (AskMode, "cargo build", Ask),
        (AutoEdit, "cargo build", Ask),
        (AutoEdit, "mkdir -p build/out", Allow),
        (AskMode, "mkdir -p build/out", Ask),
        (FullAuto, "cargo build", Allow),
        (FullAuto, "ls > listing.txt", Allow),
    ]);
}

#[test]
fn allow_rules_match_by_prefix_except_in_read_only() {
    fixture(RULES, None).check(&[
        (AskMode, "cargo test", Allow),
        (AskMode, "cargo test --release -p core", Allow),
        (AutoEdit, "cargo test", Allow),
        (ReadOnly, "cargo test", Ask),
        (AskMode, "cargo testing", Ask),
        (AskMode, "cargo", Ask),
    ]);
}

#[test]
fn every_part_of_a_compound_command_needs_a_match() {
    fixture(RULES, None).check(&[
        (AskMode, "cargo test && git diff", Allow),
        (AskMode, "cargo test; cargo build", Ask),
        (AskMode, "ls | wc -l", Allow),
        (AskMode, "cargo test 2>&1 | tail -n 20", Allow),
        (AskMode, "cargo test > out.txt", Ask),
        (AskMode, "cargo test $(echo x)", Ask),
        (AskMode, "(cargo test)", Ask),
        (AskMode, "cat <<EOF\nx\nEOF", Ask),
        (AskMode, "if true; then ls; fi", Ask),
        (AskMode, "case x in x) ls;; esac", Ask),
        (FullAuto, "case x in x) ls;; esac", Ask),
    ]);
}

#[test]
fn a_compound_command_names_the_parts_that_ask_when_others_would_run() {
    let fixture = fixture(RULES, None);
    let reason = |command| fixture.verdict(AskMode, command).reason;
    assert_eq!(
        reason("cargo test && cargo clippy"),
        "`cargo clippy` needs approval; the rest of the command would run without asking."
    );
    assert_eq!(
        reason("make; ls; cargo build --release"),
        "`make` and `cargo build --release` need approval; the rest of the command would run without asking."
    );
    assert_eq!(
        reason("cargo test; echo \"exit:$?\""),
        "`echo \"exit:$?\"` needs approval; the rest of the command would run without asking."
    );
    assert_eq!(reason("cargo build"), "");
    assert_eq!(reason("make && cargo build"), "");
}

#[test]
fn a_version_check_of_a_program_outside_the_workspace_runs() {
    fixture("", None).check(&[
        (AskMode, "cargo --version", Allow),
        (ReadOnly, "node --version", Allow),
        (AutoEdit, "cargo --version", Allow),
        // `-V` is verbose in vi and others, not always the version.
        (AskMode, "node -V", Ask),
        (AskMode, "devtool --version", Ask),
        (AskMode, "climbs --version", Ask),
        (AskMode, "dangling --version", Ask),
        (AskMode, "missing --version", Ask),
        (AskMode, "./cargo --version", Ask),
        (AskMode, "cargo --version --verbose", Ask),
        (AskMode, "cargo -v", Ask),
        (AskMode, "PATH=bin cargo --version", Ask),
        (AskMode, "CI=1 cargo --version", Ask),
        (AskMode, "timeout 5 cargo --version", Ask),
        (AskMode, "time -p cargo --version", Ask),
        (AskMode, "$TOOL --version", Ask),
        (AskMode, "time --version", Ask),
        (AskMode, "exec --version", Ask),
        (AskMode, "\"time\" rm -rf /", Deny),
        (AskMode, "timeout 5 time \"-p\" rm -rf /", Deny),
    ]);
}

#[test]
fn a_version_check_runs_without_asking_only_as_the_whole_command() {
    fixture("", None).check(&[
        (AskMode, "cargo --version && node --version", Ask),
        (AskMode, "git status && node --version", Ask),
        (AskMode, "cd src && cargo --version", Ask),
        (AutoEdit, "cp src/main.rs bin/cargo && cargo --version", Ask),
    ]);
}

#[test]
fn auto_edit_removes_only_files_the_session_created() {
    fixture("", None).check(&[
        (AutoEdit, "rm src/scratch.rs", Allow),
        (AutoEdit, "rm -f -- src/scratch.rs", Allow),
        (AutoEdit, "rm --force ./src/../src/scratch.rs", Allow),
        (AutoEdit, "rm src/main.rs", Ask),
        (AutoEdit, "rm src/scratch.rs src/main.rs", Ask),
        (AutoEdit, "rm -r src/scratch.rs", Ask),
        (AutoEdit, "rm src/*.rs", Ask),
        (AutoEdit, "rm", Ask),
        (AutoEdit, "rm -f", Ask),
        (AutoEdit, "cd src && rm scratch.rs", Ask),
        (AutoEdit, "rm ../outside.rs", Ask),
        (AutoEdit, "rm src/changed.rs", Ask),
        (AutoEdit, "rm src/swapped.rs", Ask),
        (AutoEdit, "rm src/scratch.rs -f", Ask),
        (AutoEdit, "rm src/scratch.rs --force", Ask),
        (AutoEdit, "rm src/scratch.rs -- -f", Ask),
        (AutoEdit, "rm -- -f", Ask),
        (
            AutoEdit,
            "mv src/main.rs src/scratch.rs && rm src/scratch.rs",
            Ask,
        ),
        (AutoEdit, "ls src && rm src/scratch.rs", Allow),
        (AskMode, "rm src/scratch.rs", Ask),
    ]);
}

#[test]
fn wrappers_and_safe_assignments_are_looked_past() {
    fixture(RULES, None).check(&[
        (AskMode, "timeout 60 cargo test", Allow),
        (AskMode, "nice -n 5 nohup cargo test", Allow),
        (AskMode, "RUST_LOG=debug RUST_BACKTRACE=1 cargo test", Allow),
        (AskMode, "LD_PRELOAD=x.so cargo test", Ask),
        (AskMode, "NO_COLOR=1 git status", Allow),
        (AskMode, "CI=$((PATH=0)) ls", Ask),
        (AskMode, "CI=$[PATH=0] ls", Ask),
        (AskMode, "CI=\"$HOME\" ls", Ask),
        (AskMode, "PAGER=evil git log", Ask),
        (AskMode, "env cargo test", Ask),
    ]);
}

#[test]
fn deny_rules_refuse_anywhere_in_the_command() {
    fixture(RULES, None).check(&[
        (AskMode, "make clean", Deny),
        (AskMode, "make clean all", Deny),
        (AskMode, "ls && make clean", Deny),
        (AskMode, "(make clean)", Deny),
        (AskMode, "echo $(make clean)", Deny),
        (AskMode, "if true; then make clean; fi", Deny),
        (AskMode, "CI=1 make clean", Deny),
        (AskMode, "LD_PRELOAD=x make clean", Deny),
        (FullAuto, "make clean", Deny),
        (ReadOnly, "make clean", Deny),
        (AskMode, "make", Ask),
    ]);
}

#[test]
fn the_built_in_deny_list_refuses_catastrophes() {
    fixture(RULES, None).check(&[
        (FullAuto, "rm -rf /", Deny),
        (FullAuto, "rm -fr ~", Deny),
        (FullAuto, "sudo rm -r -f /*", Allow),
        (FullAuto, "/bin/rm --recursive --force ~/", Deny),
        (FullAuto, "rm -rf ./build", Allow),
        (FullAuto, "rm -r /", Allow),
        (FullAuto, "mkfs.ext4 /dev/sda1", Deny),
        (FullAuto, "dd if=x of=/dev/sda", Deny),
        (FullAuto, "dd if=x of=disk.img", Allow),
    ]);
}

#[test]
fn push_asks_unless_a_rule_allows_it() {
    fixture(RULES, None).check(&[
        (AskMode, "git push", Ask),
        (FullAuto, "git push origin main", Ask),
        (FullAuto, "git -C . push", Ask),
        (FullAuto, "(git push)", Ask),
        (AskMode, "git push origin feature", Allow),
        (FullAuto, "git push origin feature", Allow),
        // A force push is a push.
        (FullAuto, "git push --force", Ask),
        (FullAuto, "git -C . push -fu origin main", Ask),
        (AskMode, "git push origin feature --force", Allow),
        (AskMode, "git push origin feature --force-with-lease", Allow),
        (FullAuto, "git fetch && git pull", Allow),
    ]);
}

#[test]
fn ask_rules_ask_even_where_an_allow_or_the_mode_would_not() {
    let fixture = fixture(RULES, Some("ask = [\"cargo test --release\"]\n"));
    fixture.check(&[
        (AskMode, "cargo publish", Ask),
        (FullAuto, "cargo publish --dry-run", Ask),
        (FullAuto, "(cargo publish)", Ask),
        (AskMode, "cargo test --release", Ask),
        (AskMode, "cargo test", Allow),
    ]);
    assert_eq!(
        fixture.always(AskMode, "cargo publish"),
        Vec::<String>::new()
    );
}

#[test]
fn built_in_read_only_commands_ask_for_flags_that_write_or_run() {
    fixture("", None).check(&[
        (AskMode, "find . -name '*.rs'", Allow),
        (AskMode, "find . -name x -delete", Ask),
        (AskMode, "find . -exec rm {} ;", Ask),
        (AskMode, r"find . -maxdepth 0 {-exec,sh,-c,x,\;}", Ask),
        (AskMode, "find . -name '{a,b}.rs'", Allow),
        (AskMode, "echo {1..3}", Ask),
        (AskMode, "echo '{a,b}' \"{1..3}\" a,b}", Allow),
        (AskMode, "echo {}", Ask),
        (AskMode, r"find . -maxdepth 0 {-exec,sh,-c,'x',{},\;}", Ask),
        (AskMode, "printf '%q%n' x PATH", Ask),
        (AskMode, "printf '%q' x", Allow),
        (AskMode, "printf %n PATH", Ask),
        (AskMode, "printf %ln PATH", Ask),
        (AskMode, "printf -- '%5n' PATH", Ask),
        (AskMode, "printf '%s\\n' '%n'", Allow),
        (AskMode, "test -v 'X[PATH=0]'", Ask),
        (AskMode, "[ -v X ]", Ask),
        (AskMode, "test -f Cargo.toml", Allow),
        (AskMode, "rg TODO src", Allow),
        (AskMode, "rg --pre=cat TODO", Ask),
        (AskMode, "git diff HEAD~1", Allow),
        (AskMode, "git diff --output=patch", Ask),
        (AskMode, "git log --ext-diff", Ask),
        (AskMode, "git --no-pager log -n 3", Allow),
        (AskMode, "git branch -a", Allow),
        (AskMode, "git branch -D old", Ask),
        (AskMode, "git remote -v", Allow),
        (AskMode, "git remote add x y", Ask),
        (AskMode, "git commit -m x", Ask),
        (AskMode, "ps aux", Allow),
        (AskMode, "ps e", Ask),
        (AskMode, "sort -o out names", Ask),
        (AskMode, "sort -ro out names", Ask),
        (AskMode, "sort -r names", Allow),
        (AskMode, "uniq names", Allow),
        (AskMode, "uniq names out", Ask),
        (AskMode, "sed -n 1,20p src/main.rs", Allow),
        (AskMode, "sed -n '$p' src/main.rs", Allow),
        (AskMode, "sed -i s/a/b/ src/main.rs", Ask),
        (AskMode, "sed -n 'w out' src/main.rs", Ask),
        (AskMode, "tree -o out", Ask),
        (AskMode, "date -s now", Ask),
        (AskMode, "grep -n 'end$' src/main.rs", Allow),
    ]);
}

#[test]
fn built_in_read_only_commands_ask_for_paths_outside_or_expanded() {
    fixture("", None).check(&[
        (AskMode, "cat src/main.rs", Allow),
        (AskMode, "cat /etc/passwd", Ask),
        (AskMode, "cat ~/.bashrc", Ask),
        (AskMode, "cat ../outside", Ask),
        (AskMode, "grep --file=/etc/x y", Ask),
        (AskMode, "echo $HOME", Ask),
        (AskMode, "git log main..feature", Allow),
        (AskMode, "/bin/ls", Ask),
    ]);
}

#[test]
fn cd_stays_read_only_inside_the_workspace_and_not_beside_git() {
    fixture("", None).check(&[
        (AskMode, "cd src && ls", Allow),
        (AskMode, "cd {..,}; ls", Ask),
        (AskMode, "cd src && git status", Ask),
        (AskMode, "cd . && git status", Allow),
        (AskMode, "cd /tmp && ls", Ask),
        (AskMode, "cd", Ask),
        (AskMode, "cd missing-dir", Allow),
    ]);
}

#[test]
fn a_leading_cd_to_the_root_is_looked_past_and_the_rest_judged_alone() {
    let fixture = fixture("", None);
    let root = fixture.workspace.root().display().to_string();
    let to_top = "cd \"$(git rev-parse --show-toplevel)\"";
    fixture.check(&[
        (AskMode, &format!("{to_top} && git diff HEAD"), Allow),
        (
            AskMode,
            "cd $(git rev-parse --show-toplevel) && ls src",
            Allow,
        ),
        (AskMode, &format!("cd {root} && git status"), Allow),
        (AskMode, &format!("{to_top} && rm -rf /"), Deny),
        (AskMode, &format!("{to_top} && cargo test"), Ask),
        // Alone, or into a folder below, it isn't looked past.
        (AskMode, to_top, Ask),
        (AskMode, "cd src && git status", Ask),
    ]);
    // What asks now offers a lasting answer for the rest.
    assert_eq!(
        fixture.always(AskMode, &format!("{to_top} && cargo test")),
        ["cargo test"]
    );
}

#[test]
fn only_the_exact_spellings_of_a_cd_to_the_root_are_read_past() {
    fixture("", None).check(&[
        // A comment can't hide what runs after it behind the cd.
        (AskMode, "cd . # && echo '\ntouch unapproved #'", Ask),
        (AskMode, "cd . # && echo '\nrm -rf / #'", Deny),
        // Nor can an assignment that changes what runs next.
        (AskMode, "CI=$((PATH=0)) cd . && git status", Ask),
        // `..` through a link can land elsewhere than the root.
        (AskMode, "cd src/.. && git status", Ask),
        (AskMode, "cd . && git status", Allow),
    ]);
}

#[test]
fn outside_the_sandbox_the_top_level_idioms_git_needs_a_rule_too() {
    let to_top = "cd \"$(git rev-parse --show-toplevel)\" && printf ok";
    let only_printf = fixture("allow = [\"printf ok\"]\n", None);
    let both = fixture("allow = [\"printf ok\", \"git rev-parse\"]\n", None);

    assert_eq!(
        only_printf
            .verdict_in(Shell::Posix, AskMode, to_top, true)
            .decision,
        Ask
    );
    assert_eq!(
        both.verdict_in(Shell::Posix, AskMode, to_top, true)
            .decision,
        Allow
    );
}

#[test]
fn the_top_level_idiom_is_looked_past_only_when_the_root_is_the_top_level_of_its_repository() {
    let fixture = fixture("", None);
    let below = Workspace::open(&fixture.workspace.root().join("src"), &[]).unwrap();
    let fixture = Fixture {
        workspace: below,
        ..fixture
    };

    let verdict = fixture.verdict(AskMode, "cd \"$(git rev-parse --show-toplevel)\" && ls");

    assert_eq!(verdict.decision, Ask);
    assert_eq!(verdict.always, Vec::new());
}

#[test]
fn naming_a_secret_asks_unless_your_rule_names_it() {
    fixture(RULES, Some("exclude = [\"notes\"]\n")).check(&[
        (AskMode, "cat .env", Ask),
        (AskMode, "cat .env.example", Allow),
        (FullAuto, "cat .env", Ask),
        (FullAuto, "(cat .env)", Ask),
        (AskMode, "cat .env.local", Allow),
        (AskMode, "cat ~/.ssh/id_rsa", Ask),
        (AskMode, "grep KEY --file=.env", Ask),
        (AskMode, "cat notes", Allow),
        (AskMode, "head notes", Ask),
        (AutoEdit, "touch .env", Ask),
    ]);
}

#[test]
fn auto_edit_runs_file_commands_only_where_an_edit_could_change_files() {
    fixture("", None).check(&[
        (AutoEdit, "touch src/new.rs", Allow),
        (AutoEdit, "cp src/main.rs src/copy.rs", Allow),
        (AutoEdit, "mv src/main.rs src/lib.rs", Allow),
        (AutoEdit, "mkdir --mode=700 build", Allow),
        (AutoEdit, "mv src/main.rs ../away.rs", Ask),
        (AutoEdit, "cp src/main.rs /tmp/x", Ask),
        (AutoEdit, "touch .git/hooks/pre-commit", Ask),
        (AutoEdit, "cp x .openclank/config.toml", Ask),
        (AutoEdit, "touch $HOME/x", Ask),
        (AutoEdit, "mkdir", Ask),
        (AutoEdit, "rm src/main.rs", Ask),
        (AutoEdit, "sed -i s/a/b/ src/main.rs", Ask),
    ]);
}

#[test]
fn a_bad_rules_file_makes_every_command_ask_but_denies_still_refuse() {
    let fixture = fixture("allow = [\"cargo test\"]\nunknown = 1\n", None);
    fixture.check(&[
        (AskMode, "ls", Ask),
        (AskMode, "cargo test", Ask),
        (FullAuto, "cargo build", Ask),
        (FullAuto, "rm -rf /", Deny),
    ]);
    let reason = fixture.verdict(AskMode, "ls").reason;
    assert!(reason.contains("rules.toml, line 2"), "{reason}");
    assert!(
        reason.contains("every command asks until it is fixed"),
        "{reason}"
    );
}

#[test]
fn always_saves_two_words_or_the_exact_command_for_each_part_that_asked() {
    let fixture = fixture("", None);
    assert_eq!(
        fixture.always(AskMode, "cargo build --release"),
        ["cargo build"]
    );
    assert_eq!(
        fixture.always(AskMode, "npm run build && npm test && ls"),
        ["npm run", "npm test"]
    );
    assert_eq!(fixture.always(AskMode, "make"), ["make"]);
    assert_eq!(
        fixture.always(AskMode, "python3 scripts/gen.py --all"),
        ["python3 scripts/gen.py --all"]
    );
    assert_eq!(
        fixture.always(AskMode, "bash -c 'make all'"),
        ["bash -c 'make all'"]
    );
    assert_eq!(
        fixture.always(AskMode, "git push origin main"),
        ["git push"]
    );
    assert_eq!(fixture.always(FullAuto, "git push"), ["git push"]);
    assert_eq!(fixture.always(AskMode, "make && make"), ["make"]);
    for none in [
        "cat .env",
        "make > log",
        "a; b; c; d; e; f",
        "case x in x) ls;; esac",
    ] {
        assert!(fixture.always(AskMode, none).is_empty(), "{none}");
    }
    assert_eq!(fixture.always(ReadOnly, "make"), Vec::<String>::new());
}

#[test]
fn a_saved_always_rule_allows_the_command_next_time() {
    let fixture = fixture("", None);
    let rules = fixture
        .verdict(AskMode, "cargo build -p core && npm test")
        .always;
    fixture.files.save(&rules).unwrap();
    fixture.check(&[
        (AskMode, "cargo build -p core && npm test", Allow),
        (AskMode, "cargo build", Allow),
        (AskMode, "npm install", Ask),
    ]);
}

#[test]
fn the_reason_names_the_rule_and_its_file() {
    let fixture = fixture(RULES, None);
    let verdict = fixture.verdict(AskMode, "make clean");
    assert!(
        verdict.reason.starts_with("Rule `make clean` in "),
        "{verdict:?}"
    );
    assert!(verdict.reason.ends_with("rules.toml denies this command."));
    assert_eq!(
        fixture.verdict(AskMode, "rm -rf /").reason,
        "The built-in deny list refuses removing / or ~ recursively."
    );
    assert_eq!(
        fixture.verdict(AskMode, "ls").reason,
        "A built-in read-only command."
    );
}

#[test]
fn assignments_alone_ask_unless_they_set_safe_variables() {
    fixture("", None).check(&[
        (AskMode, "PATH=.; ls", Ask),
        (AskMode, "CI=1; ls", Allow),
        (AskMode, "printf -v PATH .; ls", Ask),
        (AskMode, "printf '%s' x", Allow),
    ]);
}

#[test]
fn an_unsafe_assignment_asks_with_its_reason_and_offers_no_rule() {
    let fixture = fixture(RULES, None);
    for command in ["PYTHONPATH=. pytest", "LD_PRELOAD=x git push"] {
        let verdict = fixture.verdict(AskMode, command);
        assert_eq!(verdict.decision, Ask, "{command}");
        assert_eq!(fixture.always(AskMode, command), Vec::<String>::new());
        assert!(
            verdict
                .reason
                .contains("It sets a variable that can change what runs."),
            "{command}: {}",
            verdict.reason
        );
    }
}

#[test]
fn a_wrapper_whose_words_expand_is_not_set_aside() {
    fixture(RULES, None).check(&[
        (AskMode, "timeout ${DURATION:-1 ./evil} ls", Ask),
        (AskMode, "timeout $D cargo test", Ask),
        (AskMode, "timeout 5 cargo test", Allow),
        (AskMode, "timeout {1,./evil} ls", Ask),
        (AskMode, "nice -n * ls", Ask),
    ]);
}

#[test]
fn quoting_that_decodes_escapes_is_unreadable() {
    fixture("", None).check(&[(AskMode, "cat $'\\x2eenv'", Ask)]);
}

#[test]
fn auto_edit_file_commands_need_literal_paths_checked_where_they_land() {
    fixture("", None).check(&[
        (AutoEdit, "PATH=. touch out", Ask),
        (AutoEdit, "cd .git && cp HEAD config", Ask),
        (AutoEdit, "cd src && touch new.rs", Ask),
        (AutoEdit, "cp -t.git config", Ask),
        (AutoEdit, "cp -t/tmp payload", Ask),
        (AutoEdit, "cp -t build src/main.rs", Allow),
        (AutoEdit, "cp -rt build src", Allow),
        (AutoEdit, "cp -tr build src", Ask),
        (AutoEdit, "mkdir -pv build/out", Allow),
        (AutoEdit, "touch .{git,cache}/config", Ask),
        (AutoEdit, "cp config .g[i]t/config", Ask),
        (AutoEdit, "touch src/*.rs", Ask),
        (AutoEdit, "cp --target-directory${IFS}.git config", Ask),
        (AutoEdit, "mkdir --mode=$M build", Ask),
    ]);
}

#[test]
fn your_rule_overrides_an_exclusion_only_for_the_files_it_names() {
    fixture(RULES, None).check(&[
        (AskMode, "cat .env.local", Allow),
        (AskMode, "cat .env.local .env.production", Ask),
    ]);
}

mod autonomy;
mod powershell;
