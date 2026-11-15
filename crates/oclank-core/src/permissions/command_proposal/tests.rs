//! Generated proposals are normalized by the current source compiler and must match held facts.

use super::*;
use crate::permissions::{
    CommandArgumentFact, CommandPath, CommandSpelling, FloorPathFacts, RootTargets, Spelling,
    SpellingRole, builtin_policy,
};
use crate::record::{PermissionMode, SandboxKind, SandboxState};

mod withheld;

fn policy() -> Policy {
    builtin_policy(
        PermissionMode::Ask,
        SandboxState {
            available: false,
            kind: SandboxKind::None,
            reason: None,
        },
    )
}
fn spelling(parts: &[&str]) -> Spelling {
    Spelling::new(
        parts.iter().map(|part| part.as_bytes().to_vec()).collect(),
        SpellingRole::Traversed,
    )
    .unwrap()
}

struct Names {
    absolute: Spelling,
    relative: Option<Spelling>,
    git: bool,
}
impl Names {
    fn new(text: &str) -> Self {
        let mut parts = if text.starts_with('/') {
            vec![]
        } else {
            vec!["work", "proj"]
        };
        for part in text.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                _ => parts.push(part),
            }
        }
        let relative = parts
            .starts_with(&["work", "proj"])
            .then(|| spelling(&parts[2..]));
        Self {
            absolute: spelling(&parts),
            relative,
            git: true,
        }
    }
    fn lend(&self) -> CommandPath<'_> {
        let spelling = CommandSpelling {
            in_worktree: self.relative.is_some(),
            restriction_spelling: self.relative.as_ref().unwrap_or(&self.absolute),
            absolute_spelling: &self.absolute,
        };
        CommandPath {
            spellings: [spelling; 2],
            worktree: self.relative.as_ref().map(|name| [name; 2]),
            outside_git: self.git,
        }
    }
}
struct Inputs {
    words: Vec<String>,
    candidates: Vec<String>,
    paths: Vec<(String, Names)>,
    unavailable: Vec<String>,
    canonical: &'static str,
    names: [&'static str; 3],
    components: Option<Vec<Vec<u8>>>,
    bare: Names,
    data: [Spelling; 2],
}
impl Inputs {
    fn new(words: &[&str]) -> Self {
        let mut candidates = Vec::new();
        for word in words {
            let after_second = word.char_indices().nth(2).map(|(index, _)| &word[index..]);
            for value in std::iter::once(*word)
                .chain(word.split_once('=').map(|(_, value)| value))
                .chain(after_second)
            {
                if !candidates.iter().any(|previous| previous == value) {
                    candidates.push(value.to_owned());
                }
            }
        }
        let paths = candidates
            .iter()
            .filter(|value| value.contains('/') || value.starts_with('.'))
            .map(|value| (value.clone(), Names::new(value)))
            .collect();
        Self {
            words: words.iter().map(|word| (*word).to_owned()).collect(),
            candidates,
            paths,
            unavailable: vec![],
            canonical: "/usr/bin/tool",
            names: ["tool"; 3],
            components: None,
            bare: Names::new("future"),
            data: [spelling(&["data"]), spelling(&["canonical-data"])],
        }
    }
    fn with_view<T>(&self, use_view: impl FnOnce(CommandView<'_>) -> T) -> T {
        let arguments = self
            .candidates
            .iter()
            .map(|value| {
                let kind = if value.is_empty() {
                    CommandArgumentKind::Empty
                } else if self.unavailable.contains(value) {
                    CommandArgumentKind::Unavailable
                } else if let Some((_, names)) =
                    self.paths.iter().find(|(candidate, _)| candidate == value)
                {
                    CommandArgumentKind::Path(names.lend())
                } else {
                    CommandArgumentKind::BareMissing(self.bare.lend())
                };
                CommandArgumentFact { value, kind }
            })
            .collect::<Vec<_>>();
        let spellings = arguments
            .iter()
            .filter_map(|fact| match fact.kind {
                CommandArgumentKind::Path(path) => Some(path.spellings),
                _ => None,
            })
            .flatten()
            .collect::<Vec<_>>();
        let values = self
            .candidates
            .iter()
            .map(String::as_bytes)
            .chain(std::iter::once(self.canonical.as_bytes()))
            .collect::<Vec<_>>();
        let components = self
            .components
            .as_ref()
            .map(|parts| parts.iter().map(Vec::as_slice).collect::<Vec<_>>());
        use_view(CommandView {
            values: &values,
            spellings: &spellings,
            data_roots: self.data.each_ref(),
            names: self.names,
            canonical: self.canonical,
            worktree_components: components.as_deref(),
            words: &self.words,
            arguments: &arguments,
            floor_paths: FloorPathFacts {
                root_targets: RootTargets::NoRoot,
                output_outside_git: None,
            },
        })
    }
    fn generate(&self) -> Proposal {
        self.with_view(|view| Proposal::generate(&Redactor::new(), &policy(), &policy(), view, &[]))
            .unwrap()
    }
}

fn assert_self_match(input: &Inputs, proposal: &Proposal) {
    let parsed = ParsedAllowRule::decode(proposal.rule().0.clone()).unwrap();
    let projected = DecodedSource::proposed_rule(parsed)
        .screen_credentials(&Redactor::new())
        .unwrap()
        .project_literals(&Redactor::new(), |literal, _| {
            Ok::<_, Infallible>(LiteralProjection::Present(literal.as_str().to_owned()))
        })
        .unwrap();
    assert_eq!(projected.rules, [proposal.rule().clone()]);
    let compiled = CommandRules::from_sources(None, Some(&projected), None).unwrap();
    input.with_view(|view| {
        assert_eq!(
            command_decision(&Redactor::new(), &policy(), &policy(), view, &[]).unwrap(),
            CommandDecision::Ask(None)
        );
        assert!(
            first_command_allow(
                &Redactor::new(),
                &policy(),
                &policy(),
                view,
                compiled.allows()
            )
            .unwrap()
            .is_some()
        );
    });
}

#[test]
fn a_plain_proposal_has_complete_current_schema_defaults_and_an_exact_preview() {
    let input = Inputs::new(&[]);
    let proposal = input.generate();
    let expected = json!({"name":"tool","executable":"/usr/bin/tool","effect":"write","subcommands":[],"options":{"allow":[],"deny":[]},"positionals":{"max":0,"paths":"worktree"},"network":false,"local_ipc":false,"cache_roots":[],"env":{"pass":[]},"timeout_s":300});
    assert_eq!(proposal.rule().0, *expected.as_object().unwrap());
    assert!(
        proposal
            .preview()
            .contains(&serde_json::to_string_pretty(&expected).unwrap())
    );
    assert!(proposal.preview().contains("unsandboxed"));
    assert_self_match(&input, &proposal);
    let rule = proposal.rule().clone();
    assert_eq!(proposal.into_rule(), rule);
}

#[test]
fn flags_equals_values_subcommands_and_positionals_follow_the_fixed_generator_recipe() {
    for (words, options, subcommands, max) in [
        (
            vec!["build", "-v", "--color=never", "-n5", "first", "second"],
            json!(["-v", "--color=*", "-n5"]),
            json!(["build"]),
            2,
        ),
        (vec!["-vf"], json!(["-vf"]), json!([]), 0),
        (vec!["-n", "5"], json!(["-n"]), json!(["5"]), 0),
        (vec!["--color="], json!(["--color=*"]), json!([]), 0),
        (vec!["--", "src/file"], json!(["--"]), json!([]), 1),
        (vec!["src/file", "data"], json!([]), json!([]), 2),
    ] {
        let input = Inputs::new(&words);
        let proposal = input.generate();
        let fields = &proposal.rule().0;
        assert_eq!(fields["options"]["allow"], options);
        assert_eq!(fields["subcommands"], subcommands);
        assert_eq!(fields["positionals"]["max"], max);
        assert_self_match(&input, &proposal);
    }
}

#[test]
fn path_values_are_explicit_but_missing_bare_values_remain_data() {
    let input = Inputs::new(&["build", "--out=src/file", "--label=future", "src/input"]);
    let proposal = input.generate();
    assert_eq!(
        proposal.rule().0["options"]["allow"],
        json!(["--out=path", "--label=*"])
    );
    assert_eq!(proposal.rule().0["subcommands"], json!(["build"]));
    assert_eq!(proposal.rule().0["positionals"]["max"], 1);
    assert_self_match(&input, &proposal);
}

#[test]
fn existing_bare_operands_are_paths_and_repository_selectors_are_exact_singletons() {
    let mut input = Inputs::new(&["existing"]);
    input
        .paths
        .push(("existing".into(), Names::new("existing")));
    input.canonical = "/work/proj/bin/tool";
    input.components = Some(vec![b"bin".to_vec(), b"tool".to_vec()]);
    let proposal = input.generate();
    assert_eq!(proposal.rule().0["effect"], "execute");
    assert_eq!(proposal.rule().0["executable"], "./bin/tool");
    assert_eq!(proposal.rule().0["subcommands"], json!([]));
    assert_eq!(proposal.rule().0["positionals"]["max"], 1);
    assert_self_match(&input, &proposal);
}

#[test]
fn recognized_runners_use_the_same_execute_classification_as_command_displays() {
    for runner in ["cargo", "python", "node", "make", "npm", "rustc"] {
        let mut input = Inputs::new(&["test"]);
        input.names[0] = runner;
        let proposal = input.generate();
        assert_eq!(proposal.rule().0["effect"], "execute");
        assert_self_match(&input, &proposal);
    }
}
