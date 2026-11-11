//! What the writer does to a record's contents: spilling and redaction.

use serde_json::{Value, json};

use super::*;

#[test]
fn a_field_spills_past_the_inline_bound_and_not_at_it() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let content = vec![
        text_block(MAX_INLINE_BYTES),
        text_block(MAX_INLINE_BYTES + 1),
    ];
    writer.append(model_output(content)).unwrap();
    let output = only_output(last_record(&fs, 1));
    assert!(matches!(
        output.content[0],
        StoredBlock::Text {
            text: Spill::Inline(_)
        }
    ));
    let StoredBlock::Text {
        text: Spill::Spilled(reference),
    } = &output.content[1]
    else {
        panic!("not spilled");
    };
    assert_eq!(reference.payload.as_str(), "2-block-1");
    let bytes = &fs.snapshot()[&layout().payload(&reference.payload)];
    assert_eq!(bytes.len(), MAX_INLINE_BYTES + 1);
    assert_eq!(reference.bytes, bytes.len() as u64);
    assert_eq!(reference.hash, ContentHash::of(bytes));
}

#[test]
fn a_record_of_many_large_blocks_spills_the_largest_until_it_fits() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let mut content: Vec<StoredBlock> = (0..32)
        .map(|n| call(json!({"text": "x".repeat(60_000 + n)})))
        .collect();
    for _ in 0..3 {
        content.push(StoredBlock::Opaque {
            protocol: Protocol::AnthropicMessages,
            payload: Spill::Inline(json!({"signature": "y".repeat(MAX_INLINE_BYTES)})),
        });
    }
    let line = writer.append(model_output(content)).unwrap().line;
    assert!(line.len() < MAX_LINE_BYTES);
    assert!(writer.damage().is_none());
    let output = only_output(last_record(&fs, 1));
    let spilled = output
        .content
        .iter()
        .filter(|block| {
            matches!(
                block,
                StoredBlock::ToolUse {
                    args: Spill::Spilled(_),
                    ..
                } | StoredBlock::Opaque {
                    payload: Spill::Spilled(_),
                    ..
                }
            )
        })
        .count();
    assert!(spilled > 25, "only {spilled} spilled");
    assert!(
        matches!(
            &output.content[0],
            StoredBlock::ToolUse {
                args: Spill::Inline(_),
                ..
            }
        ),
        "the smallest stays inline"
    );
}

#[test]
fn arguments_shaped_like_a_reference_are_spilled_and_stay_arguments() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let forged = json!({"payload": "1-args", "bytes": 3, "hash": "c".repeat(64)});
    writer.append(intent(forged.clone(), "/work/proj")).unwrap();
    let RecordBody::ToolIntent(stored) = last_record(&fs, 1).body else {
        panic!("not an intent");
    };
    let Spill::Spilled(reference) = stored.args else {
        panic!("not spilled");
    };
    assert_eq!(reference.payload.as_str(), "2-args");
    let bytes = &fs.snapshot()[&layout().payload(&reference.payload)];
    assert_eq!(serde_json::from_slice::<Value>(bytes).unwrap(), forged);
}

#[test]
fn arguments_nested_past_the_parser_limit_are_spilled_so_the_line_reads_back() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let text = format!("{}1{}", "{\"a\":".repeat(127), "}".repeat(127));
    let nested: Value = serde_json::from_str(&text).unwrap();
    writer.append(intent(nested, "/work/proj")).unwrap();
    assert!(writer.damage().is_none());
    let RecordBody::ToolIntent(stored) = last_record(&fs, 1).body else {
        panic!("not an intent");
    };
    assert!(matches!(stored.args, Spill::Spilled(_)));
}

#[test]
fn a_record_that_cannot_fit_damages_the_writer_and_writes_nothing() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let bytes = file(&fs, 1);
    let error = writer
        .append(title(&"x".repeat(MAX_LINE_BYTES)))
        .unwrap_err();
    assert!(matches!(error, WriteError::Damaged(_)));
    assert_eq!(file(&fs, 1), bytes);
}

#[test]
fn a_payload_is_durable_before_its_record_at_every_stop() {
    at_every_stop(
        |fs| {
            if let Ok(mut writer) = try_create(fs) {
                let _ = writer.append(model_output(vec![text_block(MAX_INLINE_BYTES + 1)]));
            }
        },
        |crashed| {
            let files = crashed.snapshot();
            let Some(bytes) = files.get(&layout().segment(1)) else {
                return;
            };
            let text = std::str::from_utf8(bytes).unwrap();
            for line in text.lines() {
                let record: Record = serde_json::from_str(line).unwrap();
                let RecordBody::ModelOutput(output) = record.body else {
                    continue;
                };
                let StoredBlock::Text {
                    text: Spill::Spilled(reference),
                } = &output.content[0]
                else {
                    panic!("not spilled");
                };
                let payload = &files[&layout().payload(&reference.payload)];
                assert_eq!(payload.len(), MAX_INLINE_BYTES + 1);
            }
        },
    );
}

#[test]
fn a_published_payload_is_durable_before_the_call_returns() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let key = PayloadKey::of_field(writer.next_seq(), "image-0").unwrap();
    let reference = writer.publish_payload(key, b"bytes").unwrap();
    assert_eq!(reference.bytes, 5);
    let files = fs.crash(0).snapshot();
    assert_eq!(files[&layout().payload(&reference.payload)], b"bytes");
}

#[test]
fn publishing_a_key_twice_never_changes_the_payload() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let key = PayloadKey::of_field(Seq(5), "image-0").unwrap();
    let first = writer.publish_payload(key.clone(), b"bytes").unwrap();
    let again = writer.publish_payload(key.clone(), b"bytes").unwrap();
    assert_eq!(first, again, "the same bytes are already published");
    assert!(writer.damage().is_none());

    assert!(matches!(
        writer.publish_payload(key.clone(), b"other"),
        Err(WriteError::Damaged(_))
    ));
    assert_eq!(fs.snapshot()[&layout().payload(&key)], b"bytes");
}

#[test]
fn a_payload_that_came_up_short_is_never_referenced() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let bytes = file(&fs, 1);
    fs.shorten_next_write(3);
    let error = writer
        .append(model_output(vec![text_block(MAX_INLINE_BYTES + 1)]))
        .unwrap_err();
    assert!(matches!(error, WriteError::Damaged(_)));
    assert_eq!(file(&fs, 1), bytes, "no record names the short payload");

    let fs = new_fs();
    let mut writer = create(&fs);
    let key = PayloadKey::of_field(Seq(5), "image-0").unwrap();
    fs.shorten_next_write(3);
    assert!(writer.publish_payload(key, b"bytes").is_err());
    assert!(writer.damage().is_some());
}

#[test]
fn a_payload_key_cannot_be_built_from_a_field_that_leaves_the_directory() {
    assert!(PayloadKey::of_field(Seq(5), "block-3").is_ok());
    for field in ["", "../x", "a/b", "BLOCK", "block.tmp"] {
        assert!(PayloadKey::of_field(Seq(5), field).is_err(), "{field}");
    }
}

#[test]
fn a_known_value_reaches_no_file_in_a_field_or_a_payload() {
    let fs = new_fs();
    let mut writer = create(&fs);
    writer.append(title(&format!("about {KNOWN}"))).unwrap();
    assert!(last_record(&fs, 1).redacted);
    let long = format!("{KNOWN} {}", "x".repeat(MAX_INLINE_BYTES));
    writer
        .append(model_output(vec![StoredBlock::Text {
            text: Spill::Inline(long),
        }]))
        .unwrap();
    assert!(last_record(&fs, 1).redacted);
    for (path, bytes) in fs.snapshot() {
        let found = bytes.windows(KNOWN.len()).any(|w| w == KNOWN.as_bytes());
        assert!(!found, "{}", path.display());
    }
}

#[test]
fn every_diagnostic_string_is_redacted_and_flagged() {
    let canary = format!("failed near {KNOWN}");
    let bodies = [
        RecordBody::Policy(Policy {
            mode: PermissionMode::Ask,
            lowered_from: None,
            rules: Vec::new(),
            deny_rules: Vec::new(),
            protected_paths: Vec::new(),
            secret_exclusions: None,
            sandbox: SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: Some(canary.clone()),
            },
            no_sandbox_flag: false,
            source: ConfigSource::Initial,
            from_answer: None,
            declined: None,
        }),
        RecordBody::UndoOutcome(UndoOutcome {
            op: Seq(2),
            status: UndoStatus::Partial,
            restored: Vec::new(),
            deleted: Vec::new(),
            refused: vec![RefusedPath {
                path: "src/lib.rs".to_owned(),
                reason: canary.clone(),
            }],
        }),
        RecordBody::Repair(Repair {
            dropped_bytes: 1,
            dropped_prefix: canary.clone(),
        }),
        RecordBody::Error(EngineError {
            class: canary.clone(),
            message: canary,
            op: None,
        }),
    ];
    for body in bodies {
        let fs = new_fs();
        let mut writer = create(&fs);
        let line = writer.append(body).unwrap().line;
        assert!(!line.contains(KNOWN), "{line}");
        assert!(last_record(&fs, 1).redacted, "{line}");
    }
}

#[test]
fn clean_text_is_written_as_given_without_the_flag() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let line = writer.append(title("clean")).unwrap().line;
    assert!(line.contains("\"text\":\"clean\""));
    assert!(!line.contains("redacted"));
}

#[test]
fn a_credential_in_executable_text_is_refused_and_nothing_changes() {
    let credential = format!("run {KNOWN}");
    let rule = Rule(serde_json::from_value(json!({"executable": credential})).unwrap());
    let refused = [
        intent(json!({"command": credential}), "/work/proj"),
        intent(json!({"nested": [{"deep": credential}]}), "/work/proj"),
        intent(json!({credential.clone(): 1}), "/work/proj"),
        intent(json!({"password": "qwertyuiopasdfgh1234"}), "/work/proj"),
        intent(
            json!({"nested": {"token": "qwertyuiopasdfgh1234"}}),
            "/work/proj",
        ),
        intent(
            json!({"line": "password = 'qwertyuiopasdfgh1234'"}),
            "/work/proj",
        ),
        intent(
            json!({"line": "password = \"qwertyuiopasdfgh1234\""}),
            "/work/proj",
        ),
        intent(json!({}), &credential),
        RecordBody::Policy(Policy {
            mode: PermissionMode::Ask,
            lowered_from: None,
            rules: vec![rule],
            deny_rules: Vec::new(),
            protected_paths: Vec::new(),
            secret_exclusions: None,
            sandbox: SandboxState {
                available: false,
                kind: SandboxKind::None,
                reason: None,
            },
            no_sandbox_flag: false,
            source: ConfigSource::Initial,
            from_answer: None,
            declined: None,
        }),
        model_output(vec![call(json!({"command": credential}))]),
        model_output(vec![call(json!({"api_key": "qwertyuiopasdfgh1234"}))]),
        model_output(vec![StoredBlock::Opaque {
            protocol: Protocol::AnthropicMessages,
            payload: Spill::Inline(json!({"state": credential})),
        }]),
    ];
    for body in refused {
        let fs = new_fs();
        let mut writer = create(&fs);
        let bytes = file(&fs, 1);
        assert!(matches!(
            writer.append(body),
            Err(WriteError::CredentialInExecutable)
        ));
        assert_eq!(file(&fs, 1), bytes);
        assert!(writer.damage().is_none());
        assert_eq!(writer.next_seq(), Seq(2));
        writer.append(title("still fine")).unwrap();
    }
}

#[test]
fn executable_text_is_recorded_verbatim() {
    let fs = new_fs();
    let mut writer = create(&fs);
    let args = json!({"command": "cargo test --all"});
    writer.append(intent(args.clone(), "/work/proj")).unwrap();
    let RecordBody::ToolIntent(stored) = last_record(&fs, 1).body else {
        panic!("not an intent");
    };
    let Spill::Inline(stored) = stored.args else {
        panic!("spilled");
    };
    assert_eq!(Value::Object(stored), args);
}
