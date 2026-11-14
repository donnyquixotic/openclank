//! Current-source settings reach a real native environment and supervisor deadline.

use super::*;
use oclank_core::permissions::{
    CommandRules, LiteralProjection, SourceEnvelope, SourceKind, first_command_allow,
};
use oclank_core::record::PermissionMode;

fn select(
    prepared: &mut dyn Prepared,
    timeout: u64,
    pass: &[&str],
    options: &[&str],
) -> Result<(), CommandFailure> {
    let canonical = prepared.facts().canonical.to_owned();
    let source = format!(
        "version=1\n[[rule]]\nname='selected'\nexecutable={canonical:?}\neffect='read'\ntimeout_s={timeout}\npositionals={{max=4,paths='none'}}\nenv={{pass={pass:?}}}\noptions={{allow={options:?},deny=[]}}"
    );
    let redactor = Redactor::new();
    let projected = SourceEnvelope::parse(SourceKind::Global, Some(source.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&redactor)
        .unwrap()
        .project_literals(&redactor, |literal, _| {
            Ok::<_, ()>(LiteralProjection::Present(literal.as_str().to_owned()))
        })
        .unwrap();
    let mut policy =
        oclank_core::permissions::builtin_policy(PermissionMode::Ask, crate::launch::sandbox());
    policy.rules = projected.rules.clone();
    let commands = CommandRules::from_sources(Some(&projected), None, None).unwrap();
    let facts = prepared.facts();
    let selected =
        first_command_allow(&redactor, &policy, &policy, facts.view(), commands.allows())
            .unwrap()
            .unwrap();
    let timeout = prepared
        .timeout()
        .min(Duration::from_secs(selected.timeout_s));
    prepared.configure_rule(&selected.env_pass, timeout)
}

pub(super) fn selected_settings(backend: &mut Backend, context: &CaptureContext) {
    for values in [
        &["/bin/true", "--color="][..],
        &["/bin/true", "--color", ""][..],
    ] {
        let mut prepared = backend.prepare(&call(values), &stop(5)).unwrap();
        select(&mut *prepared, 5, &[], &["--color="]).unwrap();
        assert!(
            prepared
                .facts()
                .arguments
                .iter()
                .any(|fact| fact.value.is_empty()
                    && matches!(
                        fact.kind,
                        oclank_core::permissions::CommandArgumentKind::Empty
                    ))
        );
        assert_eq!(prepared.argv(), call(values).argv());
    }
    let requested = call(&["/usr/bin/printenv", "SAFE_EXTRA", "OPENAI_API_KEY"]);
    let mut prepared = backend.prepare(&requested, &stop(5)).unwrap();
    let default_hash = prepared.env_policy().clone();
    backend.environment = vec![("SAFE_EXTRA".into(), "later-snapshot-must-not-pass".into())].into();
    assert!(matches!(
        select(&mut *prepared, 1, &["SAFE_DUP"], &[]),
        Err(CommandFailure::Preparation(_))
    ));
    assert_eq!(prepared.env_policy(), &default_hash);
    assert_eq!(prepared.timeout(), Duration::from_secs(5));
    select(&mut *prepared, 1, &["SAFE_EXTRA", "OPENAI_API_KEY"], &[]).unwrap();
    assert_eq!(prepared.timeout(), Duration::from_secs(1));
    assert_ne!(prepared.env_policy(), &default_hash);
    assert_eq!(prepared.argv(), requested.argv());
    let result = prepared
        .run(context, &stop(1), &mut || {}, &mut |_, _| true)
        .unwrap();
    assert_eq!(result.status, ToolStatus::Error);
    assert_eq!(result.exit, Some(Exit::Code(1)));
    assert!(result.process.reaped);
    assert_eq!(result.stdout.unwrap().info().inline.text, "rule-selected\n");

    let mut prepared = backend
        .prepare(&call(&["/bin/sleep", "2"]), &stop(5))
        .unwrap();
    select(&mut *prepared, 1, &[], &[]).unwrap();
    let result = prepared
        .run(context, &stop(5), &mut || {}, &mut |_, _| true)
        .unwrap();
    assert_eq!(result.status, ToolStatus::Timeout);
    assert!(result.process.reaped);
    assert_eq!(result.process.ownership, Ownership::Known);
}
