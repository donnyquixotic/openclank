use super::*;

#[test]
fn only_literal_first_characters_settle_the_matching_kind() {
    for kind in [
        ReconcileKind::UncertainEffect,
        ReconcileKind::Ownership,
        ReconcileKind::Undo,
        ReconcileKind::Unreadable,
    ] {
        for text in ["", "\n", "D\n", " d\n", "q\n", "yes\n"] {
            assert!(action(kind, text.chars().next()).is_none());
        }
    }
    assert!(matches!(
        action(ReconcileKind::UncertainEffect, Some('d')),
        Some(Action::Verdict {
            verdict: Verdict::Done,
            stop: None,
            note: ""
        })
    ));
    assert!(matches!(
        action(ReconcileKind::UncertainEffect, Some('f')),
        Some(Action::Verdict {
            verdict: Verdict::Failed,
            ..
        })
    ));
    assert!(matches!(
        action(ReconcileKind::Ownership, Some('a')),
        Some(Action::Acknowledge { note: "" })
    ));
    assert!(matches!(
        action(ReconcileKind::Unreadable, Some('a')),
        Some(Action::Acknowledge { note: "" })
    ));
    assert!(matches!(
        action(ReconcileKind::Undo, Some('a')),
        Some(Action::Abandon)
    ));
}
