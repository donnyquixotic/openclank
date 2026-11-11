use super::*;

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
        if !draft.is_empty() {
            assert!(
                matches!(app.key(key(KeyCode::Enter)), Some(Command::Submit(Submission {text, ..})) if text == draft)
            );
        }
    }
}
