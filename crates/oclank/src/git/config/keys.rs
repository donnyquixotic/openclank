//! Repository-selected executable settings and namespace-writing refspecs refuse the whole invocation.

/// Bare settings that can select programs or redirect Git's authority.
const EXACT: &[&str] = &[
    "core.hookspath",
    "core.worktree",
    "core.fsmonitor",
    "core.alternaterefscommand",
    "core.sshcommand",
    "core.gitproxy",
    "core.pager",
    "core.editor",
    "core.askpass",
    "gpg.program",
    "gpg.ssh.defaultkeycommand",
    "credential.helper",
    "diff.external",
    "merge.tool",
    "sequence.editor",
    "rebase.instructionformat",
    "pull.twohead",
    "pull.octopus",
    "interactive.difffilter",
    "gc.recentobjectshook",
    "imap.tunnel",
    "web.browser",
    "help.browser",
    "diff.tool",
    "diff.guitool",
    "merge.guitool",
    "instaweb.browser",
    "instaweb.httpd",
    "instaweb.modulepath",
    "gitcvs.dbdriver",
    "svn.authorsprog",
    "include.path",
    "protocol.allow",
    "http.proxy",
    "ssh.variant",
];

/// HTTP settings that choose addresses, trust material, credentials or credential-file writes.
const HTTP: &[&str] = &[
    "curloptresolve",
    "sslverify",
    "sslcainfo",
    "sslcapath",
    "sslcert",
    "sslkey",
    "proxysslcert",
    "proxysslkey",
    "proxysslcainfo",
    "cookiefile",
    "savecookies",
    "delegation",
    "followredirects",
    "schannelcheckrevoke",
    "schannelusesslcainfo",
];

/// Matches repository-controlled program, include, transport and indirection settings.
pub(super) fn executable(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    EXACT.contains(&key.as_str())
        || key
            .strip_prefix("http.")
            .and_then(|rest| rest.rsplit('.').next())
            .is_some_and(|field| HTTP.contains(&field))
        || [
            "alias.",
            "pager.",
            // A trusted rebase format can select a repository-defined pretty alias.
            "pretty.",
            "browser.",
            "man.",
            "hook.",
            "sendemail.",
            "uploadpack.",
            "receive.",
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix))
        || [
            ("gpg.", ".program"),
            ("credential.", ".helper"),
            ("diff.", ".command"),
            ("diff.", ".textconv"),
            ("difftool.", ".cmd"),
            ("difftool.", ".path"),
            ("merge.", ".driver"),
            ("merge.", ".recursive"),
            ("branch.", ".mergeoptions"),
            ("mergetool.", ".cmd"),
            ("mergetool.", ".path"),
            ("guitool.", ".cmd"),
            ("tar.", ".command"),
            ("trailer.", ".command"),
            ("trailer.", ".cmd"),
            ("gitcvs.", ".dbdriver"),
            ("submodule.", ".update"),
            ("filter.", ".clean"),
            ("filter.", ".smudge"),
            ("filter.", ".process"),
            ("url.", ".insteadof"),
            ("url.", ".pushinsteadof"),
            ("includeif.", ".path"),
            ("remote.", ".vcs"),
            ("remote.", ".proxy"),
            ("remote.", ".uploadpack"),
            ("remote.", ".receivepack"),
            ("remote.", ".mirror"),
            ("remote.", ".push"),
            ("protocol.", ".allow"),
            ("http.", ".proxy"),
        ]
        .iter()
        .any(|(prefix, field)| key.starts_with(prefix) && key.ends_with(field))
}

/// Refuses automatic-object-source configuration at every scope in the private command subset.
pub(super) fn automatic_transport(key: &str) -> bool {
    if key.eq_ignore_ascii_case("extensions.partialclone")
        || key.eq_ignore_ascii_case("fetch.bundleuri")
        || key.eq_ignore_ascii_case("fetch.uriprotocols")
    {
        return true;
    }
    let Some((section, rest)) = key.split_once('.') else {
        return false;
    };
    section.eq_ignore_ascii_case("promisor")
        || section.eq_ignore_ascii_case("remote")
            && rest.rsplit_once('.').is_some_and(|(_, field)| {
                field.eq_ignore_ascii_case("promisor")
                    || field.eq_ignore_ascii_case("partialclonefilter")
            })
}

/// Rejects namespace-escaping fetch mappings and history-rewriting mirror or push settings.
pub(super) fn unsafe_remote(key: &str, value: Option<&[u8]>) -> bool {
    let Some((section, rest)) = key.split_once('.') else {
        return false;
    };
    let Some((remote, field)) = rest.rsplit_once('.') else {
        return false;
    };
    if !section.eq_ignore_ascii_case("remote") {
        return false;
    }
    if remote.is_empty() {
        return ["fetch", "mirror", "push"]
            .iter()
            .any(|name| field.eq_ignore_ascii_case(name));
    }
    if field.eq_ignore_ascii_case("mirror") {
        return !value.is_some_and(false_value);
    }
    if field.eq_ignore_ascii_case("push") {
        return value.is_some_and(|value| value.starts_with(b"+"));
    }
    if !field.eq_ignore_ascii_case("fetch") {
        return false;
    }
    let Some(value) = value.and_then(|bytes| std::str::from_utf8(bytes).ok()) else {
        return true;
    };
    let Some((_, destination)) = value.split_once(':') else {
        return true;
    };
    !destination.starts_with(&format!("refs/remotes/{remote}/")) || !refname(destination)
}

/// Checks destination components while permitting a single fetch-pattern wildcard.
fn refname(name: &str) -> bool {
    !name.contains("..")
        && !name.contains("@{")
        && !name
            .bytes()
            .any(|byte| byte <= b' ' || byte == 127 || b"~^:?\\[".contains(&byte))
        && !name.ends_with('.')
        && name.split('/').all(|part| {
            !part.is_empty() && !part.starts_with('.') && !part.as_bytes().ends_with(b".lock")
        })
        && name.bytes().filter(|byte| *byte == b'*').count() <= 1
}

/// Recognizes false booleans and integer-zero spellings; unknown forms refuse the audit.
fn false_value(value: &[u8]) -> bool {
    if [b"".as_slice(), b"false", b"no", b"off"]
        .iter()
        .any(|safe| value.eq_ignore_ascii_case(safe))
    {
        return true;
    }
    let value = value.trim_ascii_start();
    let value = value
        .strip_prefix(b"+")
        .or_else(|| value.strip_prefix(b"-"))
        .unwrap_or(value);
    let value = match value.split_last() {
        Some((b'k' | b'K' | b'm' | b'M' | b'g' | b'G', digits)) => digits,
        _ => value,
    };
    let value = value
        .strip_prefix(b"0x")
        .or_else(|| value.strip_prefix(b"0X"))
        .unwrap_or(value);
    !value.is_empty() && value.iter().all(|byte| *byte == b'0')
}
