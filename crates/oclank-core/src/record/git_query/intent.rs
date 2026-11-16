//! Fixed query arguments bind recorded roots and immutable same-parent native inputs.

use super::{GitQueryIdentityError, Result};
use crate::record::{
    Header, JsonObject, Op, Record, RecordBody, SandboxKind, Spill, ToolCall, ToolIntent,
};

#[derive(PartialEq)]
struct Arguments<'a> {
    query: &'a str,
    lookup: &'a str,
    argv: Vec<&'a str>,
}

pub(super) fn remote_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

fn shape(intent: &ToolIntent, header: &Header) -> bool {
    let Spill::Inline(args) = &intent.args else {
        return false;
    };
    intent.tool == "git"
        && intent.intent_hash == crate::record::intent_hash("git", args, &intent.cwd, None, &[])
        && intent.cwd == header.worktree
        && matches!(intent.preimage, Some(None))
        && intent.after.is_none()
        && intent.observed_absent.is_empty()
        && intent.sandbox.applied == SandboxKind::None
        && intent.sandbox.network
        && intent.sandbox.signals_scoped == Some(false)
        && intent.read_execution.is_none()
        && intent.timeout_ms == 10_000
        && matches!(intent.child, Some(None))
        && matches!(intent.child_budget_usd, Some(None))
}

fn arguments(intent: &ToolIntent) -> Option<Arguments<'_>> {
    let Spill::Inline(object) = &intent.args else {
        return None;
    };
    if object.len() != 3 {
        return None;
    }
    let words = object.get("argv")?.as_array()?;
    if words.len() > 256
        || words
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::len)
            .sum::<usize>()
            > 8192
    {
        return None;
    }
    Some(Arguments {
        query: object.get("query")?.as_str()?,
        lookup: object.get("lookup")?.as_str()?,
        argv: words
            .iter()
            .map(serde_json::Value::as_str)
            .collect::<Option<_>>()?,
    })
}

fn expected(
    arguments: &Arguments<'_>,
    header: &Header,
    index: usize,
    parent: Option<&JsonObject>,
) -> bool {
    let Some(git) = &header.git else {
        return false;
    };
    if !arguments.lookup.starts_with('/')
        || arguments.lookup.contains('\0')
        || arguments.lookup.len() > 4096
        || arguments.argv.iter().any(|word| word.contains('\0'))
    {
        return false;
    }
    let git_dir = format!("--git-dir={}", git.git_dir());
    let worktree = format!("--work-tree={}", header.worktree);
    let prefix = [
        "git",
        "--no-pager",
        "-C",
        &header.worktree,
        &git_dir,
        &worktree,
    ];
    let Some(tail) = arguments.argv.strip_prefix(prefix.as_slice()) else {
        return false;
    };
    if index.is_multiple_of(2) {
        arguments.query == "config"
            && tail
                == [
                    "config",
                    "--null",
                    "--list",
                    "--show-origin",
                    "--show-scope",
                    "--includes",
                ]
    } else {
        let remote = match tail {
            ["remote", "get-url", "--all", "--", remote] => Some((false, *remote)),
            ["remote", "get-url", "--push", "--all", "--", remote] => Some((true, *remote)),
            _ => None,
        };
        arguments.query == "remote_urls"
            && remote.is_some_and(|(push, remote)| {
                remote_name(remote)
                    && parent.is_none_or(|parent| {
                        parent.get("remote").and_then(serde_json::Value::as_str) == Some(remote)
                            && (parent.get("operation").and_then(serde_json::Value::as_str)
                                == Some("push"))
                                == push
                    })
            })
    }
}

fn find(records: &[Record], query: Op) -> Option<&ToolIntent> {
    records.iter().find_map(|record| match &record.body {
        RecordBody::ToolIntent(intent) if intent.op == query => Some(intent),
        _ => None,
    })
}

pub(super) fn validate(
    records: &[Record],
    query: Op,
    index: usize,
    parent: Option<&JsonObject>,
    queries: &[&ToolCall],
) -> Result<()> {
    let Some((seq, intent)) = records.iter().find_map(|record| match &record.body {
        RecordBody::ToolIntent(intent) if intent.op == query => Some((record.seq, intent)),
        _ => None,
    }) else {
        return Ok(());
    };
    let header = records
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            RecordBody::Header(header) if record.seq < seq => Some(header),
            _ => None,
        })
        .ok_or(GitQueryIdentityError::Intent)?;
    let policy = records.iter().rev().find_map(|record| match &record.body {
        RecordBody::Policy(policy) if record.seq < seq => Some((record.seq, policy.mode)),
        _ => None,
    });
    let args = arguments(intent).ok_or(GitQueryIdentityError::Intent)?;
    let base = find(records, queries[0].op).ok_or(GitQueryIdentityError::Intent)?;
    let base_args = arguments(base).ok_or(GitQueryIdentityError::Intent)?;
    if !shape(intent, header)
        || policy.is_none_or(|(seq, mode)| {
            seq != intent.policy || mode == crate::record::PermissionMode::ReadOnly
        })
        || !expected(&args, header, index, parent)
        || args.lookup != base_args.lookup
        || intent.env_policy != base.env_policy
        || index >= 2
            && find(records, queries[index - 2].op)
                .and_then(arguments)
                .is_none_or(|prior| prior != args)
    {
        return Err(GitQueryIdentityError::Intent);
    }
    Ok(())
}
