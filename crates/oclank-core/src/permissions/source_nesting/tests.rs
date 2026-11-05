use super::*;
use std::error::Error;

fn nested(inline: usize, dotted: usize) -> String {
    format!(
        "{}0{}",
        format!("{{{}a=", "a.".repeat(dotted)).repeat(inline),
        "}".repeat(inline)
    )
}

#[test]
fn source_nesting_preflight_checks_raw_bytes_before_tokenization() {
    let boundary = format!("#{}", "a".repeat(MAX_POLICY_SOURCE_BYTES - 1));
    assert!(check_source_nesting(&boundary).is_ok());
    assert_eq!(
        check_source_nesting(&(boundary + "a")),
        Err(SourceNestingError::TooLarge)
    );
    let multibyte = format!("#{}", "é".repeat(MAX_POLICY_SOURCE_BYTES / 2));
    assert_eq!(
        check_source_nesting(&multibyte),
        Err(SourceNestingError::TooLarge)
    );
}

#[test]
fn source_nesting_preflight_accumulates_keys_inline_tables_and_array_elements() {
    assert!(check_source_nesting(&format!("x={}", nested(79, 0))).is_ok());
    assert!(check_source_nesting(&format!("x={}", nested(80, 0))).is_err());
    assert!(check_source_nesting(&format!("x={}0{}", "[".repeat(79), "]".repeat(79))).is_ok());
    assert!(check_source_nesting(&format!("x={}0{}", "[".repeat(80), "]".repeat(80))).is_err());
    assert!(check_source_nesting(&format!("x={}", nested(8, 8))).is_ok());
    assert!(check_source_nesting(&format!("x={}", nested(9, 8))).is_err());
    let mixed = format!("x={}{}{}", "[".repeat(40), nested(5, 8), "]".repeat(40));
    assert!(check_source_nesting(&mixed).is_err());
}

#[test]
fn source_nesting_preflight_charges_absolute_headers_for_possible_array_ancestors() {
    let path = format!("{}a", "a.".repeat(39));
    assert!(check_source_nesting(&format!("{path}=0")).is_ok());
    assert!(check_source_nesting(&format!("{path}.a=0")).is_err());
    assert!(check_source_nesting(&format!("{path}={}", nested(1, 0))).is_ok());
    assert!(check_source_nesting(&format!("{path}={}", nested(2, 0))).is_err());
    for header in [format!("[{path}]"), format!("[[{path}]]")] {
        assert!(check_source_nesting(&header).is_ok());
        assert!(check_source_nesting(&(header + "\nx=0")).is_err());
    }
    assert!(check_source_nesting(&format!("[{path}.a]")).is_err());
    assert!(check_source_nesting(&format!("[{path}.a]\nx=0")).is_err());
    let first = format!("[{}a]\nx={}", "a.".repeat(35), nested(5, 0));
    assert!(check_source_nesting(&(first + "\n[new]\nx=0")).is_ok());
    let inherited = "[[a]]\n[[a.b]]\n[a.b.c]\nx={q=0}";
    assert!(check_source_nesting(inherited).is_ok());
    let ancestors = "[[a.b]]\n[[a.b.c]]\n[[a.b.c.d]]\n[a]\nb.c.d.e.f=";
    assert!(check_source_nesting(&format!("{ancestors}{}", nested(69, 0))).is_ok());
    for depth in [70, 72] {
        assert!(check_source_nesting(&format!("{ancestors}{}", nested(depth, 0))).is_err());
    }
}

#[test]
fn source_nesting_preflight_resets_sibling_and_completed_container_state() {
    let mut text = String::new();
    for index in 0..1_000 {
        use std::fmt::Write as _;
        writeln!(text, "k{index}={}", nested(6, 8)).unwrap();
    }
    assert!(check_source_nesting(&text).is_ok());
    let array = format!("x=[{}, {}, 0]", nested(6, 8), nested(6, 8));
    assert!(check_source_nesting(&array).is_ok());
    let siblings = format!("x={{left={},right={},last=0}}", nested(6, 8), nested(6, 8));
    assert!(check_source_nesting(&siblings).is_ok());
    let too_deep = format!("x={{left={},right={}}}", nested(70, 0), nested(79, 0));
    assert!(check_source_nesting(&too_deep).is_err());
    let too_deep = format!("x=[{},{}]", nested(70, 0), nested(79, 0));
    assert!(check_source_nesting(&too_deep).is_err());
}

#[test]
fn source_nesting_preflight_treats_strings_and_comments_as_opaque_parser_tokens() {
    let many_dots = "a.".repeat(100);
    let text = format!(
        "[\"{many_dots}\"]\n\"{many_dots}\"='{{{{[[[[....' # ]]].a.a.a\nx=\"\"\"\n{{{{[[[...\n\"\"\"\n"
    );
    assert!(check_source_nesting(&text).is_ok());
    assert!(check_source_nesting("'a.b'.\"c.d\"={\"a.b\"=[{x=0},1]}\n").is_ok());
    assert!(check_source_nesting("\"a\\u002Eb\"={\"x\\u002Ey\"=1}").is_ok());
}

#[test]
fn source_nesting_preflight_errors_retain_only_safe_numeric_offsets() {
    for text in ["private-canary=[,]", "private-canary=[", "[private-canary"] {
        let error = check_source_nesting(text).expect_err(text);
        assert!(matches!(error, SourceNestingError::Syntax { .. }));
        assert!(!format!("{error:?} {error}").contains("private-canary"));
        assert!(error.source().is_none());
    }
    let failure = Cell::new(Some(SourceNestingError::Syntax { offset: Some(0) }));
    let mut state = Preflight::new(&failure);
    let span = Source::new("x={}").lex().into_vec()[0].span();
    assert!(!state.inline_table_open(span, &mut ()));
    assert!(!state.array_open(span, &mut ()));
    state.std_table_open(span, &mut ());
    state.simple_key(span, None, &mut ());
    state.inline_table_close(span, &mut ());
    assert_eq!(state.count, 0);
    assert_eq!(state.keys, 0);
    assert_eq!(state.failure, None);
}

#[test]
fn source_nesting_preflight_handles_adversarial_input_in_a_subprocess() {
    const CHILD: &str = "OPENCLANK_NESTING_FIXTURE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        for root in ["deny", "ignored", "protected_paths"] {
            let text = format!("version=1\n{root}={}", nested(80, 79));
            for suffix in ["", "\nmalformed=[", "}", "\n[duplicate"] {
                let error = check_source_nesting(&(text.clone() + suffix)).unwrap_err();
                assert!(matches!(error, SourceNestingError::Syntax { .. }));
            }
        }
        let inherited = format!(
            "[[a.b]]\n[[a.b.c]]\n[[a.b.c.d]]\n[a]\nb.c.d.e.f={}",
            nested(72, 0)
        );
        for suffix in ["", "\n[[a.b]]", "\nmalformed=["] {
            assert!(check_source_nesting(&(inherited.clone() + suffix)).is_err());
        }
        return;
    }
    let output = crate::permissions::test_process::output_before(
        std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "permissions::source_nesting::tests::source_nesting_preflight_handles_adversarial_input_in_a_subprocess", "--nocapture"])
        .env(CHILD, "1"),
        std::time::Duration::from_secs(10),
    ).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}
