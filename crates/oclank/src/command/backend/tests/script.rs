//! Native preparation executes private script calls with the same source, environment and /bin/sh dialect.

use super::*;
use oclank_core::tools::{ScriptInput, ScriptInputError};
use std::io::Read as _;
use std::process::{Command, Stdio};
mod screening;

#[test]
fn private_script_screening_uses_actual_native_facts_and_current_source_companions() {
    client::tests::driver("script-screening");
}

#[test]
fn private_script_non_utf8_argument_paths_refuse_before_preview() {
    client::tests::driver("script-screening-non-utf8");
}

#[test]
fn private_script_outside_to_protected_symlink_is_disclosed() {
    client::tests::driver("script-screening-protected");
}

#[test]
fn private_script_source_facts_and_native_execution_match_bin_sh() {
    client::tests::driver("script-oracle");
}

#[test]
fn private_script_timeout_and_cancel_return_reaped_native_accounts() {
    client::tests::driver("script-stops");
}

pub(in crate::command) fn native(root: &Path, executable: &Path, case: &str) {
    let (backend, writer) = fixture(root, executable);
    let context = writer.capture_context();
    if case == "script-screening-non-utf8" || case == "script-screening-protected" {
        screening::regression(&backend, root, case);
    } else if case == "script-screening" {
        screening::native(&backend, root);
    } else if case == "script-stops" {
        stopping(&backend, &context);
    } else {
        literal_oracles(&backend, &context);
        boundary(&backend, &context);
        complex_oracle(&backend, &context);
        execution_error(&backend, &context);
        refusals(&backend);
        assignment_patterns(&backend);
        assignment_expansions(&backend);
        assignment_punctuation(&backend);
        quoted_tilde_prefixes(&backend);
        screening::unsupported_oracles(&backend);
    }
}

fn fixture(root: &Path, executable: &Path) -> (Backend, Writer) {
    let work = root.join("work");
    let data = root.join("data");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&data).unwrap();
    fs::create_dir(work.join("oracle")).unwrap();
    let backend = Backend {
        search: SearchPath::new(&work, Some(std::ffi::OsStr::new("/usr/bin:/bin"))).unwrap(),
        binding: Binding::Plain(work.to_str().unwrap().into()),
        data: Arc::new(DataRoots::new(&data, &data).unwrap()),
        environment: vec![("CI".into(), "adapter-fixture".into())].into(),
        home: Some(root.into()),
        self_exe: executable.into(),
    };
    let id = SessionId::generate();
    let writer = Writer::create(
        Arc::new(crate::store::FileSystem),
        Arc::new(Redactor::new()),
        Layout::new(data.join(id.to_string())),
        NewSession {
            id,
            repository: work.to_str().unwrap().into(),
            worktree: work.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    (backend, writer)
}

fn literal_oracles(backend: &Backend, context: &CaptureContext) {
    for (source, words) in [
        (
            r"/bin/printf '%s|' 'a b' 'x|y' ''",
            vec!["/bin/printf", "%s|", "a b", "x|y", ""],
        ),
        (
            r#"/bin/printf '%s|' '$' '{a,b}' "a\q" \{x\}"#,
            vec!["/bin/printf", "%s|", "$", "{a,b}", "a\\q", "{x}"],
        ),
        ("/bin/printf '%s' 界", vec!["/bin/printf", "%s", "界"]),
    ] {
        let input = ScriptInput::parse(source, 5, &Redactor::new()).unwrap();
        assert!(!input.is_text());
        assert_eq!(input.execution_call().argv(), words);
        let prepared = backend
            .prepare_invocation(input.execution_call(), &stop(5))
            .unwrap();
        assert_eq!(prepared.argv(), input.execution_call().argv());
        let expected = oracle(source, &prepared);
        let result = Box::new(prepared)
            .run(context, &stop(5), &mut || {}, &mut |_, _| true)
            .unwrap();
        assert_eq!(result.status, ToolStatus::Ok);
        assert_eq!(
            result.stdout.unwrap().info().inline.text.as_bytes(),
            expected.0
        );
        assert_eq!(
            result.stderr.unwrap().info().inline.text.as_bytes(),
            expected.1
        );
        assert!(result.process.reaped);
        assert_eq!(result.process.ownership, Ownership::Known);
    }
}

fn complex_oracle(backend: &Backend, context: &CaptureContext) {
    let source =
        "/bin/printf '%s' \"$CI\" | /usr/bin/tr a-z A-Z >out; /bin/cat out; /bin/printf err >&2";
    let input = ScriptInput::parse(source, 5, &Redactor::new()).unwrap();
    assert!(input.is_text());
    assert_eq!(input.source(), Some(source));
    assert_eq!(
        input.literal_programs().collect::<Vec<_>>(),
        ["/bin/printf", "/usr/bin/tr", "/bin/cat", "/bin/printf"]
    );
    assert_eq!(input.execution_call().argv(), ["/bin/sh", "-c", source]);
    let prepared = backend
        .prepare_invocation(input.execution_call(), &stop(5))
        .unwrap();
    assert_eq!(prepared.lookup(), "/bin/sh");
    let expected = oracle(source, &prepared);
    let result = Box::new(prepared)
        .run(context, &stop(5), &mut || {}, &mut |_, _| true)
        .unwrap();
    assert_eq!(result.status, ToolStatus::Ok);
    assert_eq!(result.exit, Some(Exit::Code(0)));
    assert_eq!(
        result.stdout.unwrap().info().inline.text.as_bytes(),
        expected.0
    );
    assert_eq!(
        result.stderr.unwrap().info().inline.text.as_bytes(),
        expected.1
    );
    assert_eq!(expected, (b"ADAPTER-FIXTURE".to_vec(), b"err".to_vec()));
    assert!(result.process.reaped);
    assert_eq!(result.process.ownership, Ownership::Known);
}

fn oracle(source: &str, prepared: &Invocation) -> (Vec<u8>, Vec<u8>) {
    let child = Command::new("/bin/sh")
        .args(["-c", source])
        .current_dir(prepared.command.worktree().join("oracle"))
        .env_clear()
        .envs(prepared.environment.variables())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = crate::command::fixture_process::Guard(child);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success(), "reference /bin/sh failed: {status}");
            break;
        }
        assert!(Instant::now() < deadline, "reference /bin/sh deadline");
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    child
        .0
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    child
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_end(&mut stderr)
        .unwrap();
    (stdout, stderr)
}

fn refusals(backend: &Backend) {
    let safe = ScriptInput::parse("/bin/true", 5, &Redactor::new()).unwrap();
    let prepared = backend
        .prepare_invocation(safe.execution_call(), &stop(5))
        .unwrap();
    for (source, possible_outputs) in [
        (
            "/bin/printf '%s' $'a\\nb'",
            [b"$a\\nb".as_slice(), b"a\nb".as_slice()],
        ),
        (
            "/bin/printf '%s' $\"message\"",
            [b"$message".as_slice(), b"message".as_slice()],
        ),
        (
            "/bin/printf '%s|' {a,b}",
            [b"{a,b}|".as_slice(), b"a|b|".as_slice()],
        ),
        (
            "/bin/printf '%s|' {1..3}",
            [b"{1..3}|".as_slice(), b"1|2|3|".as_slice()],
        ),
    ] {
        let observed = oracle(source, &prepared);
        assert!(
            possible_outputs.contains(&observed.0.as_slice()),
            "unexpected /bin/sh dialect: {observed:?}"
        );
        assert_eq!(observed.1, Vec::<u8>::new());
        assert!(matches!(
            ScriptInput::parse(source, 5, &Redactor::new()).err(),
            Some(ScriptInputError::Unsupported(_))
        ));
    }
}

fn stopping(backend: &Backend, context: &CaptureContext) {
    let input = ScriptInput::parse("/bin/sleep 5; /bin/printf never", 1, &Redactor::new()).unwrap();
    let prepared = backend.prepare(input.execution_call(), &stop(5)).unwrap();
    let result = prepared
        .run(context, &stop(5), &mut || {}, &mut |_, _| true)
        .unwrap();
    assert_eq!(result.status, ToolStatus::Timeout);
    assert!(result.process.reaped);
    assert_eq!(result.process.ownership, Ownership::Known);
    assert!(!result.stdout.unwrap().info().inline.text.contains("never"));
    let token = CancellationToken::new();
    let stopped = Stop::new(token.clone(), Instant::now() + Duration::from_secs(8));
    let input = ScriptInput::parse("/bin/sleep 5; /bin/printf never", 5, &Redactor::new()).unwrap();
    let prepared = backend.prepare(input.execution_call(), &stopped).unwrap();
    let mut started = false;
    let result = prepared
        .run(context, &stopped, &mut || {}, &mut |_, _| {
            started = true;
            token.cancel();
            true
        })
        .unwrap();
    assert!(started);
    assert_eq!(result.status, ToolStatus::Cancelled);
    assert!(result.process.reaped);
    assert_eq!(result.process.ownership, Ownership::Known);
    assert!(!result.stdout.unwrap().info().inline.text.contains("never"));
}

fn execution_error(backend: &Backend, context: &CaptureContext) {
    let input = ScriptInput::parse("/bin/printf failed >&2; exit 7", 5, &Redactor::new()).unwrap();
    let prepared = backend.prepare(input.execution_call(), &stop(5)).unwrap();
    let result = prepared
        .run(context, &stop(5), &mut || {}, &mut |_, _| true)
        .unwrap();
    assert_eq!(result.status, ToolStatus::Error);
    assert_eq!(result.exit, Some(Exit::Code(7)));
    assert_eq!(result.stderr.unwrap().info().inline.text, "failed");
    assert!(result.process.reaped);
    assert_eq!(result.process.ownership, Ownership::Known);
}

fn boundary(backend: &Backend, context: &CaptureContext) {
    let prefix = "/bin/printf x;";
    let source = format!("{prefix}{}", " ".repeat(8183 - prefix.len()));
    let input = ScriptInput::parse(&source, 5, &Redactor::new()).unwrap();
    assert_eq!(
        input
            .execution_call()
            .argv()
            .iter()
            .map(String::len)
            .sum::<usize>(),
        8192
    );
    let prepared = backend.prepare(input.execution_call(), &stop(5)).unwrap();
    let result = prepared
        .run(context, &stop(5), &mut || {}, &mut |_, _| true)
        .unwrap();
    assert_eq!(result.status, ToolStatus::Ok);
    assert_eq!(result.stdout.unwrap().info().inline.text, "x");
    assert!(result.process.reaped);
    assert_eq!(
        ScriptInput::parse(&(source + " "), 5, &Redactor::new()).err(),
        Some(ScriptInputError::Bounds)
    );
}

fn assignment_patterns(backend: &Backend) {
    let safe = ScriptInput::parse("/bin/true", 5, &Redactor::new()).unwrap();
    let prepared = backend
        .prepare_invocation(safe.execution_call(), &stop(5))
        .unwrap();
    let directory = prepared.command.worktree().join("oracle");
    for name in ["abcdefghijklmnopA", "abcdefghijklmnopa"] {
        fs::write(directory.join(name), b"").unwrap();
    }
    for suffix in ["", "*", "?", "[ab]", "[", "]"] {
        let assignment = format!("TOKEN='abcd'efghijklmnop{suffix}");
        let value = format!("abcdefghijklmnop{suffix}");
        for (source, observation, expected) in [
            (
                format!("{assignment} /bin/true"),
                format!("{assignment} /usr/bin/printenv TOKEN"),
                format!("{value}\n"),
            ),
            (
                format!("{assignment}; /bin/true"),
                format!("{assignment}; /bin/printf '%s' \"$TOKEN\""),
                value,
            ),
        ] {
            let observed = oracle(&observation, &prepared);
            assert_eq!(observed.0, expected.as_bytes(), "{observation}");
            assert_eq!(observed.1, Vec::<u8>::new());
            assert_eq!(
                ScriptInput::parse(&source, 5, &Redactor::new()).err(),
                Some(ScriptInputError::Credential),
                "{source}"
            );
        }
    }
}

fn assignment_expansions(backend: &Backend) {
    let safe = ScriptInput::parse("/bin/true", 5, &Redactor::new()).unwrap();
    let prepared = backend
        .prepare_invocation(safe.execution_call(), &stop(5))
        .unwrap();
    let home = prepared.environment.variables().get("HOME").unwrap();
    let directory = prepared.command.worktree().join("oracle");
    for name in ["a", "b"] {
        fs::write(directory.join(name), b"").unwrap();
    }
    for (spelling, expected) in [
        ("*", "*".to_owned()),
        ("?", "?".to_owned()),
        ("[ab]", "[ab]".to_owned()),
        ("~", home.clone()),
        (":~", format!(":{home}")),
        ("~:~", format!("{home}:{home}")),
        ("~/*", format!("{home}/*")),
        ("':'~", ":~".to_owned()),
        ("''~", "~".to_owned()),
        ("foo~bar", "foo~bar".to_owned()),
        (r"\~", "~".to_owned()),
    ] {
        let source = format!("X={spelling}; /bin/printf '%s' \"$X\"");
        let observed = oracle(&source, &prepared);
        assert_eq!(observed.0, expected.as_bytes(), "{source}");
        assert_eq!(observed.1, Vec::<u8>::new());
        assert!(ScriptInput::parse(&source, 5, &Redactor::new()).is_ok());
    }
}

fn assignment_punctuation(backend: &Backend) {
    let safe = ScriptInput::parse("/bin/true", 5, &Redactor::new()).unwrap();
    let prepared = backend
        .prepare_invocation(safe.execution_call(), &stop(5))
        .unwrap();
    let directory = prepared.command.worktree().join("oracle");
    for name in ["abcdZefghijklmnop", "abcdaefghijklmnop"] {
        fs::write(directory.join(name), b"").unwrap();
    }
    for (spelling, middle) in [
        ("*", "*"),
        ("?", "?"),
        ("[ab]", "[ab]"),
        (r"\'", "'"),
        (r#"\""#, "\""),
        (r"\\", "\\"),
        (r#"\'\""#, "'\""),
    ] {
        let assignment = format!("TOKEN='abcd'{spelling}efghijklmnop");
        let expected = format!("abcd{middle}efghijklmnop");
        for (source, observation, value) in [
            (
                format!("{assignment} /bin/true"),
                format!("{assignment} /usr/bin/printenv TOKEN"),
                format!("{expected}\n"),
            ),
            (
                format!("{assignment}; /bin/true"),
                format!("{assignment}; /bin/printf '%s' \"$TOKEN\""),
                expected,
            ),
        ] {
            let observed = oracle(&observation, &prepared);
            assert_eq!(observed.0, value.as_bytes(), "{observation}");
            assert_eq!(observed.1, Vec::<u8>::new());
            assert_eq!(
                ScriptInput::parse(&source, 5, &Redactor::new()).err(),
                Some(ScriptInputError::Credential),
                "{source}"
            );
        }
    }
}

fn quoted_tilde_prefixes(backend: &Backend) {
    let safe = ScriptInput::parse("/bin/true", 5, &Redactor::new()).unwrap();
    let prepared = backend
        .prepare_invocation(safe.execution_call(), &stop(5))
        .unwrap();
    for (spelling, expected) in [
        ("~'abcd'efghijklmnop", "~abcdefghijklmnop"),
        ("~\"abcd\"efghijklmnop", "~abcdefghijklmnop"),
        (":~'abcd'efghijklmnop", ":~abcdefghijklmnop"),
        ("~''/abcdefghijklmnop", "~/abcdefghijklmnop"),
        (":~''/abcdefghijklmnop", ":~/abcdefghijklmnop"),
    ] {
        let mut redactor = Redactor::new();
        redactor.add_known_value(expected).unwrap();
        for (source, observation, value) in [
            (
                format!("LABEL={spelling} /bin/true"),
                format!("LABEL={spelling} /usr/bin/printenv LABEL"),
                format!("{expected}\n"),
            ),
            (
                format!("LABEL={spelling}; /bin/true"),
                format!("LABEL={spelling}; /bin/printf '%s' \"$LABEL\""),
                expected.to_owned(),
            ),
        ] {
            let observed = oracle(&observation, &prepared);
            assert_eq!(observed.0, value.as_bytes(), "{observation}");
            assert_eq!(observed.1, Vec::<u8>::new());
            assert_eq!(
                ScriptInput::parse(&source, 5, &redactor).err(),
                Some(ScriptInputError::Credential),
                "{source}"
            );
        }
    }
}
