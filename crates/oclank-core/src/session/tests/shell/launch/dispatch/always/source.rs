//! Fresh projected source results preserve Repository provenance and same-pass authority.

use super::*;
use crate::permissions::source_load::{
    GrantRequest, Loaded, PolicySource, Request, SourceError, SourceFuture, StoreFuture,
};
use crate::permissions::{DecodedSource, ParsedAllowRule};
use crate::record::{GrantDecline, Rule, Stored};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Storage {
    Repository,
    Global,
    Declined,
    StoreFailure,
    LoadFailure,
    SnapshotPriority,
    LiveDeny,
    RemoveNext,
}
pub(super) struct Source {
    pub(super) fs: SimFs,
    pub(super) mode: Storage,
    pub(super) rule: Mutex<Option<Rule>>,
    pub(super) stores: AtomicUsize,
    pub(super) loads: AtomicUsize,
}
impl PolicySource for Source {
    fn store(&self, request: GrantRequest) -> StoreFuture {
        self.stores.fetch_add(1, Ordering::SeqCst);
        let records = durable_records(&self.fs.crash(0));
        assert!(records.iter().any(|record|matches!(&record.body,RecordBody::ApprovalAnswered(answer) if answer.answer==Answer::Always && answer.rule.as_ref()==Some(&request.rule))));
        *self.rule.lock().unwrap() = Some(request.rule);
        let mode = self.mode;
        Box::pin(async move {
            match mode {
                Storage::StoreFailure => Err(SourceError::Load("fixture store failure".into())),
                Storage::Declined => Ok(Stored::Declined(GrantDecline::NoRoom)),
                _ => Ok(Stored::Stored),
            }
        })
    }
    fn attempt(&self, _: Request) -> SourceFuture {
        let refreshing = self.loads.fetch_add(1, Ordering::SeqCst) > 0;
        let rule = self.rule.lock().unwrap().as_ref().unwrap().clone();
        let mode = self.mode;
        Box::pin(async move {
            if mode == Storage::LoadFailure {
                return Err(SourceError::Load("fixture load failure".into()));
            }
            Ok(Attempt::Ready(Ready {
                loaded: loaded(rule, mode, refreshing),
                deferred: None,
            }))
        })
    }
}

fn global(active: bool) -> crate::permissions::ProjectedSource {
    SourceEnvelope::parse(SourceKind::Global, Some(b"version=1\nsecret_exclusions=['private/**']\n[[deny]]\nname='current-deny'\nexecutable='/native'"))
        .unwrap().unwrap().decode().unwrap().screen_credentials(&Redactor::new()).unwrap()
        .project_literals(&Redactor::new(), |literal, _| Ok::<_, ()>(if active { LiteralProjection::Present(literal.as_str().into()) } else { LiteralProjection::Absent })).unwrap()
}
fn loaded(rule: Rule, mode: Storage, refreshing: bool) -> Loaded {
    let mut repository = DecodedSource::proposed_rule(ParsedAllowRule::decode(rule.0).unwrap())
        .screen_credentials(&Redactor::new())
        .unwrap()
        .project_literals(&Redactor::new(), |literal, _| {
            Ok::<_, ()>(LiteralProjection::Present(literal.as_str().into()))
        })
        .unwrap();
    let extra = ParsedAllowRule::decode(
        json!({"name":"unrelated","executable":"/native","effect":"write","subcommands":["other"]})
            .as_object()
            .unwrap()
            .clone(),
    )
    .unwrap();
    repository.rules.push(Rule(extra.fields().clone()));
    let mut global = global(mode == Storage::LiveDeny && refreshing);
    if mode == Storage::Global {
        global.rules = std::mem::take(&mut repository.rules);
    }
    if mode == Storage::RemoveNext && refreshing {
        repository.rules.clear();
    }
    let mut policy = crate::permissions::builtin_policy(PermissionMode::Ask, policy().sandbox);
    policy.rules = repository
        .rules
        .iter()
        .chain(&global.rules)
        .cloned()
        .collect();
    policy.deny_rules.extend(global.deny.clone());
    policy
        .secret_exclusions
        .clone_from(&global.secret_exclusions);
    let commands = CommandRules::from_sources(Some(&global), Some(&repository), None).unwrap();
    Loaded {
        policy,
        commands,
        max_mode: PermissionMode::FullAuto,
        diagnostics: vec![],
    }
}
pub(super) fn snapshot() -> Loaded {
    let rule = ParsedAllowRule::decode(
        json!({"name":"snapshot","executable":"/native","effect":"write","subcommands":["build"]})
            .as_object()
            .unwrap()
            .clone(),
    )
    .unwrap();
    let mut result = loaded(Rule(rule.fields().clone()), Storage::Repository, false);
    result.policy.rules.pop();
    let repository = DecodedSource::proposed_rule(rule)
        .screen_credentials(&Redactor::new())
        .unwrap()
        .project_literals(&Redactor::new(), |literal, _| {
            Ok::<_, ()>(LiteralProjection::Present(literal.as_str().into()))
        })
        .unwrap();
    result.commands =
        CommandRules::from_sources(Some(&global(false)), Some(&repository), None).unwrap();
    result
}
