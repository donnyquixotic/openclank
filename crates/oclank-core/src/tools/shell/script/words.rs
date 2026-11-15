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

    /// Assignment values preserve wildcard bytes and permit tilde prefixes after unquoted colons.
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
        let words = match &word.0 {
            ComplexWord::Single(word) => std::slice::from_ref(word),
            ComplexWord::Concat(words) => words,
        };
        if words.array_windows::<2>().any(|[first, second]| {
            matches!(first, ast::Word::Simple(SimpleWord::Literal(value)) if value.ends_with('$'))
                && matches!(
                    second,
                    ast::Word::SingleQuoted(_) | ast::Word::DoubleQuoted(_)
                )
        }) {
            return Err(InvalidScript::Unsupported(
                "dollar-quoted words; use portable POSIX quoting",
            ));
        }
        for (index, word) in words.iter().enumerate() {
            self.segment(word, &words[index + 1..], &mut parts)?;
        }
        Ok(parts.finish())
    }

    /// Ordinary quote segments are interpreted outside unsupported quoted parameter operands.
    fn segment(
        &mut self,
        word: &DefaultWord,
        following: &[DefaultWord],
        parts: &mut Parts,
    ) -> Result<(), InvalidScript> {
        match word {
            ast::Word::SingleQuoted(literal) => {
                parts.literal.push_str(literal);
                parts.tilde_allowed = false;
            }
            ast::Word::Simple(word) => {
                let quoted = matches!(word, SimpleWord::Tilde)
                    && !unquoted_tilde_prefix(following, parts.assignment);
                self.fragment(word, quoted, parts)?;
            }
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
            SimpleWord::Literal(literal) => {
                if !quoted && (literal.contains('{') || literal.contains('}')) {
                    return Err(InvalidScript::Unsupported(
                        "unquoted brace words; quote literal braces",
                    ));
                }
                parts.literal.push_str(literal);
            }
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
                self.substitution(substitution, quoted, parts)?;
            }
            SimpleWord::Star
            | SimpleWord::Question
            | SimpleWord::SquareOpen
            | SimpleWord::SquareClose => {
                if quoted || parts.assignment {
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
        quoted: bool,
        parts: &mut Parts,
    ) -> Result<(), InvalidScript> {
        use ParameterSubstitution as Subst;
        if quoted
            && !matches!(
                substitution,
                Subst::Command(_) | Subst::Arith(_) | Subst::Len(_)
            )
        {
            return Err(InvalidScript::Unsupported(
                "parameter operands inside double quotes; use an explicit conditional",
            ));
        }
        match substitution {
            Subst::Command(commands) => {
                let before = self.context.clone();
                self.context.forced = Some(Unresolved::Substitution);
                let result = self.list(commands);
                self.context = before;
                result?;
            }
            Subst::Arith(expression) => {
                if let Some(expression) = expression {
                    arithmetic_identifiers(expression)?;
                }
                self.context.uncertain = true;
            }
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

/// Quoting anywhere before the first unquoted slash or assignment colon suppresses a tilde prefix.
fn unquoted_tilde_prefix(following: &[DefaultWord], assignment: bool) -> bool {
    for word in following {
        match word {
            ast::Word::Simple(SimpleWord::Literal(literal))
                if literal.contains('/') || (assignment && literal.contains(':')) =>
            {
                return true;
            }
            ast::Word::Simple(SimpleWord::Colon) if assignment => return true,
            ast::Word::SingleQuoted(_)
            | ast::Word::DoubleQuoted(_)
            | ast::Word::Simple(SimpleWord::Escaped(_)) => return false,
            ast::Word::Simple(_) => {}
        }
    }
    true
}

/// Special and positional parameters have no identifier whose grammar can differ.
fn parameter_identifier(parameter: &Parameter<String>) -> Result<(), InvalidScript> {
    if let Parameter::Var(name) = parameter {
        ascii_identifier(name)?;
    }
    Ok(())
}

/// Identifier checks also cover arithmetic assignments and nested operands without evaluating them.
fn arithmetic_identifiers(expression: &ast::DefaultArithmetic) -> Result<(), InvalidScript> {
    use ast::Arithmetic as Expr;
    match expression {
        Expr::Literal(_) => Ok(()),
        Expr::Var(name)
        | Expr::PostIncr(name)
        | Expr::PostDecr(name)
        | Expr::PreIncr(name)
        | Expr::PreDecr(name) => ascii_identifier(name),
        Expr::Assign(name, value) => {
            ascii_identifier(name)?;
            arithmetic_identifiers(value)
        }
        Expr::UnaryPlus(value)
        | Expr::UnaryMinus(value)
        | Expr::LogicalNot(value)
        | Expr::BitwiseNot(value) => arithmetic_identifiers(value),
        Expr::Pow(left, right)
        | Expr::Mult(left, right)
        | Expr::Div(left, right)
        | Expr::Modulo(left, right)
        | Expr::Add(left, right)
        | Expr::Sub(left, right)
        | Expr::ShiftLeft(left, right)
        | Expr::ShiftRight(left, right)
        | Expr::Less(left, right)
        | Expr::LessEq(left, right)
        | Expr::Great(left, right)
        | Expr::GreatEq(left, right)
        | Expr::Eq(left, right)
        | Expr::NotEq(left, right)
        | Expr::BitwiseAnd(left, right)
        | Expr::BitwiseXor(left, right)
        | Expr::BitwiseOr(left, right)
        | Expr::LogicalAnd(left, right)
        | Expr::LogicalOr(left, right) => {
            arithmetic_identifiers(left)?;
            arithmetic_identifiers(right)
        }
        Expr::Ternary(first, second, third) => {
            arithmetic_identifiers(first)?;
            arithmetic_identifiers(second)?;
            arithmetic_identifiers(third)
        }
        Expr::Sequence(values) => values.iter().try_for_each(arithmetic_identifiers),
    }
}
