use super::*;

#[test]
fn resume_handoff_uses_current_sources_instead_of_historical_rule_json() {
    let f = Fixture::new(PermissionMode::Ask, &[]);
    let mut reopened = open(
        Arc::clone(&f.effects),
        Arc::clone(&f.redactor),
        f.layout.clone(),
    )
    .unwrap();
    let mut historical = latest(&reopened.records).clone();
    historical.rules.push(Rule(
        serde_json::from_value(
            json!({"name":"historical", "executable":"future:unsupported", "future_version":99}),
        )
        .unwrap(),
    ));
    reopened
        .writer
        .append(RecordBody::Policy(historical))
        .unwrap();
    drop(reopened);
    fs::write(f.global(), "version=1\n[[rule]]\nname='current'\nexecutable='./current/**'\neffect='execute'\noptions={allow=['--current=value']}").unwrap();
    let ready = f.recover(|_| panic!("no relaxation")).into_ready().unwrap();
    assert_eq!(ready.commands.allows().len(), 1);
    assert_eq!(
        ready.commands.allows()[0]
            .selector
            .as_ref()
            .unwrap()
            .as_str(),
        "./current/**"
    );
    assert!(
        ready.commands.allows()[0]
            .options
            .allowed("--current")
            .is_some()
    );
    assert!(ready.commands.denies().is_empty());
}

#[test]
fn equal_settings_at_a_resumed_safe_boundary_refresh_the_source_companion() {
    use std::os::unix::fs::PermissionsExt as _;

    let f = Fixture::new(PermissionMode::Ask, &["held/**"]);
    f.uncertain();
    let executable = f.data.parent().unwrap().join("native-tool");
    let source = |exclusions| {
        format!(
            "version=1\nsecret_exclusions={exclusions}\n[[rule]]\nname='native'\nexecutable='{}'\neffect='read'",
            executable.to_str().unwrap()
        )
    };
    fs::write(f.global(), source("[]")).unwrap();
    let mut recovered = f.recover(|_| Ok(Consent::Accepted));
    assert!(
        recovered.authority.as_ref().unwrap().commands.allows()[0]
            .selector
            .is_none()
    );
    assert!(recovered.authority.as_ref().unwrap().deferred.is_some());
    let entry = recovered.recovery().reconcile[0].clone();
    recovered
        .reconcile(
            &entry,
            Action::Verdict {
                verdict: Verdict::Failed,
                note: "settled",
                stop: None,
            },
        )
        .unwrap();
    fs::write(f.global(), source("['held/**']")).unwrap();
    fs::write(&executable, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let before = latest(recovered.records()).clone();
    let policies = recovered
        .records()
        .iter()
        .filter(|record| matches!(record.body, RecordBody::Policy(_)))
        .count();
    recovered.complete_boundary(&f.data, &f.redactor, |_| panic!("restriction was restored"));
    assert_eq!(latest(recovered.records()), &before);
    assert_eq!(
        recovered
            .records()
            .iter()
            .filter(|record| matches!(record.body, RecordBody::Policy(_)))
            .count(),
        policies
    );
    let ready = recovered.into_ready().unwrap();
    assert_eq!(
        ready.commands.allows()[0]
            .selector
            .as_ref()
            .unwrap()
            .as_str(),
        executable.to_str().unwrap()
    );
}
