//! The hosts `web_fetch` reaches without asking: documentation sites, read
//! for an answer and never written to.

/// Each is matched exactly; a subdomain is another host and asks.
pub const DOCUMENTATION_HOSTS: [&str; 41] = [
    "docs.rs",
    "doc.rust-lang.org",
    "crates.io",
    "developer.mozilla.org",
    "docs.python.org",
    "pypi.org",
    "nodejs.org",
    "www.npmjs.com",
    "go.dev",
    "pkg.go.dev",
    "learn.microsoft.com",
    "docs.github.com",
    "react.dev",
    "www.typescriptlang.org",
    "vuejs.org",
    "svelte.dev",
    "nextjs.org",
    "angular.dev",
    "tailwindcss.com",
    "docs.djangoproject.com",
    "fastapi.tiangolo.com",
    "kotlinlang.org",
    "docs.swift.org",
    "dart.dev",
    "api.flutter.dev",
    "docs.ruby-lang.org",
    "www.php.net",
    "en.cppreference.com",
    "docs.astral.sh",
    "docs.docker.com",
    "kubernetes.io",
    "git-scm.com",
    "www.postgresql.org",
    "www.sqlite.org",
    "developer.android.com",
    "developer.apple.com",
    "docs.aws.amazon.com",
    "cloud.google.com",
    "docs.npmjs.com",
    "docs.anthropic.com",
    "platform.openai.com",
];

/// Whether a fetch from `host` runs without asking.
#[must_use]
pub fn fetch_allowed(host: &str) -> bool {
    DOCUMENTATION_HOSTS.contains(&host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_hosts_run_without_asking() {
        assert!(fetch_allowed("docs.rs"));
        assert!(fetch_allowed("developer.mozilla.org"));
        for host in [
            "evil.docs.rs",
            "docs.rs.example.com",
            "example.com",
            "npmjs.com",
        ] {
            assert!(!fetch_allowed(host), "{host}");
        }
    }
}
