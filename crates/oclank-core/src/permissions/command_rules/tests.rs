use super::*;
use crate::permissions::{
    CommandOptionArity, CommandOptionConstraint, LiteralProjection, SourceEnvelope,
};
use crate::redact::Redactor;

fn project(kind: SourceKind, text: &str) -> ProjectedSource {
    let redactor = Redactor::new();
    SourceEnvelope::parse(kind, Some(text.as_bytes()))
        .unwrap()
        .unwrap()
        .decode()
        .unwrap()
        .screen_credentials(&redactor)
        .unwrap()
        .project_literals(&redactor, |literal, _| {
            Ok::<_, ()>(if literal.as_str() == "/absent" {
                LiteralProjection::Absent
            } else {
                LiteralProjection::Present(literal.as_str().to_owned())
            })
        })
        .unwrap()
}

#[test]
fn owned_commands_keep_current_order_inactivity_and_all_declared_constraints() {
    let commands = {
        let global = project(
            SourceKind::Global,
            "version=1\n[[rule]]\nname='global'\nexecutable='/literal'\neffect='read'\n[[deny]]\nname='inactive'\nexecutable='/absent'\n[[deny]]\nname='global'\nexecutable='./global/**'\nany_arg=['--danger']",
        );
        let repository = project(
            SourceKind::Repository,
            r"version=1
[[rule]]
name='repository'
executable='./bin/**'
effect='execute'
subcommands=['check']
network=true
local_ipc=false
timeout_s=9
options={allow=['--mode=a=b', '--out=path:worktree', '-v'],deny=['--bad']}
positionals={max=2,paths='declared'}
env={pass=['CARGO_HOME']}
[[deny]]
name='repository'
executable='/literal'
subcommands=['drop']
",
        );
        let project = project(
            SourceKind::Project,
            "version=1\n[[deny]]\nname='project'\nexecutable='./project/**'",
        );
        CommandRules::from_sources(Some(&global), Some(&repository), Some(&project)).unwrap()
    };
    assert_eq!(commands.allows().len(), 2);
    assert_allow(&commands.allows()[0]);
    assert_eq!(commands.allows()[1].index, 1);
    assert_eq!(
        commands.allows()[1].selector.as_ref().unwrap().as_str(),
        "/literal"
    );
    assert!(matches!(commands.allows()[1].effect, CommandEffect::Read));
    assert_eq!(
        commands
            .denies()
            .iter()
            .map(|row| row.index)
            .collect::<Vec<_>>(),
        [12, 13, 14, 15]
    );
    assert!(commands.denies()[0].selector.is_none());
    assert_eq!(
        commands.denies()[1].selector.as_ref().unwrap().as_str(),
        "./global/**"
    );
    assert_eq!(
        commands.denies()[1].any_arg.as_deref().unwrap(),
        ["--danger"]
    );
    assert_eq!(commands.denies()[2].subcommands, ["drop"]);
    assert!(commands.denies()[2].any_arg.is_none());
    assert_eq!(
        commands.denies()[3].selector.as_ref().unwrap().as_str(),
        "./project/**"
    );
}

#[test]
fn baseline_comparison_evidence_cannot_be_selected_as_current_authority() {
    let baseline = project(
        SourceKind::Baseline,
        "version=1\n[[deny]]\nname='baseline'\nexecutable='./baseline'",
    );
    let error = CommandRules::from_sources(Some(&baseline), None, None)
        .err()
        .unwrap();
    assert_eq!(error.kind, SourceKind::Baseline);
    assert!(matches!(error.problem, SourceCommandProblem::Structure));
}

fn assert_allow(allow: &CommandAllow) {
    assert_eq!(allow.index, 0);
    let CommandSelector::Worktree(pattern) = allow.selector.as_ref().unwrap() else {
        panic!("missing worktree selector");
    };
    assert!(pattern.matches(&[b"bin", b"nested", b"tool"]).unwrap());
    assert!(!pattern.matches(&[b"other", b"tool"]).unwrap());
    assert!(matches!(allow.effect, CommandEffect::Execute));
    assert_eq!(allow.subcommands, ["check"]);
    assert_eq!(allow.max_positionals, 2);
    assert!(matches!(allow.positional_paths, CommandPaths::Declared));
    assert_eq!(allow.env_pass, ["CARGO_HOME"]);
    assert_eq!(allow.timeout_s, 9);
    assert!(allow.network && !allow.local_ipc);
    assert_option_arguments(allow);
}

fn assert_option_arguments(allow: &CommandAllow) {
    assert!(allow.options.denied("--bad"));
    assert!(
        matches!(allow.options.allowed("--mode"), Some(CommandOptionArity::Value(values)) if matches!(values.as_slice(), [CommandOptionConstraint::Literal(value)] if value == "a=b"))
    );
    let argv = ["check", "--mode=a=b", "operand"].map(str::to_owned);
    let layout = allow
        .options
        .parse_layout(&argv, &allow.subcommands, allow.max_positionals)
        .unwrap()
        .unwrap();
    assert_eq!(layout.subcommand(), Some("check"));
    assert_eq!(layout.positionals().collect::<Vec<_>>(), ["operand"]);
}
