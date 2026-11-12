use super::*;
use std::io::Cursor;
use std::process::ExitCode;

#[test]
fn a_child_outcome_sync_failure_stops_before_the_next_prompt_or_answer() {
    let mut f = Fixture::new(PermissionMode::Ask, &[]);
    let child = f.interrupted_child();
    f.effects = effects::hooked(effects::Hook::SettlementFailure {
        outcome: true,
        sync: true,
        path: child.segment(1),
    });
    let recovered = f.recover(|_| panic!("no loss"));
    assert_eq!(recovered.recovery().reconcile.len(), 2);
    let mut input = Cursor::new("d\nd\n");
    let (code, text) = presentation::show(&f, recovered, &mut input);
    assert_eq!(code, ExitCode::FAILURE);
    assert_eq!(input.position(), 2);
    assert_eq!(text.matches("Did it take effect?").count(), 1);
    let again = f.recover(|_| panic!("no loss"));
    assert_eq!(again.recovery().reconcile.len(), 1);
    assert_eq!(
        presentation::show(&f, again, &mut Cursor::new("d\n")).0,
        ExitCode::SUCCESS
    );
    let bytes = fs::read(child.segment(1)).unwrap();
    let outcomes = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice::<Record>(line).unwrap())
        .filter(|record| matches!(record.body, RecordBody::ToolOutcome(_)))
        .count();
    assert_eq!(outcomes, 2);
    assert_eq!(f.recover(|_| panic!("no loss")).recovery().reconcile, []);
}
