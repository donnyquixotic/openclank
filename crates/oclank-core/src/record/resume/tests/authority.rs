//! The policy a resume runs under comes from this invocation, and no record
//! can widen it.

use super::*;

fn resumed_policy(fs: &SimFs, invocation: &Invocation) -> (Policy, bool) {
    let from = last_seq(fs);
    let resumed = try_resume_with(fs, invocation).unwrap();
    let lowered = resumed.lowered_to_ask;
    drop(resumed);
    let policy = written_after(fs, from)
        .into_iter()
        .find_map(|body| match body {
            RecordBody::Policy(policy) => Some(policy),
            _ => None,
        })
        .expect("a policy for this invocation");
    (policy, lowered)
}

#[test]
fn the_sandbox_exemption_comes_from_this_invocation_only() {
    let fs = Builder::new(PermissionMode::FullAuto).crash();
    let (policy, lowered) = resumed_policy(&fs, &invocation());
    assert_eq!(policy.source, ConfigSource::Resume);
    assert!(!policy.no_sandbox_flag, "the recorded flag is history");
    assert_eq!(policy.sandbox, sandbox(true));
    assert_eq!(policy.mode, PermissionMode::FullAuto);
    assert_eq!(policy.protected_paths, [".env"]);
    assert!(!lowered);
}

#[test]
fn full_auto_without_a_sandbox_is_lowered_to_ask_unless_this_invocation_exempts_it() {
    let unavailable = Invocation {
        sandbox: sandbox(false),
        no_sandbox: false,
    };
    let fs = Builder::new(PermissionMode::FullAuto).crash();
    let (policy, lowered) = resumed_policy(&fs, &unavailable);
    assert_eq!((policy.mode, lowered), (PermissionMode::Ask, true));

    let exempt = Invocation {
        no_sandbox: true,
        ..unavailable
    };
    let fs = Builder::new(PermissionMode::FullAuto).crash();
    let (policy, lowered) = resumed_policy(&fs, &exempt);
    assert_eq!((policy.mode, lowered), (PermissionMode::FullAuto, false));
    assert!(policy.no_sandbox_flag);
}

/// A policy whose allow rule and deny rule carry `word`, recorded before it
/// was known as a credential.
fn rules_with(word: &str, in_deny: bool) -> SimFs {
    let mut builder = Builder::new(PermissionMode::Ask);
    let rule = |text: &str| Rule(serde_json::from_value(json!({"executable": text})).unwrap());
    let carrying = rule(&format!("/bin/{word}"));
    builder.append(RecordBody::Policy(Policy {
        mode: PermissionMode::Ask,
        rules: vec![rule("/usr/bin/cargo"), carrying.clone()],
        deny_rules: if in_deny { vec![carrying] } else { Vec::new() },
        protected_paths: vec![".env".to_owned()],
        sandbox: sandbox(true),
        no_sandbox_flag: false,
        source: ConfigSource::Command,
        from_answer: None,
    }));
    builder.crash()
}

fn resume_knowing(fs: &SimFs, word: &str) -> Result<ResumedSession, ResumeError> {
    let mut redactor = Redactor::new();
    redactor.add_known_value(word).unwrap();
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    resume(
        &effects,
        Arc::new(redactor),
        &layout(),
        &invocation(),
        &Found,
    )
}

#[test]
fn an_allow_rule_that_now_carries_a_credential_is_dropped_and_reported() {
    let word = "zq7Kx9pLw2";
    let fs = rules_with(word, false);
    let policy_seq = last_seq(&fs);
    for _ in 0..2 {
        let from = last_seq(&fs);
        let resumed = resume_knowing(&fs, word).unwrap();
        let (_, policy) = resumed.replay.policy.clone().unwrap();
        let dropped = resumed.dropped_rules.clone();
        drop(resumed);
        assert_eq!(policy.rules.len(), 1);
        assert_eq!(policy.rules[0].0["executable"], "/usr/bin/cargo");
        let recorded = written_after(&fs, from);
        assert!(matches!(recorded.first(), Some(RecordBody::Policy(_))));
        // The first resume drops the rule from the session's own policy;
        // the second finds nothing left to drop.
        if from <= policy_seq {
            assert_eq!(
                dropped,
                [RuleRef {
                    policy: policy_seq,
                    index: 1,
                }]
            );
        } else {
            assert_eq!(dropped, []);
        }
    }
}

#[test]
fn a_deny_rule_that_now_carries_a_credential_refuses_resume_and_writes_nothing() {
    let word = "zq7Kx9pLw2";
    let fs = rules_with(word, true);
    let from = last_seq(&fs);
    let error = resume_knowing(&fs, word).err().expect("resume is refused");
    assert!(matches!(error, ResumeError::CredentialInDenial), "{error}");
    assert_eq!(written_after(&fs, from), []);
    assert!(
        !error.to_string().contains(word),
        "the error never quotes the value"
    );
}
