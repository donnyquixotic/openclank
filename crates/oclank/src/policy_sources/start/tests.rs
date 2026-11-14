use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;

use super::*;
use crate::fixture::Scratch;
use crate::policy_sources::Collected;
use oclank_core::record::{ContentHash, SandboxKind};

thread_local! {
    static BEFORE_BASELINE: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::default();
}

pub(crate) fn before_baseline() {
    if let Some(hook) = BEFORE_BASELINE.with_borrow_mut(Option::take) {
        hook();
    }
}

pub(crate) struct Fixture {
    _root: Scratch,
    pub(crate) data: PathBuf,
    work: String,
    pub(crate) redactor: Redactor,
    pub(crate) sandbox: SandboxState,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let root = Scratch::created("fresh-source-load");
        let canonical = fs::canonicalize(&root).unwrap();
        let data = canonical.join("data");
        let work = canonical.join("work");
        fs::create_dir_all(data.join("rules")).unwrap();
        fs::create_dir_all(work.join(".oclank")).unwrap();
        Self {
            _root: root,
            data,
            work: work.to_str().unwrap().into(),
            redactor: Redactor::new(),
            sandbox: SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
        }
    }
    pub(crate) fn scope(&self) -> Scope<'_> {
        Scope {
            repository: &self.work,
            worktree: &self.work,
        }
    }
    pub(crate) fn repository(&self) -> PathBuf {
        self.data.join("rules").join(format!(
            "{}.toml",
            ContentHash::of(self.work.as_bytes()).as_str()
        ))
    }
    pub(crate) fn baseline(&self) -> PathBuf {
        self.repository().with_extension("project.toml")
    }
    pub(crate) fn global(&self) -> PathBuf {
        self.data.join("rules/global.toml")
    }
    fn project(&self) -> PathBuf {
        Path::new(&self.work).join(".oclank/config.toml")
    }
    fn load(
        &self,
        confirm: impl FnMut(&Relaxation, &Restrictions) -> io::Result<Consent>,
    ) -> Result<Loaded, StartError> {
        load(
            &self.data,
            Some(&self.scope()),
            PermissionMode::AutoEdit,
            &self.sandbox,
            &self.redactor,
            confirm,
        )
    }
    pub(crate) fn assert_unlocked(&self) {
        use crate::policy_sources::native::Native;
        use crate::policy_sources::transaction::WriteEffects;
        assert!(
            Native
                .try_lock(&self.repository().with_extension("lock"))
                .unwrap()
                .is_some()
        );
    }
}

#[test]
fn unchanged_loads_take_no_lock_and_unbound_loads_select_only_global() {
    let f = Fixture::new();
    fs::write(f.global(), "version=1\nsecret_exclusions=['private/**']").unwrap();
    fs::write(f.repository(), "not valid").unwrap();
    fs::write(f.project(), "not valid").unwrap();
    crate::store::faults::fail_sync_after(0);
    let unbound = load(
        &f.data,
        None,
        PermissionMode::Ask,
        &f.sandbox,
        &f.redactor,
        |_, _| panic!("no baseline selected"),
    )
    .unwrap();
    assert_eq!(
        unbound.policy.secret_exclusions.unwrap().as_slice().len(),
        1
    );
    fs::remove_file(f.repository()).unwrap();
    fs::remove_file(f.project()).unwrap();
    let loaded = f.load(|_, _| panic!("nothing relaxed")).unwrap();
    assert_eq!(loaded.max_mode, PermissionMode::FullAuto);
    assert!(!f.baseline().exists());
    assert!(!f.repository().with_extension("lock").exists());
    assert!(crate::store::sync_dir(&f.data).is_err());
}

#[test]
fn sources_form_one_complete_capped_candidate_and_diagnostics() {
    let f = Fixture::new();
    fs::write(f.global(), "version=1\nsecret_exclusions=['global/**']\n[[rule]]\nname='global'\nexecutable='./global'\neffect='execute'").unwrap();
    fs::write(f.repository(), "version=1\nsecret_exclusions=['repo/**']\n[[rule]]\nname='repo'\nexecutable='./repo'\neffect='execute'").unwrap();
    fs::write(f.project(), "max_mode='ask'\nprotected_paths=['kept']\nrule=17\nsecret_exclusions=['ignored/**']\n[[deny]]\nname='project'\nexecutable='./project'").unwrap();
    let loaded = f.load(|_, _| panic!("first restrictions tighten")).unwrap();
    assert_eq!(loaded.policy.mode, PermissionMode::Ask);
    assert_eq!(loaded.max_mode, PermissionMode::Ask);
    assert_eq!(loaded.policy.rules[0].0["name"], "repo");
    assert_eq!(loaded.policy.rules[1].0["name"], "global");
    assert!(
        loaded
            .policy
            .protected_paths
            .iter()
            .any(|path| path == "kept")
    );
    assert!(
        loaded
            .policy
            .deny_rules
            .iter()
            .any(|rule| rule.0["name"] == "project")
    );
    let exclusions = loaded.policy.secret_exclusions.unwrap();
    assert_eq!(
        exclusions
            .as_slice()
            .iter()
            .map(oclank_core::permissions::SecretPattern::as_str)
            .collect::<Vec<_>>(),
        ["global/**", "repo/**"]
    );
    assert_eq!(loaded.diagnostics.len(), 2);
    assert!(
        loaded
            .diagnostics
            .iter()
            .all(|item| matches!(item, Diagnostic::IgnoredProjectKey(_)))
    );
    assert!(f.baseline().exists());
}

#[test]
fn refused_or_headless_losses_write_nothing_and_hold_no_prompt_lock() {
    let f = Fixture::new();
    let previous = "version=1\nprotected_paths=['old']\nmax_mode='ask'";
    fs::write(f.baseline(), previous).unwrap();
    for headless in [false, true] {
        let result = f.load(|loss, target| {
            assert_eq!(loss.protected_paths, ["old"]);
            assert_eq!(loss.max_mode, Some(PermissionMode::Ask));
            assert_eq!(target.protected_paths, Vec::<String>::new());
            f.assert_unlocked();
            Ok(if headless {
                Consent::Headless
            } else {
                Consent::Refused
            })
        });
        assert!(matches!(
            (headless, result),
            (true, Err(StartError::Headless)) | (false, Err(StartError::Refused))
        ));
        assert_eq!(fs::read_to_string(f.baseline()).unwrap(), previous);
        assert!(!f.data.join("sessions").exists());
    }
}

#[test]
fn an_answer_recollects_and_a_changed_target_asks_again() {
    let f = Fixture::new();
    fs::write(f.baseline(), "version=1\nprotected_paths=['old']").unwrap();
    let mut prompts = 0;
    let loaded = f
        .load(|loss, target| {
            prompts += 1;
            assert_eq!(loss.protected_paths, ["old"]);
            f.assert_unlocked();
            if prompts == 1 {
                assert_eq!(target.protected_paths, Vec::<String>::new());
                fs::write(f.project(), "protected_paths=['new']")?;
            } else {
                assert_eq!(prompts, 2);
                assert_eq!(target.protected_paths, ["new"]);
            }
            Ok(Consent::Accepted)
        })
        .unwrap();
    assert_eq!(prompts, 2);
    assert!(
        loaded
            .policy
            .protected_paths
            .iter()
            .any(|path| path == "new")
    );
    let current = Collected::read(&f.data, Some(&f.scope()))
        .unwrap()
        .validate(Some(&f.scope()), &f.redactor)
        .unwrap();
    assert_eq!(
        current.get(SourceKind::Baseline).unwrap().protected_paths,
        ["new"]
    );
}

#[test]
fn an_answer_never_skips_whole_source_revalidation() {
    let f = Fixture::new();
    let previous = "version=1\nprotected_paths=['old']";
    fs::write(f.baseline(), previous).unwrap();
    let result = f.load(|_, _| {
        fs::write(f.global(), "version='bad'")?;
        Ok(Consent::Accepted)
    });
    assert!(matches!(result, Err(StartError::Load(_))));
    assert_eq!(fs::read_to_string(f.baseline()).unwrap(), previous);
}

#[test]
fn new_loss_at_the_locked_read_restarts_before_prompting() {
    let f = Fixture::new();
    fs::write(f.baseline(), "version=1\nprotected_paths=['old']").unwrap();
    fs::write(f.project(), "protected_paths=['old','new']").unwrap();
    let baseline = f.baseline();
    let changed = "version=1\nprotected_paths=['old','new','unseen']";
    BEFORE_BASELINE.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move || fs::write(baseline, changed).unwrap()));
    });
    let mut prompts = 0;
    let result = f.load(|loss, _| {
        prompts += 1;
        assert_eq!(loss.protected_paths, ["unseen"]);
        f.assert_unlocked();
        Ok(Consent::Refused)
    });
    assert!(matches!(result, Err(StartError::Refused)));
    assert_eq!(prompts, 1);
    assert_eq!(fs::read_to_string(f.baseline()).unwrap(), changed);
}

#[test]
fn candidate_and_baseline_failures_never_request_an_answer_or_return_a_policy() {
    let f = Fixture::new();
    fs::write(f.baseline(), "version=1\nprotected_paths=['old']").unwrap();
    let rules = "[[rule]]\nname='large'\nexecutable='./bin/*'\neffect='execute'\n";
    fs::write(f.global(), format!("version=1\n{}", rules.repeat(900))).unwrap();
    assert!(matches!(
        f.load(|_, _| panic!("budget must fail first")),
        Err(StartError::Budget {
            largest: SourceKind::Global,
            ..
        })
    ));
    fs::remove_file(f.global()).unwrap();
    fs::remove_file(f.baseline()).unwrap();
    fs::write(f.project(), "protected_paths=['new']").unwrap();
    crate::store::faults::fail_sync_after(0);
    assert!(matches!(
        f.load(|_, _| panic!("tightening asks nothing")),
        Err(StartError::Update(_))
    ));
    assert!(!f.baseline().exists());
}

#[cfg(unix)]
#[test]
fn a_full_pass_reuses_literal_classification_and_the_next_pass_observes_changes() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    let program = f.data.join("program");
    fs::write(&program, "no program body is read").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        f.global(),
        format!(
            "version=1\n[[rule]]\nname='literal'\nexecutable={:?}\neffect='read'",
            program.to_str().unwrap()
        ),
    )
    .unwrap();
    BEFORE_BASELINE.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move || {
            fs::remove_file(&program).unwrap();
            fs::create_dir(&program).unwrap();
        }));
    });
    let loaded = f.load(|_, _| panic!("nothing relaxed")).unwrap();
    assert_eq!(loaded.policy.rules[0].0["name"], "literal");
    assert!(matches!(
        f.load(|_, _| panic!("invalid source refuses")),
        Err(StartError::Load(_))
    ));
}

#[cfg(unix)]
mod commands;
