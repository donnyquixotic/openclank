//! Quote removal preserves literal values while expansions retain only known literal fragments.

use super::{InvalidScript, Unresolved, Walker, Word, ascii_identifier, ast};
use conch_parser::ast::{
    ComplexWord, DefaultSimpleWord, DefaultWord, Parameter, ParameterSubstitution, SimpleWord,
};

/// Adjacent literal segments concatenate; no concatenation crosses an unknown expansion.
#[derive(Default)]
struct Parts {
    literal: String,
    fragments: Vec<String>,
    expanded: bool,
    assignment: bool,
    tilde_allowed: bool,
}

impl Parts {
    /// Ends the current known run before an expansion of unknown value.
    fn expansion(&mut self) {
        self.expanded = true;
        if !self.literal.is_empty() {
            self.fragments.push(std::mem::take(&mut self.literal));
        }
    }

    /// Conditional expansion words remain screenable without claiming they are executed.
    fn retain(&mut self, word: Word) {
        match word {
            Word::Literal(literal) => self.fragments.push(literal),
            Word::Expanded(fragments) => self.fragments.extend(fragments),
        }
    }

    /// A wholly literal word retains empty quotes as an actual empty argument.
    fn finish(mut self) -> Word {
        if self.expanded {
            self.expansion();
            Word::Expanded(self.fragments)
        } else {
            Word::Literal(self.literal)
        }
    }
}

impl Walker {
    /// Removes only POSIX quoting; no variable, substitution, glob or tilde is evaluated.
    pub(super) fn word(&mut self, word: &ast::TopLevelWord<String>) -> Result<Word, InvalidScript> {
        self.word_in_context(word, false)
    }

    /// Assignment values also permit tilde prefixes after unquoted colons.
    pub(super) fn assignment_word(
        &mut self,
        word: &ast::TopLevelWord<String>,
    ) -> Result<Word, InvalidScript> {
        self.word_in_context(word, true)
    }

    /// Quote boundaries prevent empty quotes from introducing a tilde prefix.
    fn word_in_context(
        &mut self,
        word: &ast::TopLevelWord<String>,
        assignment: bool,
    ) -> Result<Word, InvalidScript> {
        let mut parts = Parts {
            assignment,
            tilde_allowed: true,
            ..Parts::default()
        };
        match &word.0 {
            ComplexWord::Single(word) => self.segment(word, &mut parts)?,
            ComplexWord::Concat(words) => {
                for word in words {
                    self.segment(word, &mut parts)?;
                }
            }
        }
        Ok(parts.finish())
    }

    /// Single quotes are literal; double quotes suppress pathname and tilde expansion only.
    fn segment(&mut self, word: &DefaultWord, parts: &mut Parts) -> Result<(), InvalidScript> {
        match word {
            ast::Word::SingleQuoted(literal) => {
                parts.literal.push_str(literal);
                parts.tilde_allowed = false;
            }
            ast::Word::Simple(word) => self.fragment(word, false, parts)?,
            ast::Word::DoubleQuoted(words) => {
                parts.tilde_allowed = false;
                for word in words {
                    self.fragment(word, true, parts)?;
                }
            }
        }
        Ok(())
    }

    /// Known fragments of an expanded word remain data, never invented argv entries.
    fn fragment(
        &mut self,
        word: &DefaultSimpleWord,
        quoted: bool,
        parts: &mut Parts,
    ) -> Result<(), InvalidScript> {
        let tilde_allowed = parts.tilde_allowed;
        parts.tilde_allowed = !quoted && parts.assignment && matches!(word, SimpleWord::Colon);
        match word {
            SimpleWord::Literal(literal) => parts.literal.push_str(literal),
            SimpleWord::Escaped(literal) => {
                if literal != "\n" {
                    parts.literal.push_str(literal);
                }
            }
            SimpleWord::Param(parameter) => {
                parameter_identifier(parameter)?;
                parts.expansion();
            }
            SimpleWord::Subst(substitution) => {
                parts.expansion();
                self.substitution(substitution, parts)?;
            }
            SimpleWord::Star
            | SimpleWord::Question
            | SimpleWord::SquareOpen
            | SimpleWord::SquareClose => {
                if quoted {
                    parts.literal.push_str(match word {
                        SimpleWord::Star => "*",
                        SimpleWord::Question => "?",
                        SimpleWord::SquareOpen => "[",
                        SimpleWord::SquareClose => "]",
                        _ => return Err(InvalidScript::Syntax),
                    });
                } else {
                    parts.expansion();
                }
            }
            SimpleWord::Tilde => {
                if quoted || !tilde_allowed {
                    parts.literal.push('~');
                } else {
                    parts.expansion();
                }
            }
            SimpleWord::Colon => parts.literal.push(':'),
        }
        Ok(())
    }

    /// Substitutions are unresolved execution, but their literal words and redirects stay visible.
    fn substitution(
        &mut self,
        substitution: &ast::DefaultParameterSubstitution,
        parts: &mut Parts,
    ) -> Result<(), InvalidScript> {
        use ParameterSubstitution as Subst;
        match substitution {
            Subst::Command(commands) => {
                let before = self.context.clone();
                self.context.forced = Some(Unresolved::Substitution);
                let result = self.list(commands);
                self.context = before;
                result?;
            }
            Subst::Arith(_) => self.context.uncertain = true,
            Subst::Len(parameter) => parameter_identifier(parameter)?,
            Subst::Default(_, parameter, word)
            | Subst::Assign(_, parameter, word)
            | Subst::Error(_, parameter, word)
            | Subst::Alternative(_, parameter, word) => {
                parameter_identifier(parameter)?;
                if matches!(substitution,Subst::Assign(_,Parameter::Var(name),_) if name=="PATH") {
                    self.context.uncertain = true;
                }
                if let Some(word) = word {
                    parts.retain(self.word(word)?);
                }
            }
            Subst::RemoveSmallestSuffix(parameter, word)
            | Subst::RemoveLargestSuffix(parameter, word)
            | Subst::RemoveSmallestPrefix(parameter, word)
            | Subst::RemoveLargestPrefix(parameter, word) => {
                parameter_identifier(parameter)?;
                if let Some(word) = word {
                    parts.retain(self.word(word)?);
                }
            }
        }
        Ok(())
    }
}

/// Special and positional parameters have no identifier whose grammar can differ.
fn parameter_identifier(parameter: &Parameter<String>) -> Result<(), InvalidScript> {
    if let Parameter::Var(name) = parameter {
        ascii_identifier(name)?;
    }
    Ok(())
}
