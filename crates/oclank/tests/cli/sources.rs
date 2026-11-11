use std::fs;

use super::*;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use oclank_core::record::ContentHash;

struct Fixture {
    _root: fixture::Scratch,
    work: PathBuf,
    data: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = data_dir("sources");
        let work = root.join("work");
        let data = root.join("data");
        fs::create_dir_all(&work).unwrap();
        fs::create_dir_all(data.join("rules")).unwrap();
        Self {
            _root: root,
            work,
            data,
        }
    }

    fn run(&self, cwd: &Path) -> Output {
        Command::new(env!("CARGO_BIN_EXE_oclank"))
            .current_dir(cwd)
            .args(["exec", "--mode", "auto-edit", "--json", "Hello."])
            .env("OCLANK_DATA_DIR", &self.data)
            .env("OCLANK_CONFIG_DIR", self.data.join("no-config"))
            .env("OCLANK_MODEL", "echo/echo")
            .env("OCLANK_NO_KEYCHAIN", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn global(&self, text: &str) {
        fs::write(self.data.join("rules/global.toml"), text).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn keyed(&self, repository: &Path, baseline: bool) -> PathBuf {
        let canonical = fs::canonicalize(repository).unwrap();
        let key = ContentHash::of(canonical.to_str().unwrap().as_bytes());
        self.data.join("rules").join(format!(
            "{}{}.toml",
            key.as_str(),
            if baseline { ".project" } else { "" }
        ))
    }

    fn records(&self) -> Vec<Value> {
        session_lines(&self.data)
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn project(&self, text: &str) {
        fs::create_dir_all(self.work.join(".oclank")).unwrap();
        fs::write(self.work.join(".oclank/config.toml"), text).unwrap();
    }
}

#[test]
fn global_policy_activates_before_the_first_request_on_every_platform() {
    let f = Fixture::new();
    f.global("version=1\nsecret_exclusions=['global/**']\nprotected_paths=['kept/**']\n[[rule]]\nname='global'\nexecutable='./global'\neffect='execute'");
    let output = f.run(&f.work);
    assert!(output.status.success(), "{output:?}");
    let records = f.records();
    assert_eq!(records[0]["type"], "header");
    assert_eq!(records[1]["type"], "policy");
    assert_eq!(
        records[1]["secret_exclusions"],
        serde_json::json!(["global/**"])
    );
    assert!(
        records[1]["protected_paths"]
            .as_array()
            .unwrap()
            .contains(&Value::from("kept/**"))
    );
    assert_eq!(records[1]["rules"][0]["name"], "global");
    assert!(!f.data.join("bindings").exists());
}

#[test]
fn invalid_global_source_starts_no_session() {
    let f = Fixture::new();
    for invalid in ["", "version=1\nunknown=true", "version='bad'"] {
        f.global(invalid);
        let output = f.run(&f.work);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(!f.data.join("sessions").exists());
        assert_eq!(output.stdout, [] as [u8; 0]);
    }
}

#[test]
fn repository_assertion_is_not_an_option() {
    let output = oclank(&["exec", "--repository", "somewhere", "hello"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("--repository")
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod native {
    use super::*;
    use std::os::unix::fs::symlink;

    fn repository(work: &Path) {
        fs::create_dir_all(work.join(".git/objects")).unwrap();
        fs::write(work.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(work.join(".git/config"), "not interpreted").unwrap();
    }

    #[test]
    fn deep_and_alias_starts_select_root_sources_and_record_git() {
        for alias in [false, true] {
            let f = Fixture::new();
            repository(&f.work);
            fs::create_dir_all(f.work.join("src/deep/.oclank")).unwrap();
            fs::write(f.work.join("src/deep/.oclank/config.toml"), "invalid").unwrap();
            f.global("version=1\nsecret_exclusions=['global/**']\n[[rule]]\nname='global'\nexecutable='./global'\neffect='execute'");
            fs::write(f.keyed(&f.work, false), "version=1\nsecret_exclusions=['repo/**']\n[[rule]]\nname='repo'\nexecutable='./repo'\neffect='execute'").unwrap();
            f.project("max_mode='ask'\nprotected_paths=['kept']\nrule=17\nsecret_exclusions=['ignored/**']\n\"\\u009b2J\"=0\n[[deny]]\nname='project'\nexecutable='./project'");
            let cwd = if alias {
                let alias = f.work.parent().unwrap().join("alias");
                symlink(f.work.join("src/deep"), &alias).unwrap();
                alias
            } else {
                f.work.join("src/deep")
            };
            let output = f.run(&cwd);
            assert!(output.status.success(), "{output:?}");
            let records = f.records();
            let canonical = fs::canonicalize(&f.work).unwrap();
            assert_eq!(records[0]["repository"], canonical.to_str().unwrap());
            assert_eq!(records[0]["worktree"], canonical.to_str().unwrap());
            let git = fs::canonicalize(f.work.join(".git")).unwrap();
            assert_eq!(records[0]["git"]["git_dir"], git.to_str().unwrap());
            assert_eq!(records[0]["git"]["common_dir"], git.to_str().unwrap());
            assert_eq!(records[1]["mode"], "ask");
            assert_eq!(records[1]["rules"][0]["name"], "repo");
            assert_eq!(records[1]["rules"][1]["name"], "global");
            assert_eq!(
                records[1]["secret_exclusions"],
                serde_json::json!(["global/**", "repo/**"])
            );
            assert!(f.keyed(&f.work, true).exists());
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(
                stderr.contains("Ignored Project authority key: \"rule\""),
                "{stderr}"
            );
            assert!(stderr.contains("Ignored Project authority key: \"secret_exclusions\""));
            assert!(stderr.contains("\\u{9b}2J"), "{stderr:?}");
            assert!(
                !stderr.chars().any(|c| c.is_control() && c != '\n'),
                "{stderr:?}"
            );
            assert!(!f.data.join("bindings").exists());
        }
    }

    #[test]
    fn linked_worktree_uses_main_user_sources_and_its_own_project() {
        let f = Fixture::new();
        repository(&f.work);
        let linked = f.work.parent().unwrap().join("linked");
        let admin = f.work.join(".git/worktrees/branch");
        fs::create_dir_all(linked.join(".oclank")).unwrap();
        fs::create_dir_all(&admin).unwrap();
        fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", admin.display()),
        )
        .unwrap();
        fs::write(
            admin.join("gitdir"),
            format!("{}\n", linked.join(".git").display()),
        )
        .unwrap();
        fs::write(admin.join("commondir"), "../..\n").unwrap();
        fs::write(admin.join("HEAD"), "ref: refs/heads/branch\n").unwrap();
        f.project("invalid main Project must not load");
        fs::write(
            linked.join(".oclank/config.toml"),
            "protected_paths=['branch-only']",
        )
        .unwrap();
        fs::write(
            f.keyed(&f.work, false),
            "version=1\nprotected_paths=['user-root']",
        )
        .unwrap();
        fs::write(f.keyed(&linked, false), "invalid wrong key").unwrap();
        let output = f.run(&linked);
        assert!(output.status.success(), "{output:?}");
        let records = f.records();
        if cfg!(target_os = "macos") {
            assert!(records[0].get("git").is_none());
            assert!(!f.keyed(&f.work, true).exists());
            assert!(
                !records[1]["protected_paths"]
                    .as_array()
                    .unwrap()
                    .contains(&Value::from("user-root"))
            );
            return;
        }
        assert_eq!(
            records[0]["repository"],
            fs::canonicalize(&f.work).unwrap().to_str().unwrap()
        );
        assert_eq!(
            records[0]["worktree"],
            fs::canonicalize(&linked).unwrap().to_str().unwrap()
        );
        assert_eq!(
            records[0]["git"]["git_dir"],
            fs::canonicalize(&admin).unwrap().to_str().unwrap()
        );
        assert!(
            records[1]["protected_paths"]
                .as_array()
                .unwrap()
                .contains(&Value::from("branch-only"))
        );
        assert!(
            records[1]["protected_paths"]
                .as_array()
                .unwrap()
                .contains(&Value::from("user-root"))
        );
        assert!(f.keyed(&f.work, true).exists());
        assert!(!f.keyed(&linked, true).exists());
        let baseline = fs::read(f.keyed(&f.work, true)).unwrap();
        let alias = f
            .work
            .parent()
            .unwrap()
            .join(concat!("admin sk-", "abcdefghijklmnopqrstuvwxyz0123"));
        symlink(&admin, &alias).unwrap();
        fs::write(
            linked.join(".git"),
            format!("gitdir: {}\n", alias.display()),
        )
        .unwrap();
        fs::remove_dir_all(f.data.join("sessions")).unwrap();
        let refused = f.run(&linked);
        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
        assert!(!f.data.join("sessions").exists());
        assert_eq!(fs::read(f.keyed(&f.work, true)).unwrap(), baseline);
        assert!(
            !String::from_utf8(refused.stderr)
                .unwrap()
                .contains("abcdefghijklmnopqrstuvwxyz0123")
        );
    }

    #[test]
    fn project_removal_exits_two_before_session_and_baseline_write() {
        let f = Fixture::new();
        repository(&f.work);
        f.project("max_mode='ask'\nprotected_paths=['keep']\n[[deny]]\nname='lost'\nexecutable='./danger'");
        let first = f.run(&f.work);
        assert!(first.status.success(), "{first:?}");
        let baseline = f.keyed(&f.work, true);
        let previous = fs::read(&baseline).unwrap();
        fs::remove_dir_all(f.data.join("sessions")).unwrap();
        f.project("");
        let refused = f.run(&f.work);
        assert_eq!(refused.status.code(), Some(2), "{refused:?}");
        assert!(!f.data.join("sessions").exists());
        assert_eq!(fs::read(&baseline).unwrap(), previous);
        let stderr = String::from_utf8(refused.stderr).unwrap();
        for loss in ["lost", "keep", "ask -> full-auto"] {
            assert!(stderr.contains(loss), "{stderr}");
        }
        assert!(!stderr.contains("[y/N]"));
        fs::remove_file(&baseline).unwrap();
        let rebuilt = f.run(&f.work);
        assert!(rebuilt.status.success(), "{rebuilt:?}");
        assert!(!baseline.exists(), "an absent empty baseline stays absent");
    }

    #[test]
    fn plain_scope_allows_data_inside_but_a_repository_then_loads_global_only() {
        let root = data_dir("inside-data");
        fs::create_dir_all(&root).unwrap();
        let f = Fixture {
            work: root.to_path_buf(),
            data: root.join("data"),
            _root: root,
        };
        fs::create_dir_all(f.data.join("rules")).unwrap();
        f.global("version=1\nprotected_paths=['global']");
        f.project("max_mode='read-only'\nprotected_paths=['plain']");
        let plain = f.run(&f.work);
        assert!(plain.status.success(), "{plain:?}");
        let records = f.records();
        assert!(records[0].get("git").is_none());
        assert_eq!(records[1]["mode"], "read-only");
        fs::remove_dir_all(f.data.join("sessions")).unwrap();
        repository(&f.work);
        f.project("invalid and unselected");
        let unbound = f.run(&f.work);
        assert!(unbound.status.success(), "{unbound:?}");
        let records = f.records();
        assert!(records[0].get("git").is_none());
        assert_eq!(records[1]["mode"], "auto-edit");
        assert!(
            !records[1]["protected_paths"]
                .as_array()
                .unwrap()
                .contains(&Value::from("plain"))
        );
        assert!(
            String::from_utf8(unbound.stderr)
                .unwrap()
                .contains("data directory lies inside")
        );
    }

    #[test]
    fn unusable_marker_selects_global_only_and_doctor_creates_nothing() {
        let f = Fixture::new();
        fs::write(f.work.join(".git"), "broken locator").unwrap();
        f.project("invalid and unselected");
        fs::write(f.keyed(&f.work, false), "invalid and unselected").unwrap();
        f.global("version=1\nprotected_paths=['global']");
        let output = f.run(&f.work);
        assert!(output.status.success(), "{output:?}");
        assert!(f.records()[0].get("git").is_none());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(&f.work.join(".git").display().to_string()));
        assert!(stderr.contains("Fix or remove it"));
        let controlled = f.work.join("control-\u{1b}[31m");
        fs::create_dir(&controlled).unwrap();
        fs::write(controlled.join(".git"), "broken locator").unwrap();
        let startup = f.run(&controlled);
        assert!(startup.status.success(), "{startup:?}");
        let stderr = String::from_utf8(startup.stderr).unwrap();
        assert!(!stderr.contains('\u{1b}'), "{stderr:?}");
        assert!(stderr.contains("control-\\u{1b}[31m"), "{stderr}");
        let absent = f.data.join("missing");
        let report = Command::new(env!("CARGO_BIN_EXE_oclank"))
            .current_dir(&controlled)
            .arg("doctor")
            .env("OCLANK_DATA_DIR", &absent)
            .env("OCLANK_CONFIG_DIR", f.data.join("missing-config"))
            .env("OCLANK_NO_KEYCHAIN", "1")
            .env_remove("OCLANK_MODEL")
            .output()
            .unwrap();
        let stdout = String::from_utf8(report.stdout).unwrap();
        assert!(stdout.contains("file tools"), "{stdout}");
        assert!(stdout.contains("Fix or remove it"), "{stdout}");
        assert!(stdout.contains("control-\\u{1b}[31m"), "{stdout}");
        assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
        assert!(!absent.exists());
        assert!(!f.data.join("bindings").exists());
    }
}
