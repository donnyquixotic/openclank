use super::*;

fn texts(parts: &[Part]) -> Vec<String> {
    parts.iter().map(|part| join(part.words())).collect()
}

fn read(text: &str) -> CommandLine {
    CommandLine::parse(text).unwrap_or_else(|| panic!("unreadable: {text:?}"))
}

#[test]
fn operators_split_the_command_into_parts() {
    let line = read("cargo build && cargo test || echo failed; ls | wc -l |& cat & date\npwd");
    assert_eq!(
        texts(line.parts()),
        [
            "cargo build",
            "cargo test",
            "echo failed",
            "ls",
            "wc -l",
            "cat",
            "date",
            "pwd"
        ]
    );
    assert!(!line.compound());
}

#[test]
fn quotes_and_escapes_are_removed_and_keep_operators_inside_one_word() {
    let line = read(r#"git commit -m "fix: a; b && c" 'it''s' \; a\ b"#);
    let words: Vec<&str> = line.parts()[0].words().iter().map(Word::text).collect();
    assert_eq!(
        words,
        ["git", "commit", "-m", "fix: a; b && c", "its", ";", "a b"]
    );
    assert_eq!(line.parts().len(), 1);
}

#[test]
fn expansions_are_kept_as_written_and_marked() {
    let line = read(r#"echo $HOME "${PATH}" '$literal' ~/x a~ "$((1 + 2))""#);
    let words: Vec<(&str, bool)> = line.parts()[0]
        .words()
        .iter()
        .map(|word| (word.text(), word.expanded()))
        .collect();
    assert_eq!(
        words,
        [
            ("echo", false),
            ("$HOME", true),
            ("${PATH}", true),
            ("$literal", false),
            ("~/x", true),
            ("a~", false),
            ("$((1 + 2))", true),
        ]
    );
    assert!(!line.compound());
}

#[test]
fn substitutions_nest_their_commands_and_make_the_line_compound() {
    for text in [
        "echo $(rm -rf /tmp/x)",
        "echo \"$(rm -rf /tmp/x)\"",
        "echo `rm -rf /tmp/x`",
        "diff <(rm -rf /tmp/x) b",
        "x=$(rm -rf /tmp/x)",
    ] {
        let line = read(text);
        assert!(line.compound(), "{text}");
        assert_eq!(texts(line.nested()), ["rm -rf /tmp/x"], "{text}");
    }
}

#[test]
fn subshells_and_control_flow_bodies_nest_their_commands() {
    let line = read("(cd x && make) && if test -f a; then rm a; else touch a; fi");
    assert!(line.compound());
    assert_eq!(line.parts(), []);
    assert_eq!(
        texts(line.nested()),
        ["cd x", "make", "test -f a", "rm a", "touch a"]
    );
    let line = read("for f in a b; do cat \"$f\"; done; while true; do sleep 1; done; { ls; }");
    assert_eq!(texts(line.nested()), ["cat '$f'", "true", "sleep 1", "ls"]);
}

#[test]
fn descriptor_and_dev_null_redirects_do_not_count() {
    for text in [
        "cargo test 2>&1",
        "make >/dev/null 2>&1",
        "make &> /dev/null",
        "cmd 1>&2",
        "cmd <&-",
    ] {
        let line = read(text);
        assert!(!line.compound(), "{text}");
        assert_eq!(line.parts().len(), 1, "{text}");
    }
    assert_eq!(
        texts(read("cargo test 2>&1 | tail").parts()),
        ["cargo test", "tail"]
    );
}

#[test]
fn file_redirects_and_here_documents_make_the_line_compound() {
    for text in [
        "echo hi > out.txt",
        "cat < input",
        "make 2>> log",
        "cmd &> all.log",
        "cat <<< 'text'",
    ] {
        assert!(read(text).compound(), "{text}");
    }
    let line = read("cat <<EOF\nrm -rf /\n$HOME\nEOF\necho done");
    assert!(line.compound());
    assert_eq!(texts(line.parts()), ["cat", "echo done"]);
    let quoted = read("cat <<-'EOF'\n\t$(not run)\n\tEOF");
    assert_eq!(texts(quoted.parts()), ["cat"]);
}

#[test]
fn wrappers_and_assignments_are_set_aside() {
    let line = read("RUST_LOG=debug A+=1 timeout -s KILL 30 nice -n 5 nohup cargo test");
    let part = &line.parts()[0];
    assert_eq!(part.assignments(), ["RUST_LOG", "A"]);
    assert_eq!(part.written(), "cargo test");
    assert_eq!(read("time -p stdbuf -oL make").parts()[0].written(), "make");
    assert_eq!(read("timeout 5").parts()[0].written(), "timeout 5");
    assert_eq!(read("timeout $T make").parts()[0].program(), "timeout");
    let alone = read("PATH=. ; ls");
    assert_eq!(alone.parts()[0].assignments(), ["PATH"]);
    assert_eq!(alone.parts()[0].words(), []);
    assert_eq!(read("\"A\"=1 make").parts()[0].program(), "A=1");
    assert_eq!(
        read("! git diff --quiet").parts()[0].written(),
        "git diff --quiet"
    );
}

#[test]
fn comments_and_continued_lines_are_read_as_a_shell_reads_them() {
    let line = read("cargo \\\n  test # rm -rf /\n");
    assert_eq!(texts(line.parts()), ["cargo test"]);
    assert_eq!(read("echo a#b").parts()[0].written(), "echo a#b");
}

#[test]
fn syntax_this_reader_does_not_follow_is_unreadable() {
    for text in [
        "echo 'open",
        "echo \"open",
        "(echo",
        "echo )",
        "case $x in a) ls;; esac",
        "f() { ls; }",
        "function f { ls; }",
        "[[ -f a && -f b ]]",
        "if true; then ls",
        "fi",
        "for ((i = 0; i < 3; i++)); do ls; done",
        "echo ${x:-$(rm -rf /)}",
        "cat <<EOF\nno end",
        "cat <<EOF\n$(rm -rf /)\nEOF",
        "echo >",
        "cat $'\\x2eenv'",
    ] {
        assert_eq!(CommandLine::parse(text), None, "{text}");
    }
}

#[test]
fn deep_nesting_is_unreadable() {
    let deep = format!(
        "{}ls{}",
        "$(echo ".repeat(MAX_DEPTH + 1),
        ")".repeat(MAX_DEPTH + 1)
    );
    assert_eq!(CommandLine::parse(&deep), None);
    let shallow = format!(
        "{}ls{}",
        "$(echo ".repeat(MAX_DEPTH - 1),
        ")".repeat(MAX_DEPTH - 1)
    );
    assert!(CommandLine::parse(&shallow).is_some());
}

#[test]
fn rule_text_is_plain_words_and_reads_back_quoted() {
    let read = words("bash -c 'make all'").unwrap();
    assert_eq!(join(&read), "bash -c 'make all'");
    assert_eq!(words("make CFLAGS=-O2").unwrap().len(), 2);
    for invalid in ["", "a && b", "a > out", "A=1 make", "echo $(x)", "(ls)"] {
        assert!(
            words(invalid).is_none_or(|words| words.is_empty()),
            "{invalid}"
        );
    }
    assert_eq!(quote("it's"), r"'it'\''s'");
}
