//! Subcommand and positional layout preserves complete tokens for independent value and path checks.

use super::{CommandArgument, CommandArgumentError, CommandOptions};

/// An allow rule's accepted operand shape, without value, path or command admission checks.
///
/// All original tokens remain available, including an extracted subcommand that may name a path.
pub struct CommandArgumentLayout<'source, 'argv> {
    arguments: Vec<CommandArgument<'source, 'argv>>,
    subcommand: Option<&'argv str>,
}

impl<'source, 'argv> CommandArgumentLayout<'source, 'argv> {
    /// Borrows every parsed token, including values, the terminator and the selected subcommand.
    #[must_use]
    pub fn arguments(&self) -> &[CommandArgument<'source, 'argv>] {
        &self.arguments
    }

    /// Returns the original first operand when a nonempty subcommand list consumed it.
    #[must_use]
    pub const fn subcommand(&self) -> Option<&'argv str> {
        self.subcommand
    }

    /// Visits remaining original operands, including empty words and repeated subcommand text.
    pub fn positionals(&self) -> impl Iterator<Item = &'argv str> + '_ {
        self.arguments
            .iter()
            .filter_map(operand)
            .skip(usize::from(self.subcommand.is_some()))
    }
}

impl CommandOptions<'_> {
    /// Parses an original argument tail and checks its subcommand and positional count only.
    ///
    /// A nonempty subcommand list consumes the first operand, matching exactly or by a
    /// whole-entry `*`. The remaining operand count must not exceed `max_positionals`.
    /// An ordinary subcommand/count mismatch returns `Ok(None)`; every original token is
    /// retained on success for separate option-value and mandatory native path checks.
    /// These allow declarations never supply independent argument facts for denies.
    ///
    /// # Errors
    ///
    /// Propagates option segmentation and storage failures with fixed safe diagnostics.
    pub fn parse_layout<'options, 'argv>(
        &'options self,
        argv: &'argv [String],
        subcommands: &[String],
        max_positionals: u32,
    ) -> Result<Option<CommandArgumentLayout<'options, 'argv>>, CommandArgumentError> {
        let arguments = self.parse_arguments(argv)?;
        let mut operands = arguments.iter().filter_map(operand);
        let subcommand = if subcommands.is_empty() {
            None
        } else {
            let Some(word) = operands.next() else {
                return Ok(None);
            };
            if !subcommands
                .iter()
                .any(|allowed| allowed == "*" || allowed == word)
            {
                return Ok(None);
            }
            Some(word)
        };
        if !u32::try_from(operands.count()).is_ok_and(|count| count <= max_positionals) {
            return Ok(None);
        }
        Ok(Some(CommandArgumentLayout {
            arguments,
            subcommand,
        }))
    }
}

const fn operand<'argv>(argument: &CommandArgument<'_, 'argv>) -> Option<&'argv str> {
    match argument {
        CommandArgument::Operand(word) => Some(word),
        CommandArgument::Flag(_) | CommandArgument::Value(_, _) | CommandArgument::Terminator => {
            None
        }
    }
}

#[cfg(test)]
mod tests;
