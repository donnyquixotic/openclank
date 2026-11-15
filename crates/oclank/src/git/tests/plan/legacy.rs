//! Audited named remotes exclude Git's legacy URL/refspec files, while native config wins collisions.

use super::*;

/// Distinct owned sources distinguish configured transport from legacy fallback without networking.
struct Legacy {
    fixture: Fixture,
    old: Fixture,
    configured: Fixture,
}

impl Legacy {
    fn new(kind: &str) -> Self {
        let fixture = Fixture::new(false);
        let old = Fixture::new(false);
        let configured = Fixture::new(false);
        prepare_commit(&old);
        prepare_commit(&configured);
        run(
            &configured.root,
            [
                "-C",
                configured.work.to_str().unwrap(),
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "configured source",
            ],
        );
        let directory = fixture.common.join(kind);
        fs::create_dir_all(&directory).unwrap();
        let text = if kind == "remotes" {
            format!(
                "URL: {}\nPull: +refs/heads/main:refs/heads/legacy-result\n",
                old.work.display()
            )
        } else {
            format!("{}#main\n", old.work.display())
        };
        fs::write(directory.join("origin"), text).unwrap();
        Self {
            fixture,
            old,
            configured,
        }
    }

    fn refs(&self) -> Vec<u8> {
        let mut arguments = self.fixture.bound.bound_arguments().unwrap();
        arguments.extend(["for-each-ref", "--format=%(refname)"].map(OsString::from));
        run(&self.fixture.root, arguments).stdout
    }

    fn native_url(&self, name: &str) -> Vec<u8> {
        let mut arguments = self.fixture.bound.bound_arguments().unwrap();
        arguments.extend(["remote", "get-url", "--all", "--", name].map(OsString::from));
        run(&self.fixture.root, arguments).stdout
    }
}

#[test]
fn legacy_only_remote_selection_refuses_before_any_ref_updates() {
    let mut accepted = Vec::new();
    let mut changed = Vec::new();
    for kind in ["remotes", "branches"] {
        let legacy = Legacy::new(kind);
        let fixture = &legacy.fixture;
        let hooks = hooks(fixture);
        let remote = RemoteName::new("origin").unwrap();
        let config = fixture.output();
        match UrlQuery::new(&fixture.bound, &remote, Direction::Fetch, &config) {
            Ok(query) => {
                let urls = run(&fixture.root, query.arguments().unwrap()).stdout;
                assert_eq!(
                    query
                        .parse(&urls, FileRemotes::UserRule)
                        .unwrap()
                        .as_slice(),
                    [legacy.old.work.to_str().unwrap()]
                );
                accepted.push((kind, "query"));
            }
            Err(error) => assert!(matches!(
                error,
                PlanError::Audit(AuditError::MissingRemoteUrl)
            )),
        }
        match plan::arguments(
            &fixture.bound,
            &config,
            &Operation::Fetch(&remote),
            &hooks,
            FileRemotes::UserRule,
        ) {
            Ok(arguments) => {
                run(&fixture.root, arguments);
                accepted.push((kind, "plan"));
            }
            Err(error) => assert!(matches!(
                error,
                PlanError::Audit(AuditError::MissingRemoteUrl)
            )),
        }
        let refs = legacy.refs();
        if !refs.is_empty() {
            changed.push((kind, String::from_utf8(refs).unwrap()));
        }
    }
    assert!(
        changed.is_empty(),
        "legacy-selected ref updates: {changed:?}"
    );
    assert!(
        accepted.is_empty(),
        "legacy-only remotes accepted: {accepted:?}"
    );
}

#[test]
fn exact_case_configured_urls_override_both_legacy_url_and_refspec_files() {
    for kind in ["remotes", "branches"] {
        let legacy = Legacy::new(kind);
        let fixture = &legacy.fixture;
        let hooks = hooks(fixture);
        let lower = RemoteName::new("origin").unwrap();
        let upper = RemoteName::new("Origin").unwrap();
        fixture.set(
            &fixture.common.join("config"),
            "remote.Origin.url",
            legacy.configured.work.to_str().unwrap(),
        );
        assert_eq!(
            legacy.native_url("origin"),
            format!("{}\n", legacy.old.work.display()).as_bytes()
        );
        assert_eq!(
            legacy.native_url("Origin"),
            format!("{}\n", legacy.configured.work.display()).as_bytes()
        );
        let config = fixture.output();
        UrlQuery::new(&fixture.bound, &upper, Direction::Fetch, &config).unwrap();
        assert!(matches!(
            UrlQuery::new(&fixture.bound, &lower, Direction::Fetch, &config),
            Err(PlanError::Audit(AuditError::MissingRemoteUrl))
        ));
        fixture.set(
            &fixture.common.join("config"),
            "remote.origin.url",
            legacy.configured.work.to_str().unwrap(),
        );
        let config = fixture.output();
        let query = UrlQuery::new(&fixture.bound, &lower, Direction::Fetch, &config).unwrap();
        let urls = run(&fixture.root, query.arguments().unwrap()).stdout;
        assert_eq!(
            query
                .parse(&urls, FileRemotes::UserRule)
                .unwrap()
                .as_slice(),
            [legacy.configured.work.to_str().unwrap()]
        );
        run(
            &fixture.root,
            plan::arguments(
                &fixture.bound,
                &config,
                &Operation::Fetch(&lower),
                &hooks,
                FileRemotes::UserRule,
            )
            .unwrap(),
        );
        let oid = run(
            &legacy.configured.root,
            [
                "-C",
                legacy.configured.work.to_str().unwrap(),
                "rev-parse",
                "HEAD",
            ],
        )
        .stdout;
        let oid = std::str::from_utf8(&oid).unwrap().trim();
        assert!(
            fs::read_to_string(fixture.common.join("FETCH_HEAD"))
                .unwrap()
                .starts_with(oid)
        );
        assert_eq!(legacy.refs(), [] as [u8; 0]);
    }
}

#[test]
fn missing_or_empty_configured_urls_are_outside_the_private_subset() {
    for urls in [&[][..], &[""], &["https://example.invalid/repo", ""]] {
        let fixture = Fixture::new(false);
        let hooks = hooks(&fixture);
        let remote = RemoteName::new("origin").unwrap();
        let branch = BranchRef::new("refs/heads/main").unwrap();
        fixture.set(
            &fixture.common.join("config"),
            "remote.origin.pushurl",
            "https://example.invalid/repo",
        );
        for url in urls {
            fixture.set(&fixture.common.join("config"), "remote.origin.url", url);
        }
        let config = fixture.output();
        assert!(matches!(
            UrlQuery::new(&fixture.bound, &remote, Direction::Push, &config),
            Err(PlanError::Audit(AuditError::MissingRemoteUrl))
        ));
        assert!(matches!(
            plan::arguments(
                &fixture.bound,
                &config,
                &Operation::Push {
                    remote: &remote,
                    local: &branch,
                    destination: &branch
                },
                &hooks,
                FileRemotes::Forbidden
            ),
            Err(PlanError::Audit(AuditError::MissingRemoteUrl))
        ));
    }
}
