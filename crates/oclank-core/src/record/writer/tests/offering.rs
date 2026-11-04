//! New names refuse credentials; historical names survive newly learned keys.

use super::*;

fn started(names: &[&str]) -> RecordBody {
    RecordBody::TurnStarted(TurnStarted {
        turn: 1,
        inputs: Vec::new(),
        tools: Some(
            OfferedTools::new(names.iter().map(|name| (*name).to_owned()).collect()).unwrap(),
        ),
        policy: Seq(1),
        bindings: Seq(1),
        depth: 0,
        context: ContextSummary {
            prefix_hash: ContentHash::of(b"prefix"),
            estimated_tokens: 0,
        },
    })
}

#[test]
fn live_names_refuse_credentials_before_io_without_damaging_writer() {
    for name in [KNOWN, "api_key=qwertyuiopasdfgh1234"] {
        let fs = new_fs();
        let mut writer = create(&fs);
        let before = fs.snapshot();
        let steps = fs.steps();
        let next = writer.next_seq();
        assert!(matches!(
            writer.append(started(&[name])),
            Err(WriteError::CredentialInExecutable)
        ));
        assert_eq!(fs.snapshot(), before);
        assert_eq!(fs.steps(), steps);
        assert_eq!(writer.next_seq(), next);
        assert!(writer.damage().is_none());
        writer.append(started(&[])).unwrap();
    }
}

#[test]
fn names_are_verbatim_in_records_and_headless_lines_and_survive_new_keys() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let names = ["Read", "future-key-123456", "read_output"];
    let appended = writer.append(started(&names)).unwrap();
    let expected: Value = serde_json::from_str(&appended.line).unwrap();
    assert_eq!(expected["tools"], json!(names));
    let stored = String::from_utf8(fs.snapshot()[&layout().segment(1)].clone()).unwrap();
    assert_eq!(stored.lines().last().unwrap(), appended.line);
    assert_eq!(last_record(&fs, 1), appended.record);
    drop(writer);
    let mut current = Redactor::new();
    current.add_known_spelling(names[1]).unwrap();
    let mut opened = open(Arc::new(fs), Arc::new(current), layout()).unwrap();
    assert!(opened.records.contains(&appended.record));
    assert!(matches!(
        opened.writer.append(started(&names)),
        Err(WriteError::CredentialInExecutable)
    ));
    assert!(opened.writer.damage().is_none());
}
