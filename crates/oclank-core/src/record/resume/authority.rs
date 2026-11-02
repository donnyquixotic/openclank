//! Step 3: the policy this invocation runs under, which no record can widen.

use super::{Invocation, ResumeError, Session};
use crate::record::fields::rule_text;
use crate::record::{ConfigSource, PermissionMode, Policy, RecordBody, Replay, Rule, RuleRef};
use crate::redact::Redactor;

/// What re-establishing authority changed that the user has to be told.
#[derive(Default)]
pub(super) struct Authority {
    pub(super) lowered_to_ask: bool,
    pub(super) dropped_rules: Vec<RuleRef>,
}

fn carries_credential(redactor: &Redactor, rule: &Rule) -> bool {
    let mut found = false;
    rule_text(rule, &mut |text| {
        found = found || redactor.finds_credential(text);
    });
    found
}

/// Writes the latest snapshot with a fresh probe and the current flag, so
/// that no record restores an exemption.
///
/// A rule that now carries a known credential cannot be recorded again. An
/// allow or ask rule is left out, which only narrows what may run; a deny
/// rule or protected path cannot be, so resume refuses instead.
pub(super) fn reestablish(
    session: &mut Session,
    found: &Replay,
    invocation: &Invocation,
) -> Result<Authority, ResumeError> {
    // Without a policy no turn ever started, so nothing ran under one.
    let Some((seq, latest)) = &found.policy else {
        return Ok(Authority::default());
    };
    let redactor = session.redactor.as_ref();
    let denial_carries = latest
        .deny_rules
        .iter()
        .any(|rule| carries_credential(redactor, rule))
        || latest
            .protected_paths
            .iter()
            .any(|path| redactor.finds_credential(path));
    if denial_carries {
        return Err(ResumeError::CredentialInDenial);
    }
    let mut rules = Vec::with_capacity(latest.rules.len());
    let mut dropped_rules = Vec::new();
    for (index, rule) in (0_u32..).zip(&latest.rules) {
        if carries_credential(redactor, rule) {
            dropped_rules.push(RuleRef {
                policy: *seq,
                index,
            });
        } else {
            rules.push(rule.clone());
        }
    }
    let lowered_to_ask = latest.mode == PermissionMode::FullAuto
        && !invocation.sandbox.available
        && !invocation.no_sandbox;
    session.append(RecordBody::Policy(Policy {
        mode: if lowered_to_ask {
            PermissionMode::Ask
        } else {
            latest.mode
        },
        rules,
        deny_rules: latest.deny_rules.clone(),
        protected_paths: latest.protected_paths.clone(),
        sandbox: invocation.sandbox.clone(),
        no_sandbox_flag: invocation.no_sandbox,
        source: ConfigSource::Resume,
        from_answer: None,
    }))?;
    Ok(Authority {
        lowered_to_ask,
        dropped_rules,
    })
}
