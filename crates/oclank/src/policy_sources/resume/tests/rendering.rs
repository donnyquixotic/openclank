use super::*;

fn render(recovered: &Recovered, entry: &ReconcileEntry, redactor: &Redactor) -> String {
    let mut output = Vec::new();
    crate::recovery::render::present(recovered.recovery(), entry, redactor, &mut output).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn uncertain_effect_renders_argv_cwd_and_its_recorded_process_group() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.uncertain_args(serde_json::from_value(json!({"argv":["printf","a b"]})).unwrap());
    let mut recovered = f.recover(|_| panic!("no loss"));
    let entry = recovered.recovery().reconcile[0].clone();
    recovered
        .session
        .append(RecordBody::ProcessStarted(ProcessStarted {
            op: entry.op.unwrap(),
            supervisor: ProcessIdentity {
                pid: 40,
                start_time: 7,
                boot_id: "boot".into(),
            },
            pgid: 41,
        }))
        .unwrap();
    assert_eq!(
        render(&recovered, &entry, &f.redactor),
        format!(
            "Interrupted, not rerun: shell: \"printf\" \"a b\"\nin: {}\nProcess group 41 was started. OpenClank cannot check or stop it in this build.\nDid it take effect? done, failed or quit\n",
            f.work.display()
        )
    );
}

#[test]
fn ownership_uses_a_group_in_the_outcome_without_requiring_process_started() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.ownership();
    let recovered = f.recover(|_| panic!("no loss"));
    let entry = &recovered.recovery().reconcile[0];
    assert_eq!(
        render(&recovered, entry, &f.redactor),
        "May still be running: shell: \"sleep\" \"100\"\nProcess group 77.\nOpenClank cannot check or stop it in this build.\nacknowledge or quit\n"
    );
}

#[test]
fn undo_and_unreadable_entries_display_their_kind_and_action() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    let recovered = f.recover(|_| panic!("no loss"));
    let id = recovered.recovery().writer().session();
    for (kind, op, prompt, operation) in [
        (ReconcileKind::Undo, Some(Seq(7)), "abandon", "7"),
        (ReconcileKind::Unreadable, None, "acknowledge", "unknown"),
    ] {
        let entry = ReconcileEntry {
            session: id,
            op,
            kind,
        };
        assert_eq!(
            render(&recovered, &entry, &f.redactor),
            format!("{kind:?}: session {id}, operation {operation}.\n{prompt} or quit\n")
        );
    }
}

#[test]
fn raw_credentials_are_withheld_before_quoting_and_controls_are_escaped() {
    let mut f = Fixture::new(PermissionMode::Ask, &[]);
    let secret = "credential\nwith\tcontrols";
    f.uncertain_args(
        serde_json::from_value(json!({"argv":["printf",secret,"safe\nword"]})).unwrap(),
    );
    Arc::get_mut(&mut f.redactor)
        .unwrap()
        .add_known_value(secret)
        .unwrap();
    let recovered = f.recover(|_| panic!("no loss"));
    let text = render(&recovered, &recovered.recovery().reconcile[0], &f.redactor);
    assert!(!text.contains("credential"));
    assert!(!text.contains("with"));
    assert!(
        text.contains(oclank_core::redact::WITHHELD_MESSAGE),
        "{text}"
    );
    assert!(text.contains("safe\\\\u{a}word"), "{text}");
}

#[test]
fn missing_payload_arguments_use_the_tool_name_without_the_old_display() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.uncertain();
    let mut recovered = f.recover(|_| panic!("no loss"));
    let entry = recovered.recovery().reconcile[0].clone();
    let op = recovered
        .session
        .replay
        .operations
        .tools
        .get_mut(&entry.op.unwrap())
        .unwrap();
    op.intent.as_mut().unwrap().args = Spill::Spilled(PayloadRef {
        payload: PayloadKey::of_field(Seq(999), "args").unwrap(),
        bytes: 10,
        hash: ContentHash::of(b"missing"),
    });
    op.call.args_display = "historical display must not be shown".into();
    let text = render(&recovered, &entry, &f.redactor);
    assert!(text.starts_with("Interrupted, not rerun: user_shell\n"));
    assert!(!text.contains("historical"));
}
