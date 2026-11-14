//! Allow-rule arities segment original argument words without supplying independent deny grammar.

use std::collections::TryReserveError;
use std::iter::Enumerate;
use std::slice::Iter;

use super::{CommandOptionArity, CommandOptions};

/// An exact declared occurrence or an unchanged original operand, without value/path acceptance.
#[derive(Debug, Eq, PartialEq)]
pub enum CommandArgument<'source, 'argv> {
    /// The original operand word, including an empty word or text following the terminator.
    Operand(&'argv str),
    /// The exact source-declared option name, including each individual zero-value cluster flag.
    Flag(&'source str),
    /// Exact declared name and original value, including a complete attached short suffix.
    Value(&'source str, &'argv str),
    /// An admitted unconsumed `--`; later words are operands.
    Terminator,
}

/// Why original argument words cannot match this allow rule's option grammar.
#[expect(
    missing_docs,
    reason = "Fixed mismatch names describe their token-grammar rejection"
)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandArgumentProblem {
    UnknownOption,
    DeniedOption,
    UnexpectedValue,
    MissingValue,
    MixedCluster,
}

/// A safe argument position or unavailable storage, never rejected argument/source text.
#[expect(
    missing_docs,
    reason = "Mismatch member names are fixed data; index units are documented"
)]
#[derive(Debug, thiserror::Error)]
pub enum CommandArgumentError {
    #[error("allow argument {index} does not match: {problem:?}")]
    Mismatch {
        /// From zero, in the supplied tail after `argv[0]`.
        index: usize,
        problem: CommandArgumentProblem,
    },
    #[error("allow argument storage is unavailable")]
    Storage,
}

impl From<TryReserveError> for CommandArgumentError {
    fn from(_: TryReserveError) -> Self {
        Self::Storage
    }
}

type Words<'a> = Enumerate<Iter<'a, String>>;

impl<'source> CommandOptions<'source> {
    /// Segments words after `argv[0]` using only this allow rule's declared option arities.
    ///
    /// Literal/alternative values, subcommands, positional counts and native paths remain
    /// unchecked. These user declarations never supply independent argument facts for denies.
    ///
    /// # Errors
    ///
    /// Rejects unknown/denied options, attached flag values, missing values and mixed clusters,
    /// or returns a storage failure. Mismatches retain only a zero-based tail-word position.
    pub fn parse_arguments<'options, 'argv>(
        &'options self,
        argv: &'argv [String],
    ) -> Result<Vec<CommandArgument<'options, 'argv>>, CommandArgumentError> {
        let mut words = argv.iter().enumerate();
        let mut arguments = Vec::new();
        let mut ended = false;
        while let Some((index, word)) = words.next() {
            let parsed = if ended || !word.starts_with('-') {
                CommandArgument::Operand(word)
            } else if word == "--" {
                self.require_flag("--", index)?;
                ended = true;
                CommandArgument::Terminator
            } else {
                let name = word.split_once('=').map_or(word.as_str(), |(name, _)| name);
                if word.starts_with("--")
                    || (name.len() > 2 && (self.allowed.contains_key(name) || self.denied(name)))
                {
                    self.whole_option(word, index, &mut words)?
                } else {
                    self.short_options(word, index, &mut words, &mut arguments)?;
                    continue;
                }
            };
            push(&mut arguments, parsed)?;
        }
        Ok(arguments)
    }

    fn whole_option<'options, 'argv>(
        &'options self,
        word: &'argv str,
        index: usize,
        words: &mut Words<'argv>,
    ) -> Result<CommandArgument<'options, 'argv>, CommandArgumentError> {
        let (name, value) = word
            .split_once('=')
            .map_or((word, None), |(name, value)| (name, Some(value)));
        let (name, arity) = self.option(name, index)?;
        match arity {
            CommandOptionArity::Flag if value.is_some() => {
                Err(mismatch(index, CommandArgumentProblem::UnexpectedValue))
            }
            CommandOptionArity::Flag => Ok(CommandArgument::Flag(name)),
            CommandOptionArity::Value(_) => Ok(CommandArgument::Value(
                name,
                value_or_next(value, index, words)?,
            )),
        }
    }

    fn short_options<'options, 'argv>(
        &'options self,
        word: &'argv str,
        index: usize,
        words: &mut Words<'argv>,
        arguments: &mut Vec<CommandArgument<'options, 'argv>>,
    ) -> Result<(), CommandArgumentError> {
        let name = word
            .get(..2)
            .ok_or_else(|| mismatch(index, CommandArgumentProblem::UnknownOption))?;
        let (name, arity) = self.option(name, index)?;
        if let CommandOptionArity::Value(_) = arity {
            let suffix = &word[2..];
            return push(
                arguments,
                CommandArgument::Value(
                    name,
                    value_or_next((!suffix.is_empty()).then_some(suffix), index, words)?,
                ),
            );
        }
        for byte in word.bytes().skip(1) {
            if !byte.is_ascii_alphanumeric() {
                return Err(mismatch(index, CommandArgumentProblem::UnknownOption));
            }
            let name = [b'-', byte];
            let name = std::str::from_utf8(&name)
                .map_err(|_| mismatch(index, CommandArgumentProblem::UnknownOption))?;
            let name = self.require_flag(name, index)?;
            push(arguments, CommandArgument::Flag(name))?;
        }
        Ok(())
    }

    fn require_flag(&self, name: &str, index: usize) -> Result<&str, CommandArgumentError> {
        let (name, arity) = self.option(name, index)?;
        match arity {
            CommandOptionArity::Flag => Ok(name),
            CommandOptionArity::Value(_) => {
                Err(mismatch(index, CommandArgumentProblem::MixedCluster))
            }
        }
    }

    fn option(
        &self,
        name: &str,
        index: usize,
    ) -> Result<(&str, &CommandOptionArity<'source>), CommandArgumentError> {
        if self.denied(name) {
            return Err(mismatch(index, CommandArgumentProblem::DeniedOption));
        }
        self.allowed
            .get_key_value(name)
            .map(|(name, arity)| (name.as_ref(), arity))
            .ok_or_else(|| mismatch(index, CommandArgumentProblem::UnknownOption))
    }
}

fn value_or_next<'argv>(
    attached: Option<&'argv str>,
    index: usize,
    words: &mut Words<'argv>,
) -> Result<&'argv str, CommandArgumentError> {
    attached
        .or_else(|| words.next().map(|(_, value)| value.as_str()))
        .ok_or_else(|| mismatch(index, CommandArgumentProblem::MissingValue))
}

fn push<'source, 'argv>(
    arguments: &mut Vec<CommandArgument<'source, 'argv>>,
    argument: CommandArgument<'source, 'argv>,
) -> Result<(), CommandArgumentError> {
    arguments.try_reserve(1)?;
    arguments.push(argument);
    Ok(())
}

const fn mismatch(index: usize, problem: CommandArgumentProblem) -> CommandArgumentError {
    CommandArgumentError::Mismatch { index, problem }
}

#[cfg(test)]
mod tests;
