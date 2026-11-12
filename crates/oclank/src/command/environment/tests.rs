use super::*;
use crate::fixture::Scratch;
use std::fs;
use std::os::unix::ffi::OsStringExt;

mod native;

const HOME: &str = "/supplied/home/./";
const SECRET: &str = "private-environment-fixture";

fn fixture() -> (Scratch, SearchPath) {
    let scratch = Scratch::created("command-environment");
    let search = SearchPath::new(&scratch, Some(OsStr::new("/usr/bin"))).unwrap();
    (scratch, search)
}

fn build(
    search: &SearchPath,
    snapshot: &[(OsString, OsString)],
    pass: &[String],
) -> BuiltEnvironment {
    BuiltEnvironment::new(snapshot, Some(Path::new(HOME)), search, pass).unwrap()
}

fn pair(name: &str, value: &str) -> (OsString, OsString) {
    (name.into(), value.into())
}

#[test]
fn fixed_values_and_every_forbidden_family_ignore_native_overrides_and_duplicates() {
    let (_scratch, search) = fixture();
    let blocked = [
        "AWS_PROBE",
        "AZURE_PROBE",
        "GOOGLE_PROBE",
        "GCLOUD_PROBE",
        "GITHUB_PROBE",
        "GH_PROBE",
        "GITLAB_PROBE",
        "OPENAI_PROBE",
        "ANTHROPIC_PROBE",
        "OPENROUTER_PROBE",
        "OCLANK_PROBE",
        "TWINE_PROBE",
        "UV_INDEX_PROBE",
        "GIT_PROBE",
        "SSL_CERT_PROBE",
        "LD_PROBE",
        "DYLD_PROBE",
        "CUSTOM_TOKEN",
        "CUSTOM_SECRET",
        "CUSTOM_API_KEY",
        "CUSTOM_PASSWORD",
        "NPM_TOKEN",
        "NODE_AUTH_TOKEN",
        "CARGO_REGISTRY_TOKEN",
        "SSH_AUTH_SOCK",
        "SSH_AGENT_PID",
        "GPG_AGENT_INFO",
        "GNUPGHOME",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "CURL_CA_BUNDLE",
        "REQUESTS_CA_BUNDLE",
        "SSLKEYLOGFILE",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "CARGO_TARGET_DIR",
        "PATH",
        "HOME",
        "LANG",
        "LC_ALL",
        "TERM",
        "NO_COLOR",
    ];
    let mut snapshot = Vec::new();
    for name in blocked {
        snapshot.push((name.into(), OsString::from_vec(vec![0xff, 0])));
        snapshot.push(pair(name, SECRET));
    }
    snapshot.push((OsString::from_vec(vec![0xff]), SECRET.into()));
    snapshot.push(pair("UNSELECTED", SECRET));
    snapshot.push(("UNSELECTED".into(), OsString::from_vec(vec![0xff, 0])));
    let result = build(&search, &snapshot, &blocked.map(str::to_owned));
    let expected = BTreeMap::from([
        ("HOME", HOME),
        ("LANG", "C.UTF-8"),
        ("LC_ALL", "C.UTF-8"),
        ("NO_COLOR", "1"),
        ("PATH", "/usr/bin"),
        ("TERM", "dumb"),
    ])
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect();
    assert_eq!(result.variables(), &expected);
    assert_eq!(result.hash(), build(&search, &[], &[]).hash());
    let valid_snapshot = blocked
        .iter()
        .map(|name| pair(name, SECRET))
        .collect::<Vec<_>>();
    assert_eq!(
        build(&search, &valid_snapshot, &blocked.map(str::to_owned)).variables(),
        &expected
    );
}

#[test]
fn default_and_rule_selection_preserve_values_with_exact_linux_name_boundaries() {
    let (_scratch, search) = fixture();
    let defaults = [
        "TZ",
        "CARGO_TERM_COLOR",
        "RUST_BACKTRACE",
        "RUST_LOG",
        "NODE_ENV",
        "PYTHONDONTWRITEBYTECODE",
        "PYTHONUNBUFFERED",
        "CI",
        "FORCE_COLOR",
        "TMPDIR",
        "TMP",
        "TEMP",
    ];
    let custom = [
        "AWS",
        "AWSX_KEY",
        "MY_AWS_PROBE",
        "PREFIX_GIT_PROBE",
        "MY_LD_PATH",
        "MY_TOKEN_X",
        "TOKEN",
        "GIT",
        "LD",
        "DYLD",
        "SSL_CERT",
        "HTTP_PROXY_X",
        "aws_PROBE",
        "CUSTOM_token",
        "tz",
        "_CUSTOM0",
    ];
    let value = "  line\n=\tvalue  ";
    let snapshot = defaults
        .into_iter()
        .chain(custom)
        .map(|name| pair(name, value))
        .collect::<Vec<_>>();
    let default = build(&search, &snapshot, &[]);
    for name in defaults {
        assert_eq!(default.variables()[name], value);
    }
    for name in custom {
        assert!(!default.variables().contains_key(name));
    }
    let pass = custom.map(str::to_owned);
    let selected = build(&search, &snapshot, &pass);
    for name in custom {
        assert_eq!(selected.variables()[name], value);
    }
    let duplicated_pass = pass.iter().chain(&pass).cloned().collect::<Vec<_>>();
    assert_eq!(
        selected.hash(),
        build(&search, &snapshot, &duplicated_pass).hash()
    );
}

#[test]
fn forbidden_families_include_empty_wildcard_payloads() {
    let (_scratch, search) = fixture();
    let names = [
        "AWS_",
        "AZURE_",
        "GOOGLE_",
        "GCLOUD_",
        "GITHUB_",
        "GH_",
        "GITLAB_",
        "OPENAI_",
        "ANTHROPIC_",
        "OPENROUTER_",
        "OCLANK_",
        "TWINE_",
        "UV_INDEX_",
        "GIT_",
        "SSL_CERT_",
        "LD_",
        "DYLD_",
        "_TOKEN",
        "_SECRET",
        "_API_KEY",
        "_PASSWORD",
    ];
    let snapshot = names.map(|name| pair(name, SECRET));
    assert_eq!(
        build(&search, &snapshot, &names.map(str::to_owned)).variables(),
        build(&search, &[], &[]).variables()
    );
}

#[test]
fn raw_pass_names_obey_the_ascii_schema_without_quoting_rejected_input() {
    let (_scratch, search) = fixture();
    let long = "A".repeat(257);
    for name in [
        "", "A=B", "A-*", "A B", "A\nB", "1KEY", "ENV_é", &long, SECRET,
    ] {
        let name = if name == SECRET {
            format!("{SECRET}=value")
        } else {
            name.to_owned()
        };
        let error = BuiltEnvironment::new(&[], Some(Path::new(HOME)), &search, &[name])
            .err()
            .unwrap();
        assert!(matches!(error, EnvironmentError::PassName));
        assert!(!error.to_string().contains(SECRET));
    }
    for name in ["_".to_owned(), "a0".to_owned(), "A".repeat(256)] {
        let result = build(
            &search,
            &[(name.clone().into(), "kept".into())],
            std::slice::from_ref(&name),
        );
        assert_eq!(result.variables()[&name], "kept");
    }
}

#[test]
fn selected_native_values_and_duplicate_keys_refuse_without_a_partial_result() {
    let (_scratch, search) = fixture();
    for value in [
        OsString::from_vec(vec![0xff]),
        OsString::from(format!("{SECRET}\0tail")),
    ] {
        let result =
            BuiltEnvironment::new(&[("CI".into(), value)], Some(Path::new(HOME)), &search, &[]);
        let error = result.err().unwrap();
        assert!(matches!(error, EnvironmentError::Value));
        assert!(!error.to_string().contains(SECRET));
    }
    for values in [["first", "second"], ["second", "first"], ["same", "same"]] {
        for name in ["CI", "CUSTOM"] {
            let result = BuiltEnvironment::new(
                &values.map(|value| pair(name, value)),
                Some(Path::new(HOME)),
                &search,
                &["CUSTOM".to_owned()],
            );
            assert!(matches!(result, Err(EnvironmentError::Duplicate)));
        }
    }
    assert_eq!(build(&search, &[pair("CI", "")], &[]).variables()["CI"], "");
}

#[test]
fn explicit_home_is_required_without_fallback_or_filesystem_normalization() {
    let (_scratch, search) = fixture();
    let invalid = [
        None,
        Some(Path::new("").to_owned()),
        Some(Path::new("relative").to_owned()),
        Some(Path::new(&format!("/{SECRET}\0tail")).to_owned()),
        Some(std::path::PathBuf::from(OsString::from_vec(
            b"/invalid\xff".to_vec(),
        ))),
    ];
    for home in invalid {
        let error = BuiltEnvironment::new(&[pair("HOME", HOME)], home.as_deref(), &search, &[])
            .err()
            .unwrap();
        assert!(matches!(error, EnvironmentError::Home));
        assert!(!error.to_string().contains(SECRET));
    }
    assert_eq!(
        build(&search, &[pair("HOME", "/other")], &["HOME".to_owned()]).variables()["HOME"],
        HOME
    );
}

#[test]
fn hash_is_of_independent_literal_sorted_json_and_only_effective_values() {
    let (_scratch, search) = fixture();
    let mut snapshot = vec![
        pair("TZ", "UTC"),
        pair("EXTRA", "line\n\"\\=\té"),
        pair("CI", ""),
    ];
    let pass = ["EXTRA".to_owned()];
    let result = build(&search, &snapshot, &pass);
    let expected = r#"{"CI":"","EXTRA":"line\n\"\\=\té","HOME":"/supplied/home/./","LANG":"C.UTF-8","LC_ALL":"C.UTF-8","NO_COLOR":"1","PATH":"/usr/bin","TERM":"dumb","TZ":"UTC"}"#;
    assert_eq!(result.hash(), &ContentHash::of(expected.as_bytes()));
    assert_eq!(
        result.variables(),
        &serde_json::from_str::<BTreeMap<String, String>>(expected).unwrap()
    );
    snapshot.reverse();
    snapshot.extend([
        pair("IGNORED", "changed"),
        pair("OPENAI_API_KEY", SECRET),
        pair("PATH", "wrong"),
    ]);
    assert_eq!(result.hash(), build(&search, &snapshot, &pass).hash());
    snapshot[1] = pair("EXTRA", "effective change");
    assert_ne!(result.hash(), build(&search, &snapshot, &pass).hash());
}
