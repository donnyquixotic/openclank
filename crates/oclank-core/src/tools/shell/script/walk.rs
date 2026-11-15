//! AST traversal preserves ordered command prefixes, redirects and unresolved execution contexts.

use super::{
    Analysis, Assignment, AstCommand, Command, InvalidScript, ListableCommand, PipeableCommand,
    Redirection, RedirectionKind, Unresolved, Word, ascii_identifier, ast,
};
use conch_parser::ast::{
    AndOr, CompoundCommandKind, DefaultCompoundCommand, DefaultListableCommand,
    DefaultPipeableCommand, DefaultSimpleCommand, RedirectOrCmdWord, RedirectOrEnvVar,
};
use std::collections::BTreeSet;

/// A possible shell context change prevents a later initial-W/PATH lookup from claiming certainty.
#[derive(Clone, Default)]
pub(super) struct Context {
    pub uncertain: bool,
    pub forced: Option<Unresolved>,
    functions: BTreeSet<String>,
}

/// Only owned output survives the pure parser; no third-party AST is sent to a worker.
#[derive(Default)]
pub(super) struct Walker {
    pub analysis: Analysis,
    pub context: Context,
}

impl Walker {
    /// Traverses source order without evaluating conditions or expansions.
    pub(super) fn list(
        &mut self,
        commands: &[ast::TopLevelCommand<String>],
    ) -> Result<(), InvalidScript> {
        for command in commands {
            let background = matches!(&command.0, AstCommand::Job(_));
            let before = background.then(|| self.context.clone());
            let (AstCommand::List(list) | AstCommand::Job(list)) = &command.0;
            self.pipeline(&list.first)?;
            for next in &list.rest {
                let (AndOr::And(next) | AndOr::Or(next)) = next;
                self.pipeline(next)?;
            }
            if let Some(before) = before {
                self.context = before;
            }
        }
        Ok(())
    }

    /// Keeps every pipeline member instead of treating the last member as the whole script.
    fn pipeline(&mut self, command: &DefaultListableCommand) -> Result<(), InvalidScript> {
        match command {
            ListableCommand::Single(command) => self.command(command),
            ListableCommand::Pipe(_, commands) => {
                let before = self.context.clone();
                let mut changed = false;
                for command in commands {
                    self.context = before.clone();
                    self.command(command)?;
                    changed |= self.context.uncertain || self.context.functions != before.functions;
                }
                self.context = before;
                self.context.uncertain |= changed;
                Ok(())
            }
        }
    }

    /// Definitions and indirect bodies retain words but never pretend to bind their executable.
    fn command(&mut self, command: &DefaultPipeableCommand) -> Result<(), InvalidScript> {
        match command {
            PipeableCommand::Simple(command) => self.simple(command),
            PipeableCommand::Compound(command) => self.compound(command),
            PipeableCommand::FunctionDef(name, body) => {
                ascii_identifier(name)?;
                self.analysis.other_words.push(Word::Literal(name.clone()));
                let before = self.context.clone();
                self.context.uncertain = true;
                self.context.forced = Some(Unresolved::Function);
                let result = self.compound(body);
                self.context = before;
                self.context.functions.insert(name.clone());
                result
            }
        }
    }

    /// Prefix assignments and expansion effects are known before deciding whether lookup is honest.
    fn simple(&mut self, command: &DefaultSimpleCommand) -> Result<(), InvalidScript> {
        let mut path_assignment = false;
        for prefix in &command.redirects_or_env_vars {
            match prefix {
                RedirectOrEnvVar::Redirect(redirection) => self.redirection(redirection)?,
                RedirectOrEnvVar::EnvVar(name, value) => {
                    ascii_identifier(name)?;
                    path_assignment |= name == "PATH";
                    let value = value.as_ref().map_or_else(
                        || Ok(Word::Literal(String::new())),
                        |value| self.assignment_word(value),
                    )?;
                    self.analysis.assignments.push(Assignment {
                        name: name.clone(),
                        value,
                    });
                }
            }
        }
        let mut words = Vec::new();
        for part in &command.redirects_or_cmd_words {
            match part {
                RedirectOrCmdWord::Redirect(redirection) => self.redirection(redirection)?,
                RedirectOrCmdWord::CmdWord(word) => words.push(self.word(word)?),
            }
        }
        if words.len() > super::super::MAX_WORDS
            || self.analysis.commands.len() >= super::super::MAX_WORDS
        {
            return Err(InvalidScript::Complexity);
        }
        if words.is_empty() {
            self.context.uncertain |= path_assignment;
            return Ok(());
        }
        let program = match &words[0] {
            Word::Literal(program) => Some(program.as_str()),
            Word::Expanded(_) => None,
        };
        let indirect = program
            .is_some_and(|program| indirect(program) || self.context.functions.contains(program));
        let dynamic = program.is_none_or(str::is_empty);
        let persistent_assignment = program.is_some_and(special_builtin)
            && command
                .redirects_or_env_vars
                .iter()
                .any(|prefix| matches!(prefix, RedirectOrEnvVar::EnvVar(_, _)));
        let reason = self.context.forced.or({
            if self.context.uncertain || path_assignment {
                Some(Unresolved::Context)
            } else if indirect {
                Some(Unresolved::Indirect)
            } else if dynamic {
                Some(Unresolved::Dynamic)
            } else {
                None
            }
        });
        let command = if let Some(reason) = reason {
            Command::Unresolved { words, reason }
        } else {
            let Word::Literal(program) = words.remove(0) else {
                return Err(InvalidScript::Syntax);
            };
            Command::Prefix {
                program,
                arguments: words,
            }
        };
        self.analysis.commands.push(command);
        self.context.uncertain |= indirect || dynamic || persistent_assignment;
        Ok(())
    }

    /// Redirect operations retain their own words; a dynamic destination is not called a path.
    fn redirection(&mut self, redirection: &ast::DefaultRedirect) -> Result<(), InvalidScript> {
        use ast::Redirect;
        let (kind, descriptor, target) = match redirection {
            Redirect::Read(fd, word) => (RedirectionKind::Read, fd, word),
            Redirect::Write(fd, word) => (RedirectionKind::Write, fd, word),
            Redirect::ReadWrite(fd, word) => (RedirectionKind::ReadWrite, fd, word),
            Redirect::Append(fd, word) => (RedirectionKind::Append, fd, word),
            Redirect::Clobber(fd, word) => (RedirectionKind::Clobber, fd, word),
            Redirect::Heredoc(_, _) => {
                return Err(InvalidScript::Unsupported(
                    "here-document operators, including quoted tokens",
                ));
            }
            Redirect::DupRead(fd, word) => (RedirectionKind::DupRead, fd, word),
            Redirect::DupWrite(fd, word) => (RedirectionKind::DupWrite, fd, word),
        };
        if descriptor.is_some_and(|descriptor| descriptor > 9) {
            return Err(InvalidScript::Unsupported("file descriptors above 9"));
        }
        let target = self.word(target)?;
        self.analysis.redirections.push(Redirection {
            kind,
            descriptor: *descriptor,
            target,
            uncertain_context: self.context.uncertain,
        });
        Ok(())
    }

    /// All possible branch commands are visible; a subshell's context changes stay local.
    fn compound(&mut self, command: &DefaultCompoundCommand) -> Result<(), InvalidScript> {
        for redirection in &command.io {
            self.redirection(redirection)?;
        }
        let loop_start = matches!(
            &command.kind,
            CompoundCommandKind::While(_)
                | CompoundCommandKind::Until(_)
                | CompoundCommandKind::For { .. }
        )
        .then_some((
            self.analysis.commands.len(),
            self.analysis.redirections.len(),
            self.context.functions.len(),
        ));
        match &command.kind {
            CompoundCommandKind::Brace(commands) => self.list(commands)?,
            CompoundCommandKind::Subshell(commands) => {
                let before = self.context.clone();
                let result = self.list(commands);
                self.context = before;
                result?;
            }
            CompoundCommandKind::While(pair) | CompoundCommandKind::Until(pair) => {
                self.list(&pair.guard)?;
                self.list(&pair.body)?;
            }
            CompoundCommandKind::If {
                conditionals,
                else_branch,
            } => {
                for pair in conditionals {
                    self.list(&pair.guard)?;
                    self.list(&pair.body)?;
                }
                if let Some(commands) = else_branch {
                    self.list(commands)?;
                }
            }
            CompoundCommandKind::For { var, words, body } => {
                ascii_identifier(var)?;
                self.context.uncertain |= var == "PATH";
                for word in words.iter().flatten() {
                    let word = self.word(word)?;
                    self.analysis.other_words.push(word);
                }
                self.list(body)?;
            }
            CompoundCommandKind::Case { word, arms } => {
                let word = self.word(word)?;
                self.analysis.other_words.push(word);
                for arm in arms {
                    for word in &arm.patterns {
                        let word = self.word(word)?;
                        self.analysis.other_words.push(word);
                    }
                    self.list(&arm.body)?;
                }
            }
        }
        if let Some((start, redirects, functions_before)) = loop_start
            && (self.context.uncertain || self.context.functions.len() != functions_before)
        {
            self.invalidate_loop(start);
            for redirect in &mut self.analysis.redirections[redirects..] {
                redirect.uncertain_context = true;
            }
        }
        Ok(())
    }

    /// A later iteration may inherit context changed after an earlier emitted prefix.
    fn invalidate_loop(&mut self, start: usize) {
        self.context.uncertain = true;
        for command in &mut self.analysis.commands[start..] {
            let Command::Prefix { program, arguments } = command else {
                continue;
            };
            arguments.insert(0, Word::Literal(std::mem::take(program)));
            *command = Command::Unresolved {
                words: std::mem::take(arguments),
                reason: Unresolved::Context,
            };
        }
    }
}

/// Shell-controlled dispatch has no canonical executable binding from this lexical pass.
fn indirect(program: &str) -> bool {
    matches!(
        program,
        "." | "source"
            | "eval"
            | "exec"
            | "command"
            | "alias"
            | "unalias"
            | "cd"
            | "export"
            | "readonly"
            | "set"
            | "unset"
            | "read"
            | "getopts"
            | "hash"
            | "trap"
    )
}

/// POSIX special builtins retain prefix assignments in the shell's execution environment.
fn special_builtin(program: &str) -> bool {
    matches!(
        program,
        ":" | "."
            | "break"
            | "continue"
            | "eval"
            | "exec"
            | "exit"
            | "export"
            | "readonly"
            | "return"
            | "set"
            | "shift"
            | "times"
            | "trap"
            | "unset"
    )
}
