use super::*;

#[test]
fn child_settlement_sync_failure_leaves_the_root_healthy_and_reopens_the_prefix_once() {
    let mut f = Fixture::new(PermissionMode::Ask, &[]);
    let child = f.interrupted_child();
    f.effects = effects::hooked(effects::Hook::SettlementFailure {
        outcome: true,
        sync: true,
        path: child.segment(1),
    });
    let mut recovered = f.recover(|_| panic!("no loss"));
    assert_eq!(recovered.recovery().reconcile.len(), 2);
    let first = recovered.recovery().reconcile[0].clone();
    assert!(matches!(
        recovered.reconcile(
            &first,
            Action::Verdict {
                verdict: Verdict::Done,
                note: "",
                stop: None
            }
        ),
        Err(ReconcileError::Write(_))
    ));
    assert!(recovered.recovery().writer().damage().is_none());
    drop(recovered);
    let again = f.recover(|_| panic!("no loss"));
    assert_eq!(again.recovery().reconcile.len(), 1);
    assert_ne!(again.recovery().reconcile[0].op, first.op);
    assert_eq!(again.recovery().reconcile[0].session, first.session);
}
