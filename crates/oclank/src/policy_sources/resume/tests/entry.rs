use super::*;
use crate::recovery::entry::{self, Choice};
use std::io::Cursor;
use std::process::ExitCode;

fn run(f: &Fixture, choice: Choice<'_>, answer: &str) -> (ExitCode, String) {
    let mut output = Vec::new();
    let code = entry::run(
        choice,
        &f.data,
        &f.redactor,
        || Ok(f.work.clone()),
        &mut Cursor::new(answer),
        &mut output,
    )
    .unwrap();
    (code, String::from_utf8(output).unwrap())
}

fn records(f: &Fixture) -> Vec<Record> {
    open(
        Arc::clone(&f.effects),
        Arc::clone(&f.redactor),
        f.layout.clone(),
    )
    .unwrap()
    .records
}

#[test]
fn explicit_recovery_quits_then_settles_once_without_delivering_queued_input() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.uncertain();
    let mut writer = open(
        Arc::clone(&f.effects),
        Arc::clone(&f.redactor),
        f.layout.clone(),
    )
    .unwrap()
    .writer;
    let queued = writer
        .append(RecordBody::UserInput(UserInput {
            text: "later".into(),
            attachments: Vec::new(),
            images: Vec::new(),
            source: InputSource::Tui,
            state: InputState::Queued,
        }))
        .unwrap()
        .seq;
    drop(writer);
    let choice = Choice::Resume(f.layout.dir().file_name().unwrap());
    assert_eq!(run(&f, choice, "").0, ExitCode::from(3));
    assert_eq!(run(&f, choice, "d\n").0, ExitCode::SUCCESS);
    assert_eq!(run(&f, choice, "").0, ExitCode::SUCCESS);
    let recovered = f.recover(|_| panic!("no loss"));
    assert_eq!(recovered.recovery().replay.queued_inputs, [queued]);
    assert_eq!(
        recovered
            .records()
            .iter()
            .filter(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
            .count(),
        1
    );
    assert!(
        !recovered
            .records()
            .iter()
            .any(|record| matches!(record.body, RecordBody::TurnStarted(_)))
    );
}

#[test]
fn continue_refuses_the_locked_winner_without_falling_back() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    f.uncertain();
    let before = fs::read(f.layout.segment(1)).unwrap();
    let id = SessionId("ffffffff-ffff-7fff-bfff-ffffffffffff".parse().unwrap());
    let layout = f.layout.sibling(id).unwrap();
    let newest = Writer::create(
        Arc::clone(&f.effects),
        Arc::clone(&f.redactor),
        layout,
        NewSession {
            id,
            repository: f.work.to_str().unwrap().into(),
            worktree: f.work.to_str().unwrap().into(),
            git: None,
            branch: None,
            parent: None,
        },
    )
    .unwrap();
    let mut output = Vec::new();
    assert!(matches!(
        entry::run(
            Choice::Continue,
            &f.data,
            &f.redactor,
            || Ok(f.work.clone()),
            &mut Cursor::new("d\n"),
            &mut output
        ),
        Err(entry::Error::Recovery(_))
    ));
    assert_eq!(newest.next_seq(), Seq(2));
    assert_eq!(fs::read(f.layout.segment(1)).unwrap(), before);
    assert_eq!(output, Vec::<u8>::new());
}

#[test]
fn legacy_upgrade_and_deferred_exclusion_completion_run_through_the_entry() {
    let f = Fixture::new(PermissionMode::Ask, &["private/**"]);
    f.uncertain();
    fs::create_dir_all(f.work.join(".git/objects")).unwrap();
    fs::write(f.work.join(".git/HEAD"), "not read").unwrap();
    fs::write(f.work.join(".git/config"), "not evaluated").unwrap();
    let choice = Choice::Resume(f.layout.dir().file_name().unwrap());
    let (code, text) = run(&f, choice, "y\nd\n");
    assert_eq!(code, ExitCode::SUCCESS);
    assert_eq!(text.matches("Accept this relaxation?").count(), 1);
    let records = records(&f);
    let header = records
        .iter()
        .find(|record| matches!(&record.body, RecordBody::Header(header) if header.git.is_some()))
        .unwrap();
    let policy = records.iter().find(|record| matches!(&record.body, RecordBody::Policy(policy) if policy.source==ConfigSource::Resume)).unwrap();
    assert!(header.seq < policy.seq);
    assert_eq!(latest(&records).source, ConfigSource::RulesFile);
    assert_eq!(
        latest(&records)
            .secret_exclusions
            .as_ref()
            .unwrap()
            .as_slice(),
        []
    );
}

#[test]
fn pending_grant_source_failure_and_recorded_arguments_share_the_known_value_screen() {
    let mut f = Fixture::new(PermissionMode::Ask, &[]);
    f.always();
    f.uncertain_args(
        serde_json::from_value(json!({"argv":["printf",crate::fixture::KEY]})).unwrap(),
    );
    fs::write(
        f.global(),
        format!("version=1\n{}=true", crate::fixture::KEY),
    )
    .unwrap();
    Arc::get_mut(&mut f.redactor)
        .unwrap()
        .add_known_value(crate::fixture::KEY)
        .unwrap();
    let (code, text) = run(
        &f,
        Choice::Resume(f.layout.dir().file_name().unwrap()),
        "d\n",
    );
    assert_eq!(code, ExitCode::from(3));
    assert!(!text.contains(crate::fixture::KEY), "{text}");
    assert!(text.contains("1 items still need you"), "{text}");
    assert_eq!(
        f.recover(|_| panic!("invalid sources never ask"))
            .recovery()
            .pending_grants
            .len(),
        1
    );
}
