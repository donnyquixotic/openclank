//! Native config output pins HTTP address, trust and credential selectors without making requests.

use super::*;

const SETTINGS: &[&str] = &[
    "curloptResolve",
    "sslVerify",
    "sslCAInfo",
    "sslCAPath",
    "sslCert",
    "sslKey",
    "proxySSLCert",
    "proxySSLKey",
    "proxySSLCAInfo",
    "cookieFile",
    "saveCookies",
    "delegation",
    "followRedirects",
    "schannelCheckRevoke",
    "schannelUseSSLCAInfo",
];

const SENTINEL: &str = "private-http-setting-value";

#[test]
fn http_settings_refuse_local_and_worktree_origins_without_exposing_values() {
    for linked in [false, true] {
        let fixture = Fixture::new(linked);
        let path = if linked {
            fixture.set(
                &fixture.common.join("config"),
                "extensions.worktreeConfig",
                "true",
            );
            let path = fixture.private.join("config.worktree");
            fs::write(&path, b"").unwrap();
            path
        } else {
            fixture.common.join("config")
        };
        let original = fs::read(&path).unwrap();
        for field in SETTINGS {
            for key in forms(field) {
                fs::write(&path, &original).unwrap();
                fixture.set(&path, &key, SENTINEL);
                assert_refused(&fixture, &fixture.output(), &key);
            }
        }
    }
}

#[test]
fn http_settings_refuse_native_repository_include_frames_at_local_and_global_scope() {
    for global in [false, true] {
        let fixture = Fixture::new(false);
        let include = fixture.work.join("included-http");
        let source = if global {
            fixture.root.join("home/.gitconfig")
        } else {
            fixture.common.join("config")
        };
        fixture.set(&source, "include.path", include.to_str().unwrap());
        for field in SETTINGS {
            for key in forms(field) {
                fs::write(&include, b"").unwrap();
                fixture.set(&include, &key, SENTINEL);
                let bytes = fixture.output();
                let scope = if global { "global" } else { "local" };
                let frame = http_frame(&bytes, &key);
                let expected = format!("{scope}\0file:{}\0", include.display());
                assert!(frame.starts_with(expected.as_bytes()));
                // Isolate the native HTTP frame so include.path's separate refusal cannot mask it.
                assert_refused(&fixture, &frame, &key);
                assert!(fixture.audit_bytes(&bytes).is_err());
            }
        }
    }
}

#[test]
fn trusted_global_and_system_http_settings_remain_allowed() {
    let fixture = Fixture::new(false);
    for path in [
        fixture.root.join("home/.gitconfig"),
        fixture.root.join("system"),
    ] {
        for field in SETTINGS {
            for key in forms(field) {
                fixture.set(&path, &key, SENTINEL);
            }
        }
    }
    fixture.audit().unwrap();
}

#[test]
fn http_audit_selects_the_variable_instead_of_subsection_text() {
    let fixture = Fixture::new(false);
    let path = fixture.common.join("config");
    for field in SETTINGS {
        fixture.set(
            &path,
            &format!("http.https://{field}.example.invalid/path.postBuffer"),
            "123",
        );
    }
    for key in [
        "http.postBuffer",
        "http.https://unconfigured.example.invalid/postBuffer.postBuffer",
        "other.http.sslVerify",
    ] {
        fixture.set(&path, key, "123");
    }
    fixture.audit().unwrap();
}

#[test]
fn local_savecookies_cannot_write_the_global_cookie_file() {
    let fixture = Fixture::new(false);
    let cookies = fixture.root.join("cookies");
    let original = b"owned-cookie-sentinel\n";
    fs::write(&cookies, original).unwrap();
    let global = fixture.root.join("home/.gitconfig");
    fixture.set(&global, "http.cookieFile", cookies.to_str().unwrap());
    fixture.set(&global, "http.saveCookies", "true");
    fixture.audit().unwrap();
    let local = fixture.common.join("config");
    let config = fs::read(&local).unwrap();
    for key in forms("saveCookies") {
        fs::write(&local, &config).unwrap();
        fixture.set(&local, &key, "true");
        assert_refused(&fixture, &fixture.output(), &key);
        assert_eq!(fs::read(&cookies).unwrap(), original);
    }
}

fn forms(field: &str) -> [String; 2] {
    [
        format!("http.{field}"),
        format!("HTTP.https://Unconfigured.Example.invalid/team.repo.{field}"),
    ]
}

fn assert_refused(fixture: &Fixture, bytes: &[u8], key: &str) {
    let error = fixture.audit_bytes(bytes).unwrap_err();
    assert!(
        matches!(&error, AuditError::Key(actual) if actual.eq_ignore_ascii_case(key)),
        "expected {key}: {error}"
    );
    assert!(!error.to_string().contains(SENTINEL));
    assert!(!fixture.root.join("marker").exists());
}

fn http_frame(bytes: &[u8], key: &str) -> Vec<u8> {
    let fields: Vec<_> = bytes
        .strip_suffix(&[0])
        .unwrap()
        .split(|byte| *byte == 0)
        .collect();
    let fields = fields
        .as_chunks::<3>()
        .0
        .iter()
        .find(|fields| {
            fields[2]
                .split(|byte| *byte == b'\n')
                .next()
                .is_some_and(|actual| actual.eq_ignore_ascii_case(key.as_bytes()))
        })
        .unwrap();
    let mut frame = Vec::new();
    for field in fields {
        frame.extend_from_slice(field);
        frame.push(0);
    }
    frame
}
