use std::collections::HashMap;
use std::fs;

use super::*;
use crate::permissions::RuleFiles;
use crate::record::PermissionMode::{Auto, Read};
use crate::scratch::Scratch;

use Decision::{Allow, Ask, Deny};
use PermissionMode::{Allow as AllowMode, Ask as AskMode};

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
        "bin/git",
        "bin/make",
        "bin/yarn",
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
        self.verdict_in(Shell::Bash, mode, command, false)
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
        // The `PATH` finds `git`, `cargo` and the others named here
        // outside the workspace, `gcc` inside it, `clang`
        // through `..` into it, and `bash` where nothing resolves.
        let outside = self.workspace.root().parent().unwrap();
        let locate = |program: &str| match program {
            "cargo" | "node" | "git" | "make" | "yarn" | "time" | "exec" => {
                Some(outside.join("bin").join(program))
            }
            // As a PowerShell command names them, an extension included.
            "git.exe" => Some(outside.join("bin/git")),
            "gcc" | "git.cmd" => Some(self.workspace.root().join("bin/devtool")),
            "clang" => Some(outside.join("bin/../repo/bin/climbs")),
            "bash" => Some(outside.join("missing/dangling")),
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
        (Read, "ls -la", Allow),
        (Read, "cargo build", Ask),
        (AskMode, "git status", Allow),
        (AskMode, "cargo build", Ask),
        (AllowMode, "cargo build", Ask),
        (AllowMode, "mkdir -p build/out", Allow),
        (AskMode, "mkdir -p build/out", Ask),
        (Auto, "cargo build", Allow),
        (Auto, "ls > listing.txt", Allow),
    ]);
}

#[test]
fn allow_rules_match_by_prefix_except_in_read_only() {
    fixture(RULES, None).check(&[
        (AskMode, "cargo test", Allow),
        (AskMode, "cargo test --release -p core", Allow),
        (AllowMode, "cargo test", Allow),
        (Read, "cargo test", Ask),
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
        (Auto, "case x in x) ls;; esac", Ask),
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
fn a_version_check_of_a_named_program_outside_the_workspace_runs() {
    fixture("", None).check(&[
        (AskMode, "git --version", Allow),
        (Read, "make --version", Allow),
        (AllowMode, "git --version", Allow),
        // Each reads the project's files to choose what runs: `.yarnrc`,
        // `rust-toolchain.toml`, a version manager's pins.
        (AskMode, "yarn --version", Ask),
        (AskMode, "cargo --version", Ask),
        (AskMode, "node --version", Ask),
        // `-V` is verbose in vi and others, not always the version.
        (AskMode, "git -V", Ask),
        // Listed, but found inside the workspace, through `..` into it,
        // where nothing resolves, or not at all.
        (AskMode, "gcc --version", Ask),
        (AskMode, "clang --version", Ask),
        (AskMode, "bash --version", Ask),
        (AskMode, "docker --version", Ask),
        (AskMode, "./git --version", Ask),
        (AskMode, "git --version --verbose", Ask),
        (AskMode, "git -v", Ask),
        (AskMode, "PATH=bin git --version", Ask),
        (AskMode, "CI=1 git --version", Ask),
        (AskMode, "timeout 5 git --version", Ask),
        (AskMode, "time -p git --version", Ask),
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
        (AskMode, "git --version && make --version", Ask),
        (AskMode, "git status && make --version", Ask),
        (AskMode, "cd src && git --version", Ask),
        (AllowMode, "cp src/main.rs bin/git && git --version", Ask),
    ]);
}

#[test]
fn allow_asks_before_a_file_of_openclanks_own_is_replaced_or_moved_with_its_folder() {
    let mut fixture = fixture("", None);
    let root = fixture.workspace.root().to_owned();
    fs::create_dir(root.join("dots")).unwrap();
    fs::write(root.join("dots/config.toml"), "").unwrap();
    fixture.workspace = Workspace::open(&root, &[root.join("dots/config.toml")]).unwrap();
    fixture.check(&[
        (AllowMode, "cp src/main.rs dots/config.toml", Ask),
        (AllowMode, "mv dots/config.toml src/moved.toml", Ask),
        (AllowMode, "touch dots/config.toml", Ask),
        (AllowMode, "echo x > dots/config.toml", Ask),
        (AllowMode, "cp src/config.toml dots", Ask),
        (AllowMode, "cp -r other/dots .", Ask),
        (AllowMode, "mv dots moved", Ask),
        (AllowMode, "cp src/main.rs dots/other.toml", Allow),
        (AllowMode, "mkdir -p dots", Allow),
        (AllowMode, "cat dots/config.toml", Allow),
    ]);
}

#[test]
fn allow_asks_before_a_folder_above_openclanks_own_directory_or_a_file_not_made_yet_moves() {
    let mut fixture = fixture("", None);
    let root = fixture.workspace.root().to_owned();
    fs::create_dir_all(root.join("home/.config/openclank")).unwrap();
    fs::create_dir(root.join("dots")).unwrap();
    let own = ["home/.config/openclank", "dots/rules.toml"].map(|path| root.join(path));
    fixture.workspace = Workspace::open(&root, &own).unwrap();
    fixture.check(&[
        (AllowMode, "cp src/main.rs home/.config/openclank/x", Ask),
        (AllowMode, "mv home/.config moved", Ask),
        (AllowMode, "cp -r other/.config home", Ask),
        (AllowMode, "cp src/main.rs home/notes", Allow),
        (AllowMode, "cp src/main.rs dots/rules.toml", Ask),
        (AllowMode, "touch dots/rules.toml", Ask),
        (AllowMode, "cp src/rules.toml dots", Ask),
        (AllowMode, "cp src/main.rs dots/other.toml", Allow),
    ]);
}

#[test]
fn allow_removes_only_files_the_session_created() {
    fixture("", None).check(&[
        (AllowMode, "rm src/scratch.rs", Allow),
        (AllowMode, "rm -f -- src/scratch.rs", Allow),
        (AllowMode, "rm --force ./src/../src/scratch.rs", Allow),
        (AllowMode, "rm src/main.rs", Ask),
        (AllowMode, "rm src/scratch.rs src/main.rs", Ask),
        (AllowMode, "rm -r src/scratch.rs", Ask),
        (AllowMode, "rm src/*.rs", Ask),
        (AllowMode, "rm", Ask),
        (AllowMode, "rm -f", Ask),
        (AllowMode, "cd src && rm scratch.rs", Ask),
        (AllowMode, "rm ../outside.rs", Ask),
        (AllowMode, "rm src/changed.rs", Ask),
        (AllowMode, "rm src/swapped.rs", Ask),
        (AllowMode, "rm src/scratch.rs -f", Ask),
        (AllowMode, "rm src/scratch.rs --force", Ask),
        (AllowMode, "rm src/scratch.rs -- -f", Ask),
        (AllowMode, "rm -- -f", Ask),
        (
            AllowMode,
            "mv src/main.rs src/scratch.rs && rm src/scratch.rs",
            Ask,
        ),
        (AllowMode, "ls src && rm src/scratch.rs", Allow),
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
        (Auto, "make clean", Deny),
        (Read, "make clean", Deny),
        (AskMode, "make", Ask),
    ]);
}

#[test]
fn the_built_in_deny_list_refuses_catastrophes() {
    fixture(RULES, None).check(&[
        (Auto, "rm -rf /", Deny),
        (Auto, "rm -fr ~", Deny),
        (Auto, "sudo rm -r -f /*", Allow),
        (Auto, "/bin/rm --recursive --force ~/", Deny),
        (Auto, "rm -rf ./build", Allow),
        (Auto, "rm -r /", Allow),
        (Auto, "mkfs.ext4 /dev/sda1", Deny),
        (Auto, "dd if=x of=/dev/sda", Deny),
        (Auto, "dd if=x of=disk.img", Allow),
    ]);
}

#[test]
fn push_asks_unless_a_rule_allows_it() {
    fixture(RULES, None).check(&[
        (AskMode, "git push", Ask),
        (Auto, "git push origin main", Ask),
        (Auto, "git -C . push", Ask),
        (Auto, "(git push)", Ask),
        (AskMode, "git push origin feature", Allow),
        (Auto, "git push origin feature", Allow),
        // A force push is a push.
        (Auto, "git push --force", Ask),
        (Auto, "git -C . push -fu origin main", Ask),
        (AskMode, "git push origin feature --force", Allow),
        (AskMode, "git push origin feature --force-with-lease", Allow),
        (Auto, "git fetch && git pull", Allow),
    ]);
}

#[test]
fn ask_rules_ask_even_where_an_allow_or_the_mode_would_not() {
    let fixture = fixture(RULES, Some("ask = [\"cargo test --release\"]\n"));
    fixture.check(&[
        (AskMode, "cargo publish", Ask),
        (Auto, "cargo publish --dry-run", Ask),
        (Auto, "(cargo publish)", Ask),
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
fn read_only_commands_that_can_write_or_run_take_only_their_safe_options() {
    fixture("", None).check(&[
        // GNU tools take any unambiguous prefix of a long option.
        (
            AskMode,
            "sort --compress-prog=sh -S 100K --batch-size=2 big.txt",
            Ask,
        ),
        (AskMode, "sort --o=x names", Ask),
        (AskMode, "sort --outp=x names", Ask),
        (AskMode, "sort -rn -k2 -t, names", Allow),
        (
            AskMode,
            "sort -k 2 --field-separator=, --reverse names",
            Allow,
        ),
        (AskMode, "tree -ao x", Ask),
        (AskMode, "tree -a -L 2 --dirsfirst", Allow),
        (AskMode, "rg --hostname-bin=x TODO", Ask),
        (AskMode, "rg --pre=x TODO", Ask),
        (AskMode, "rg --pre-glob '*.gz' TODO", Ask),
        (AskMode, "rg -z TODO", Ask),
        (AskMode, "rg -i -g '*.rs' -C 2 --hidden TODO src", Allow),
        // A short option's value may be attached; it's still a path.
        (AskMode, "rg -f/etc/os-release src", Ask),
        (AskMode, "rg -f.env src", Ask),
        (AskMode, "rg -inf.env src", Ask),
        (AskMode, "rg -fconfig/patterns src", Allow),
        (AskMode, "rg -inw TODO src", Allow),
        // A value that looks like an option is the value.
        (AskMode, "rg -e --pre=x src", Allow),
        // `--` ends no expression of `find`'s.
        (AskMode, "find -- . -maxdepth 0 -exec id ;", Ask),
        (AskMode, "rg -- --pre=x src", Ask),
        // `tree` takes `-I`'s value from the next word, then reads `o`.
        (AskMode, "tree -Io pattern victim", Ask),
        (AskMode, "tree -I target -L 2", Allow),
        (AskMode, "date --se=2020-01-01", Ask),
        (AskMode, "date -Is", Ask),
        // `d` is `-I`'s value here, and `--set` still `date`'s.
        (AskMode, "date -Id --set=2020-01-01", Ask),
        (AskMode, "date -I", Allow),
        (AskMode, "date -u +%s", Allow),
        (AskMode, "date -d yesterday --iso-8601=date", Allow),
        (AskMode, "file -C x", Ask),
        (AskMode, "file -b --mime-type Cargo.toml", Allow),
        (AskMode, "find . -fprint out", Ask),
        (
            AskMode,
            "find . -type f -name '*.rs' -maxdepth 2 -print0",
            Allow,
        ),
        (AskMode, "find . -name -delete", Allow),
        // A glob could match a file named as an option, as `--output=victim`.
        (AskMode, "sort *", Ask),
        (AskMode, "rg x src/*.rs", Ask),
        (AskMode, "find . -name *.rs", Ask),
        (AskMode, "sed -n 1p *", Ask),
        (AskMode, "cat src/*.rs", Allow),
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
fn naming_a_secret_asks_unless_your_rule_names_it() {
    fixture(RULES, Some("exclude = [\"notes\"]\n")).check(&[
        (AskMode, "cat .env", Ask),
        (AskMode, "cat .env.example", Allow),
        (Auto, "cat .env", Ask),
        (Auto, "(cat .env)", Ask),
        (AskMode, "cat .env.local", Allow),
        (AskMode, "cat ~/.ssh/id_rsa", Ask),
        (AskMode, "grep KEY --file=.env", Ask),
        // A short option's attached value, even under a rule for the
        // command or in auto mode.
        (AskMode, "grep KEY -f.env", Ask),
        (Auto, "rg -if.env src", Ask),
        (AskMode, "cat notes", Allow),
        (AskMode, "head notes", Ask),
        (AllowMode, "touch .env", Ask),
    ]);
}

#[test]
fn a_broad_rule_still_asks_for_a_secret_in_an_attached_value() {
    fixture("allow = [\"rg\"]\n", None).check(&[
        (AskMode, "rg -f.env src", Ask),
        (AskMode, "rg -fconfig/patterns src", Allow),
    ]);
    // A rule naming the file lets it run, whichever rule comes first.
    for rules in [
        "allow = [\"rg\", \"rg -f.env\"]\n",
        "allow = [\"rg -f.env\", \"rg\"]\n",
    ] {
        fixture(rules, None).check(&[(AskMode, "rg -f.env src", Allow)]);
    }
}

// Windows runs commands in PowerShell, where allow mode allows no `cp`.
#[cfg(unix)]
#[test]
fn allow_runs_a_copy_from_a_writers_checkout_with_every_path_written_out() {
    let fixture = fixture("", None);
    let root = fixture.workspace.root().display().to_string();
    let command = format!("cp {root}/.openclank/worktrees/worker-1/src/new.rs {root}/src/new.rs");
    fixture.check(&[(AllowMode, &command, Allow)]);
}

#[test]
fn allow_runs_file_commands_only_where_an_edit_could_change_files() {
    fixture("", None).check(&[
        (AllowMode, "touch src/new.rs", Allow),
        (AllowMode, "cp src/main.rs src/copy.rs", Allow),
        (AllowMode, "mv src/main.rs src/lib.rs", Allow),
        (AllowMode, "mkdir --mode=700 build", Allow),
        (AllowMode, "mv src/main.rs ../away.rs", Ask),
        (AllowMode, "cp src/main.rs /tmp/x", Ask),
        (AllowMode, "touch .git/hooks/pre-commit", Ask),
        (AllowMode, "cp x .openclank/config.toml", Ask),
        (AllowMode, "touch $HOME/x", Ask),
        (AllowMode, "mkdir", Ask),
        (AllowMode, "rm src/main.rs", Ask),
        (AllowMode, "sed -i s/a/b/ src/main.rs", Ask),
    ]);
}

#[test]
fn a_broken_rules_file_changes_no_decision_the_other_files_give() {
    let global = "allow = [\"cargo test\"]\ndeny = [\"make\"]\n";
    let fixture = fixture(global, Some("exclude = [\n"));
    fixture.check(&[
        (AskMode, "ls", Allow),
        (AskMode, "cargo test", Allow),
        (AskMode, "make", Deny),
    ]);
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
    assert_eq!(fixture.always(Auto, "git push"), ["git push"]);
    assert_eq!(fixture.always(AskMode, "make && make"), ["make"]);
    for none in [
        "cat .env",
        "make > log",
        "a; b; c; d; e; f",
        "case x in x) ls;; esac",
    ] {
        assert!(fixture.always(AskMode, none).is_empty(), "{none}");
    }
    assert_eq!(fixture.always(Read, "make"), Vec::<String>::new());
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
fn allow_file_commands_need_literal_paths_checked_where_they_land() {
    fixture("", None).check(&[
        (AllowMode, "PATH=. touch out", Ask),
        (AllowMode, "cd .git && cp HEAD config", Ask),
        (AllowMode, "cd src && touch new.rs", Ask),
        (AllowMode, "cp -t.git config", Ask),
        (AllowMode, "cp -t/tmp payload", Ask),
        (AllowMode, "cp -t build src/main.rs", Allow),
        (AllowMode, "cp -rt build src", Allow),
        (AllowMode, "cp -tr build src", Ask),
        (AllowMode, "mkdir -pv build/out", Allow),
        (AllowMode, "touch .{git,cache}/config", Ask),
        (AllowMode, "cp config .g[i]t/config", Ask),
        (AllowMode, "touch src/*.rs", Ask),
        (AllowMode, "cp --target-directory${IFS}.git config", Ask),
        (AllowMode, "mkdir --mode=$M build", Ask),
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
mod outside;
mod powershell;

/// Checks `rows` in `shell`: what always denies each rule, or `None`. A rule
/// said to be always denied is refused as a command with each of `after`
/// behind its words, though it is one of your allow rules.
fn check_always_denied(denies: &str, shell: Shell, after: &[&str], rows: &[(&str, Option<&str>)]) {
    for &(text, expected) in rows {
        let fixture = fixture(&format!("allow = [\"{text}\"]\n{denies}"), None);
        let global = fixture.files.global().unwrap();
        let rule = Rule::parse(Allow, text, global).unwrap();
        let why = always_denied(&rule, &fixture.files.load(), shell);
        let expected = expected.map(|why| why.replace("FILE", &global.display().to_string()));
        assert_eq!(why, expected, "`{text}`");
        for after in after.iter().filter(|_| why.is_some()) {
            let command = format!("{text}{after}");
            let verdict = fixture.verdict_in(shell, AskMode, &command, false);
            assert_eq!(verdict.decision, Deny, "`{command}`: {verdict:?}");
        }
    }
}

#[test]
fn a_rule_the_built_in_list_refuses_whatever_follows_is_always_denied_and_a_broader_one_isnt() {
    let root =
        Some("the built-in deny list refuses removing / or ~ recursively, and no rule lifts it.");
    let mkfs = Some("the built-in deny list refuses making a filesystem, and no rule lifts it.");
    let dd =
        Some("the built-in deny list refuses writing to a device with dd, and no rule lifts it.");
    check_always_denied(
        "",
        Shell::Bash,
        &["", " x", " -- -i", " --one-file-system", " of=x"],
        &[
            ("rm -rf /", root),
            ("rm -r --force ~", root),
            ("/bin/rm -fr -- /", root),
            ("rm -rf", None),
            ("rm -r /", None),
            ("rm -rf /tmp", None),
            ("rm", None),
            ("mkfs", mkfs),
            ("mkfs.ext4", mkfs),
            ("dd of=/dev/sda", dd),
            ("dd if=x of=/dev/sda", dd),
            ("dd", None),
            ("dd of=disk.img", None),
            ("format", None),
            // Bash may run another program than `rm` here, as `$T` expands.
            ("timeout $T rm -rf /", None),
        ],
    );
}

#[test]
fn in_powershell_its_own_built_in_list_says_what_is_always_denied() {
    let root = Some(
        "the built-in deny list refuses removing a drive or your profile folder recursively, and no rule lifts it.",
    );
    let disk =
        Some("the built-in deny list refuses formatting or clearing a disk, and no rule lifts it.");
    for shell in [Shell::PowerShell, Shell::WindowsPowerShell] {
        check_always_denied(
            "",
            shell,
            &["", " x", " -Force", " D:/data"],
            &[
                ("Remove-Item -Recurse C:/", root),
                ("rm ~ -r", root),
                ("RD /S /Q C:", root),
                ("Remove-Item -Recurse", None),
                ("Remove-Item C:/", None),
                ("Remove-Item", None),
                ("Format-Volume", disk),
                ("format.com", disk),
                ("Clear-Disk", disk),
                ("mkfs", None),
            ],
        );
    }
}

#[test]
fn a_rule_your_deny_rule_refuses_whatever_follows_is_always_denied_and_a_broader_one_isnt() {
    let publish = Some(
        "the deny rule `npm publish` in FILE refuses it. Take that rule out of the file first.",
    );
    let denies = "deny = [\"npm publish\", \"git push origin -u\"]\nask = [\"make\"]\n";
    let rows = [
        ("npm publish --tag x", publish),
        ("npm publish", publish),
        ("npm", None),
        ("make clean", None),
        // Refused alone, as `git push origin -u`, but not with `main` after.
        ("git push -u origin", None),
    ];
    check_always_denied(denies, Shell::Bash, &["", " y"], &rows);
    check_always_denied(denies, Shell::PowerShell, &["", " y"], &rows);
    check_always_denied(
        denies,
        Shell::PowerShell,
        &["", " y"],
        &[("NPM.cmd Publish", publish)],
    );
    // An MCP tool's name keeps its case, in PowerShell too.
    let tool = Some(
        "the deny rule `mcp__github__search` in FILE refuses it. Take that rule out of the file first.",
    );
    check_always_denied(
        "deny = [\"MCP__GitHub__Search\", \"mcp__github__search\"]\n",
        Shell::PowerShell,
        &[],
        &[("mcp__GitHub__search", None), ("mcp__github__search", tool)],
    );
    let push = fixture(denies, None);
    push.check(&[
        (AskMode, "git push -u origin", Deny),
        (AskMode, "git push -u origin main", Ask),
    ]);
}
