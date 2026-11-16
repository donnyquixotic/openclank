//! The exact config builder inspects forbidden settings without executing their programs.

use super::*;

pub(super) fn case(executable: &Path) {
    for linked in [false, true] {
        basic(executable, linked);
        bootstrap(executable, linked);
    }
    private_output(executable);
    output_limits(executable);
}

fn basic(executable: &Path, linked: bool) {
    let owned = Owned::new(linked);
    let plan = owned.plan();
    let config = execute(Query::config(&plan).unwrap(), executable);
    assert!(
        matches!(&config.released.account, Account::Report { report, .. } if report.exit == Exit::Code(0) && report.ownership == Ownership::Known)
    );
    assert!(config.released.duration > Duration::ZERO);
    assert_eq!(
        config.released.counts[0].bytes,
        u64::try_from(config.released.stdout().unwrap().len()).unwrap()
    );
    let hash = config.query.env_policy().clone();
    assert!(!config.notice().contains("git.example.invalid"));
    let urls = config.into_url_query().unwrap();
    assert_eq!(urls.env_policy(), &hash);
    let result = execute(urls, executable);
    assert!(!result.notice().contains("git.example.invalid"));
    let urls = result.into_urls(FileRemotes::Forbidden).unwrap();
    assert_eq!(urls.as_slice(), ["https://git.example.invalid/repository"]);
    assert_eq!(
        fs::read(owned.fixture.root.join("home/invocations")).unwrap(),
        b"xx"
    );
}

fn bootstrap(executable: &Path, linked: bool) {
    let owned = Owned::new(linked);
    let plan = owned.plan();
    fs::write(owned.fixture.work.join("tracked"), b"owned\n").unwrap();
    Owned::control(&plan, &["add", "--", "tracked"]);
    let monitor = owned.fixture.root.join("monitor");
    fs::write(
        &monitor,
        b"#!/bin/sh\nprintf seen > \"$HOME/monitor-ran\"\nprintf 'token\\0'\n",
    )
    .unwrap();
    fs::set_permissions(&monitor, fs::Permissions::from_mode(0o700)).unwrap();
    owned.fixture.set(
        &owned.fixture.common.join("config"),
        "core.fsmonitor",
        monitor.to_str().unwrap(),
    );
    Owned::control(&plan, &["status", "--porcelain", "--ignore-submodules=all"]);
    assert!(
        owned.fixture.root.join("home/monitor-ran").exists(),
        "positive status control must execute fsmonitor"
    );
    fs::remove_file(owned.fixture.root.join("home/monitor-ran")).unwrap();
    fs::write(owned.fixture.root.join("home/invocations"), b"").unwrap();
    let query = Query::config(&plan).unwrap();
    let expected: Vec<_> = plan
        .bound
        .audit_arguments()
        .unwrap()
        .into_iter()
        .map(|word| word.into_string().unwrap())
        .collect();
    assert_eq!(query.command.executable().argv()[1..], expected);
    let spawned = std::cell::Cell::new(0);
    let result = query
        .run(
            executable,
            &stop(),
            || spawned.set(spawned.get() + 1),
            |_, _| true,
        )
        .unwrap();
    assert!(result.released.stdout().is_some());
    assert!(
        matches!(&result.released.account, Account::Report { report, .. } if report.exit == Exit::Code(0))
    );
    assert!(!owned.fixture.root.join("home/monitor-ran").exists());
    assert!(matches!(result.into_url_query(), Err(QueryError::Audit)));
    assert_eq!(spawned.get(), 1);
    assert_eq!(
        fs::read(owned.fixture.root.join("home/invocations")).unwrap(),
        b"x"
    );
}

fn private_output(executable: &Path) {
    let owned = Owned::new(false);
    let sentinel = "private-config-sentinel";
    owned.fixture.set(
        &owned.fixture.root.join("home/.gitconfig"),
        "http.extraHeader",
        sentinel,
    );
    let plan = owned.plan();
    let result = execute(Query::config(&plan).unwrap(), executable);
    assert!(
        result
            .released
            .stdout()
            .unwrap()
            .windows(sentinel.len())
            .any(|bytes| bytes == sentinel.as_bytes())
    );
    assert!(!result.notice().contains(sentinel));
    let urls = result.into_url_query().unwrap();
    assert!(
        execute(urls, executable)
            .into_urls(FileRemotes::Forbidden)
            .is_ok()
    );
    owned.fixture.set(
        &owned.fixture.common.join("config"),
        "http.sslCAInfo",
        "private-forbidden-value",
    );
    let result = execute(Query::config(&plan).unwrap(), executable);
    assert!(!result.notice().contains("private-forbidden-value"));
    assert!(matches!(result.into_url_query(), Err(QueryError::Audit)));
    owned.git("printf private-stdout-sentinel\nprintf private-stderr-sentinel >&2\nexit 7\n");
    let result = execute(Query::config(&plan).unwrap(), executable);
    assert!(result.released.stdout().is_none());
    assert_eq!(result.released.counts[0].bytes, 23);
    assert_eq!(result.released.counts[1].bytes, 23);
    assert!(
        matches!(&result.released.account, Account::Report { report, .. } if report.exit == Exit::Code(7) && report.ownership == Ownership::Known)
    );
    assert!(!result.notice().contains("sentinel"));
    assert!(!result.notice().contains("sign-in"));
    assert!(matches!(result.into_url_query(), Err(QueryError::Output)));
}

fn output_limits(executable: &Path) {
    let owned = Owned::new(false);
    owned.git("head -c 1048577 /dev/zero\n");
    let plan = owned.plan();
    let result = execute(Query::config(&plan).unwrap(), executable);
    assert_eq!(result.released.counts[0].bytes, 1_048_577);
    assert!(result.released.overflow);
    assert!(result.released.stdout().is_none());
    assert!(result.notice().contains("exceeded its private bound"));
    assert!(matches!(result.into_url_query(), Err(QueryError::Output)));
    for count in [32, 33] {
        owned.git(&format!("for word in \"$@\"; do if [ \"$word\" = config ]; then export GIT_CONFIG_SYSTEM=\"$HOME/../system\"; exec /usr/bin/git \"$@\"; fi; done\ni=0\nwhile [ \"$i\" -lt {count} ]; do printf 'https://git.example.invalid/repository\\n'; i=$((i+1)); done\n"));
        let result = execute(
            execute(Query::config(&plan).unwrap(), executable)
                .into_url_query()
                .unwrap(),
            executable,
        );
        if count == 32 {
            assert_eq!(
                result
                    .into_urls(FileRemotes::Forbidden)
                    .unwrap()
                    .as_slice()
                    .len(),
                32
            );
        } else {
            assert!(matches!(
                result.into_urls(FileRemotes::Forbidden),
                Err(QueryError::Output)
            ));
        }
    }
    for length in [8192, 8193, 65537] {
        let prefix = "https://git.example.invalid/";
        owned.git(&format!("for word in \"$@\"; do if [ \"$word\" = config ]; then export GIT_CONFIG_SYSTEM=\"$HOME/../system\"; exec /usr/bin/git \"$@\"; fi; done\nprintf '{prefix}'\nhead -c {} /dev/zero | tr '\\000' a\nprintf '\\n'\n", length-prefix.len()));
        let result = execute(
            execute(Query::config(&plan).unwrap(), executable)
                .into_url_query()
                .unwrap(),
            executable,
        );
        if length == 8192 {
            assert_eq!(
                result.into_urls(FileRemotes::Forbidden).unwrap().as_slice()[0].len(),
                length
            );
        } else {
            assert!(matches!(
                result.into_urls(FileRemotes::Forbidden),
                Err(QueryError::Output)
            ));
        }
    }
}
