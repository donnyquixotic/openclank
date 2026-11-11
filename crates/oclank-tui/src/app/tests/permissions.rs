use super::*;

#[test]
fn automatic_boundary_completions_do_not_acknowledge_a_new_local_dispatch() {
    use crate::testing::event;
    use oclank_core::frontend::{EventKind, PermissionEvent};
    use oclank_core::record::PermissionMode;

    for draft in ["", "draft"] {
        for completed in [
            PermissionEvent::Applied {
                mode: PermissionMode::Ask,
                max_mode: PermissionMode::FullAuto,
                diagnostics: Vec::new(),
            },
            PermissionEvent::Stopped {
                message: "automatic boundary retained permissions".into(),
            },
        ] {
            let mut app = app();
            assert_eq!(
                submit(&mut app, "/permissions"),
                Some(Command::ReloadPermissions)
            );
            app.paste(draft);
            for progress in [PermissionEvent::Loading, completed] {
                app.apply(&event(EventKind::Permissions(progress)));
                assert!(
                    app.working(),
                    "automatic events cannot acknowledge local dispatch"
                );
                assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
                assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
            }
            app.apply(&event(EventKind::Permissions(
                PermissionEvent::CommandHandled,
            )));
            assert!(
                !app.working(),
                "handled dispatch retains the latest completed state"
            );
            if !draft.is_empty() {
                assert!(
                    matches!(app.key(key(KeyCode::Enter)), Some(Command::Submit(Submission {text, ..})) if text == draft)
                );
            }
        }
    }
}

#[test]
fn permissions_reload_is_an_engine_command_and_loading_can_be_cancelled_between_turns() {
    use crate::testing::event;
    use oclank_core::frontend::{EventKind, PermissionEvent};

    let mut app = app();
    assert_eq!(
        submit(&mut app, "/permissions"),
        Some(Command::ReloadPermissions)
    );
    app.paste("draft");
    assert!(
        app.working(),
        "dispatch stays pending before any engine event"
    );
    assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    app.apply(&event(EventKind::Permissions(PermissionEvent::Stopped {
        message: "declined".into(),
    })));
    app.apply(&event(EventKind::Permissions(
        PermissionEvent::CommandHandled,
    )));
    assert!(
        matches!(app.key(key(KeyCode::Enter)), Some(Command::Submit(Submission {text, ..})) if text == "draft")
    );
    assert_eq!(submit(&mut app, "/permissions auto-edit"), None);
    assert!(
        finished(&mut app)
            .iter()
            .any(|line| line.contains("reload with /permissions"))
    );
    app.apply(&event(EventKind::Permissions(PermissionEvent::Loading)));
    assert!(app.working());
    assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
    assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
    app.apply(&event(EventKind::Permissions(PermissionEvent::Stopped {
        message: "cancelled".into(),
    })));
    assert!(!app.working());
    assert_eq!(app.key(ctrl('c')), Some(Command::Quit));
}

#[test]
fn a_previous_completion_cannot_overtake_an_overlapping_reload_dispatch() {
    use crate::testing::event;
    use oclank_core::frontend::{EventKind, PermissionEvent};
    use oclank_core::record::PermissionMode;

    for draft in ["", "draft"] {
        let mut app = app();
        assert_eq!(
            submit(&mut app, "/permissions"),
            Some(Command::ReloadPermissions)
        );
        app.apply(&event(EventKind::Permissions(PermissionEvent::Loading)));
        app.apply(&event(EventKind::Permissions(
            PermissionEvent::CommandHandled,
        )));
        assert_eq!(
            submit(&mut app, "/permissions"),
            None,
            "one pending source command"
        );
        assert!(
            finished(&mut app)
                .iter()
                .any(|line| line.contains("already in progress"))
        );
        app.paste(draft);
        assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
        app.apply(&event(EventKind::Permissions(PermissionEvent::Applied {
            mode: PermissionMode::Ask,
            max_mode: PermissionMode::FullAuto,
            diagnostics: Vec::new(),
        })));
        assert!(
            !app.working(),
            "the first command is the only one completed"
        );
        if !draft.is_empty() {
            assert!(
                matches!(app.key(key(KeyCode::Enter)), Some(Command::Submit(Submission {text, ..})) if text == draft)
            );
        }
        assert_eq!(
            submit(&mut app, "/permissions"),
            Some(Command::ReloadPermissions)
        );
        app.paste(draft);
        assert_eq!(
            app.key(ctrl('c')),
            Some(Command::Cancel),
            "new dispatch stays pending before Loading"
        );
        assert_eq!(app.key(key(KeyCode::Esc)), Some(Command::Cancel));
        app.apply(&event(EventKind::Permissions(PermissionEvent::Stopped {
            message: "retained".into(),
        })));
        app.apply(&event(EventKind::Permissions(
            PermissionEvent::CommandHandled,
        )));
        if !draft.is_empty() {
            assert!(
                matches!(app.key(key(KeyCode::Enter)), Some(Command::Submit(Submission {text, ..})) if text == draft)
            );
        }
    }
}

#[test]
fn a_command_acknowledgement_preserves_loading_until_its_own_completion() {
    use crate::testing::event;
    use oclank_core::frontend::{EventKind, PermissionEvent};

    let mut app = app();
    assert_eq!(
        submit(&mut app, "/permissions"),
        Some(Command::ReloadPermissions)
    );
    app.apply(&event(EventKind::Permissions(PermissionEvent::Loading)));
    app.apply(&event(EventKind::Permissions(
        PermissionEvent::CommandHandled,
    )));
    assert!(app.working());
    assert_eq!(app.key(ctrl('c')), Some(Command::Cancel));
    app.apply(&event(EventKind::Permissions(PermissionEvent::Stopped {
        message: "cancelled".into(),
    })));
    assert!(!app.working());
}
