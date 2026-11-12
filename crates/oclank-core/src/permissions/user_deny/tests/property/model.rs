use crate::permissions::CommandArgument;
use proptest::prelude::*;

const NAMES: [&str; 5] = ["-a", "-b", "-n", "--label", "-depth"];

#[derive(Debug)]
pub(super) struct Case {
    values: [bool; 5],
    prefix: Vec<(usize, u8, String)>,
    terminated: bool,
    suffix: Vec<String>,
    subcommands: Vec<String>,
    any_arg: Option<Vec<String>>,
    pub(super) positive: bool,
    choice: usize,
}

pub(super) fn cases() -> impl Strategy<Value = Case> {
    (
        any::<[bool; 5]>(),
        prop::collection::vec((0_usize..8, 0_u8..3, word()), 0..16),
        any::<bool>(),
        prop::collection::vec(word(), 0..6),
        prop::collection::vec("[a-z*-]{1,12}", 0..4),
        prop::option::of(prop::collection::vec(word(), 1..5)),
        any::<bool>(),
        any::<usize>(),
    )
        .prop_map(
            |(values, prefix, terminated, suffix, subcommands, any_arg, positive, choice)| Case {
                values,
                prefix,
                terminated,
                suffix,
                subcommands,
                any_arg,
                positive,
                choice,
            },
        )
}

fn word() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "", "push", "status", "build", "*", "value", "a=b=c", "=5", "5", "--", "-vf", "--x=y",
        "--label", "-a", "-b", "-n", "-depth", "--force", "文",
    ])
    .prop_map(str::to_owned)
}

impl Case {
    pub(super) fn declarations(&self) -> Vec<String> {
        NAMES
            .iter()
            .zip(self.values)
            .map(|(name, value)| {
                if value {
                    format!("{name}=*")
                } else {
                    (*name).to_owned()
                }
            })
            .chain(std::iter::once("--".to_owned()))
            .collect()
    }

    pub(super) fn words(&self) -> Vec<String> {
        let mut words = Vec::new();
        for (kind, style, value) in &self.prefix {
            if let Some(name) = NAMES.get(*kind) {
                append_option(&mut words, name, self.values[*kind], *style, value);
            } else if *kind == 5 && !self.values[0] && !self.values[1] {
                words.push("-ab".to_owned());
            } else {
                words.push(operand(value));
            }
        }
        if self.terminated {
            words.push("--".to_owned());
            words.extend(self.suffix.iter().cloned());
        } else {
            words.extend(self.suffix.iter().map(|word| operand(word)));
        }
        words
    }

    pub(super) fn predicates(&self, old: &Old<'_>) -> (Vec<String>, Option<Vec<String>>) {
        if !self.positive {
            return (self.subcommands.clone(), self.any_arg.clone());
        }
        let subcommands = old.subcommand.map_or_else(Vec::new, |word| {
            vec![if word.is_empty() || self.choice.is_multiple_of(2) {
                "*".to_owned()
            } else {
                word.to_owned()
            }]
        });
        let any_arg = if old.normalized.is_empty() || self.choice.is_multiple_of(3) {
            None
        } else {
            Some(vec![
                old.normalized[self.choice % old.normalized.len()].to_owned(),
            ])
        };
        (subcommands, any_arg)
    }
}

fn operand(word: &str) -> String {
    if word.starts_with('-') {
        format!("data{word}")
    } else {
        word.to_owned()
    }
}

fn append_option(words: &mut Vec<String>, name: &str, value: bool, style: u8, text: &str) {
    if !value {
        words.push(name.to_owned());
    } else if style == 0 || text.is_empty() {
        words.extend([name.to_owned(), text.to_owned()]);
    } else if name.len() == 2 {
        words.push(format!("{name}{text}"));
    } else {
        words.push(format!("{name}={text}"));
    }
}

pub(super) struct Old<'a> {
    pub(super) normalized: Vec<&'a str>,
    pub(super) subcommand: Option<&'a str>,
}

impl<'a> Old<'a> {
    pub(super) fn from_arguments(arguments: &[CommandArgument<'a, 'a>]) -> Self {
        let mut old = Self {
            normalized: Vec::new(),
            subcommand: None,
        };
        for argument in arguments {
            match argument {
                CommandArgument::Operand(word) => {
                    old.subcommand.get_or_insert(word);
                    old.normalized.push(word);
                }
                CommandArgument::Flag(name) => old.normalized.push(name),
                CommandArgument::Value(name, value) => old.normalized.extend([*name, *value]),
                CommandArgument::Terminator => old.normalized.push("--"),
            }
        }
        old
    }

    pub(super) fn matches(&self, subcommands: &[String], any_arg: Option<&[String]>) -> bool {
        (subcommands.is_empty()
            || self.subcommand.is_some_and(|word| {
                subcommands
                    .iter()
                    .any(|entry| entry == "*" || entry == word)
            }))
            && any_arg.is_none_or(|entries| {
                entries
                    .iter()
                    .any(|entry| self.normalized.contains(&entry.as_str()))
            })
    }
}
