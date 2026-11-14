use std::os::unix::fs::PermissionsExt as _;

use super::*;
use oclank_core::permissions::source_load::same_policy_settings;
use oclank_core::permissions::{CommandOptionArity, CommandOptionConstraint};

#[test]
fn startup_keeps_its_source_pass_and_reloads_equal_settings_with_fresh_activity() {
    let f = Fixture::new();
    let executable = f.data.parent().unwrap().join("native-tool");
    fs::write(f.global(), format!("version=1\n[[rule]]\nname='native'\nexecutable='{}'\neffect='read'\noptions={{allow=['--color=green']}}", executable.to_str().unwrap())).unwrap();
    let create = executable.clone();
    BEFORE_BASELINE.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move || {
            fs::write(&create, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&create, fs::Permissions::from_mode(0o700)).unwrap();
        }));
    });
    let first = f.load(|_, _| panic!("no relaxation")).unwrap();
    assert!(executable.is_file());
    assert!(
        first.commands.allows()[0].selector.is_none(),
        "baseline publication must not reclassify this pass"
    );
    assert!(
        matches!(first.commands.allows()[0].options.allowed("--color"), Some(CommandOptionArity::Value(values)) if matches!(values.as_slice(), [CommandOptionConstraint::Literal(value)] if value == "green"))
    );
    let second = f.load(|_, _| panic!("no relaxation")).unwrap();
    assert!(same_policy_settings(&first.policy, &second.policy));
    assert_eq!(
        second.commands.allows()[0]
            .selector
            .as_ref()
            .unwrap()
            .as_str(),
        executable.to_str().unwrap()
    );
}
