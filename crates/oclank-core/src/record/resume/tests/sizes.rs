//! Records resume writes stay inside the line bound, whatever the session
//! it reads holds.

use super::*;

/// An input whose attachments all name payloads that are gone.
fn input_with_missing_attachments(builder: &mut Builder, count: usize) -> Seq {
    let seq = builder.writer.next_seq();
    let attachments = (0..count)
        .map(|n| Attachment {
            path: format!("f{n}"),
            kind: AttachmentKind::File,
            body: AttachmentBody::Payload(PayloadRef {
                payload: PayloadKey::of_field(seq, &format!("attachment-{n}")).unwrap(),
                bytes: 1,
                hash: hash(),
            }),
            hash: hash(),
        })
        .collect();
    builder.append(RecordBody::UserInput(UserInput {
        text: "look".to_owned(),
        attachments,
        images: Vec::new(),
        source: InputSource::Tui,
        state: InputState::Immediate,
    }))
}

#[test]
fn lists_too_long_for_one_record_are_cut_and_counted_and_resume_still_succeeds() {
    let mut builder = Builder::new(PermissionMode::Ask);
    let inputs: Vec<Seq> = (0..20)
        .map(|_| input_with_missing_attachments(&mut builder, 1000))
        .collect();
    builder.append(RecordBody::TurnStarted(TurnStarted {
        turn: 1,
        inputs,
        policy: Seq(2),
        bindings: Seq(2),
        depth: 0,
        context: ContextSummary {
            prefix_hash: hash(),
            estimated_tokens: 0,
        },
    }));
    let queued = 15_000;
    for _ in 0..queued {
        builder.input("later", InputState::Queued);
    }
    let fs = builder.crash();
    for _ in 0..2 {
        let resumed = resume_fs(&fs);
        assert_eq!(resumed.replay.payloads_missing.len(), 20_000);
        assert_eq!(resumed.replay.queued_inputs.len(), queued);
        drop(resumed);
        let records = records_of(&fs);
        let Some(RecordBody::Resumed(record)) = records.last().map(|r| &r.body) else {
            panic!("resume ends with its record");
        };
        let omitted = record.omitted.expect("the lists were cut");
        assert_eq!(
            record.payloads_missing.len() as u64 + omitted.payloads_missing,
            20_000
        );
        assert_eq!(
            record.queued_inputs.len() as u64 + omitted.queued_inputs,
            queued as u64
        );
        assert_eq!(omitted.reconcile, 0);
        assert!(omitted.payloads_missing > 0 && omitted.queued_inputs > 0);
        assert_eq!(record.queued_inputs[0], resumed_first_queued(&records));
    }
}

fn resumed_first_queued(records: &[Record]) -> Seq {
    records
        .iter()
        .find(|record| {
            matches!(&record.body, RecordBody::UserInput(input) if input.state == InputState::Queued)
        })
        .unwrap()
        .seq
}

/// A tool use near the line bound whose arguments repeat `word`.
fn near_bound_tool_use(redactor: Redactor, word: &str) -> (SimFs, Seq) {
    let mut builder = Builder::new(PermissionMode::Ask);
    let request = builder.reserve(Purpose::Turn, "0.1");
    let fs = builder.crash();
    drop(resume_fs(&fs));
    let mut writer = open(Arc::new(fs.clone()), Arc::new(redactor), layout())
        .unwrap()
        .writer;
    let args = json!({"x": word.repeat(200)});
    let output = writer
        .append(RecordBody::ModelOutput(ModelOutput {
            op: request,
            attempt: 1,
            content: vec![StoredBlock::ToolUse {
                id: "i".repeat(259_700),
                name: "shell".to_owned(),
                disposition: Disposition::Executable,
                args: Spill::Inline(serde_json::from_value(args).unwrap()),
                display: None,
            }],
            partial: false,
            truncated_output: false,
        }))
        .unwrap()
        .seq;
    writer.sync_pending().unwrap();
    (fs, output)
}

#[test]
fn a_call_for_a_tool_use_near_the_bound_fits_even_after_a_secret_becomes_known() {
    let word = "abcdefgh";
    let (fs, output) = near_bound_tool_use(Redactor::new(), word);
    let mut knowing = Redactor::new();
    knowing.add_known_value(word).unwrap();
    let effects: Arc<dyn Effects> = Arc::new(fs.clone());
    let knowing = Arc::new(knowing);
    let from = last_seq(&fs);
    for _ in 0..2 {
        let resumed = resume(
            &effects,
            Arc::clone(&knowing),
            &layout(),
            &Found,
            &Rules::default(),
        )
        .unwrap();
        every_tool_use_is_answered(&resumed.replay);
    }
    let calls: Vec<_> = written_after(&fs, from)
        .into_iter()
        .filter_map(|body| match body {
            RecordBody::ToolCall(call) => Some(call),
            _ => None,
        })
        .collect();
    let [call] = &calls[..] else {
        panic!("one call, written once, got {}", calls.len());
    };
    assert_eq!(call.call_id.len(), 259_700);
    assert_eq!(call.origin, Origin::Model { output, index: 0 });
    assert_eq!(call.args_display, "");
}
