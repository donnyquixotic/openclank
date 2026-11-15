//! Bounded POSIX syntax becomes owned literal/expanded facts without evaluating code, resolving paths or granting execution.

use conch_parser::ast::{self, Command as AstCommand, ListableCommand, PipeableCommand};
use conch_parser::lexer::Lexer;
use conch_parser::parse::DefaultParser;
use conch_parser::token::Token;

mod walk;
mod words;
use walk::Walker;

/// Maximum decoded script bytes, matching the literal argv aggregate bound.
pub(super) const MAX_SCRIPT_BYTES: usize = super::MAX_BYTES;
/// Bounds parser work independently of source bytes, including empty quoted segments.
const MAX_TOKENS: usize = 1024;
/// Counts opening delimiters and compound keywords even when quoted, before recursive parsing.
const MAX_OPENERS: usize = 32;
/// Caps operator tokens across source containing a potential arithmetic opener, including quotes.
const MAX_ARITHMETIC_OPERATORS: usize = 32;

/// A complete literal command can use the existing argv route; every other form needs shell consent.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Classified {
    Argv(Vec<String>),
    Text(Analysis),
}

/// Syntax facts preserve uncertainty and never supply an executable binding or permission.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Analysis {
    pub commands: Vec<Command>,
    pub redirections: Vec<Redirection>,
    /// Names remain paired with values for decoded credential-pattern screening.
    pub assignments: Vec<Assignment>,
    /// Loop words, function names and case patterns still need credential screening.
    pub other_words: Vec<Word>,
}

/// An assignment preserves its syntactic name even when its value contains unknown expansions.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Assignment {
    pub name: String,
    pub value: Word,
}

/// Expansion is retained as unknown; literal fragments remain available for credential checks.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Word {
    Literal(String),
    Expanded(Vec<String>),
}

/// A literal executable prefix can be looked up even when later argument values are unknown.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Command {
    Prefix {
        program: String,
        arguments: Vec<Word>,
    },
    Unresolved {
        words: Vec<Word>,
        reason: Unresolved,
    },
}

/// Why static lookup would invent execution facts instead of observing them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unresolved {
    Dynamic,
    Indirect,
    /// Includes earlier loop facts that may repeat after a lookup-context change.
    Context,
    Function,
    Substitution,
}

/// File destinations and descriptor operations have distinct semantics.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Redirection {
    pub kind: RedirectionKind,
    /// None selects the operator's default; explicit spellings are single digits from 0 through 9.
    pub descriptor: Option<u16>,
    /// Expanded file targets remain unknown, not an invented confined path.
    pub target: Word,
    /// Relative targets lack a fixed W origin after shell context effects or inside a function.
    pub uncertain_context: bool,
}

/// The parser retains the actual operation for later path and presentation checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RedirectionKind {
    Read,
    Write,
    ReadWrite,
    Append,
    Clobber,
    DupRead,
    DupWrite,
}

/// Parse failures carry no rejected source or third-party error payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum InvalidScript {
    #[error("script has an invalid byte length or contains NUL")]
    Input,
    #[error("script exceeds the syntax complexity bound")]
    Complexity,
    #[error("script is not valid supported POSIX syntax")]
    Syntax,
    #[error("unsupported shell syntax: {0}; use argv or simplify the script")]
    Unsupported(&'static str),
}

/// Parses bounded source without executing expansions, looking up programs or reading a file.
///
/// # Errors
///
/// Rejects malformed or over-bound syntax. Backticks, non-POSIX whitespace, escaped newlines
/// and odd trailing backslashes are unsupported even when quoted. Unicode assignment, function,
/// loop-variable and parameter names are unsupported; ordinary Unicode literal words remain valid.
/// Heredoc tokens and undelimited `!` tokens are unsupported, including in quoted text.
/// Parameter operands inside double quotes are unsupported; `$VAR` and `${VAR}` remain valid.
/// The `function` keyword token, `=#` adjacency and multidigit I/O prefixes are unsupported,
/// including quoted occurrences. Dollar-quoted extensions and unquoted brace words are
/// unsupported to avoid dialect-dependent literal argv conversion.
/// No command facts are returned on failure.
pub(super) fn classify(source: &str) -> Result<Classified, InvalidScript> {
    if source.is_empty() || source.len() > MAX_SCRIPT_BYTES || source.contains('\0') {
        return Err(InvalidScript::Input);
    }
    // Escaped newlines split words and an odd trailing backslash is lost by the parser.
    let trailing_backslashes = source
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'\\')
        .count();
    if source.contains("\\\n") {
        return Err(InvalidScript::Unsupported("line continuations"));
    }
    if !trailing_backslashes.is_multiple_of(2) {
        return Err(InvalidScript::Unsupported("a trailing unpaired backslash"));
    }
    if source.contains('`') {
        return Err(InvalidScript::Unsupported(
            "backtick substitutions; use $(...)",
        ));
    }
    if source
        .chars()
        .any(|character| character.is_whitespace() && !matches!(character, ' ' | '\t' | '\n'))
    {
        return Err(InvalidScript::Unsupported(
            "non-POSIX whitespace, even inside quotes",
        ));
    }
    let tokens = bounded_tokens(source)?;
    let commands = DefaultParser::new(tokens.iter().cloned())
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| InvalidScript::Syntax)?;
    if let Some(argv) = literal_command(source, &tokens, &commands) {
        return Ok(Classified::Argv(argv));
    }
    let mut walker = Walker::default();
    walker.list(&commands)?;
    Ok(Classified::Text(walker.analysis))
}

/// Caps recursive syntax before the third-party parser allocates its recursive AST.
fn bounded_tokens(source: &str) -> Result<Vec<Token>, InvalidScript> {
    let mut tokens = Vec::new();
    let mut openers = 0;
    let mut arithmetic_operators = 0;
    let arithmetic = source.contains("$((");
    for token in Lexer::new(source.chars()) {
        if matches!(token, Token::DLess | Token::DLessDash) {
            return Err(InvalidScript::Unsupported(
                "here-document operators, including quoted tokens",
            ));
        }
        if matches!(&token, Token::Name(name) if name == "function") {
            return Err(InvalidScript::Unsupported(
                "the function token, including quoted occurrences; use name() { ...; }",
            ));
        }
        if matches!(token, Token::ParenOpen | Token::CurlyOpen)
            || matches!(&token, Token::Name(name) if matches!(name.as_str(), "if" | "while" | "until" | "for" | "case"))
        {
            openers += 1;
        }
        if arithmetic && arithmetic_operator(&token) {
            arithmetic_operators += 1;
        }
        if tokens.len() >= MAX_TOKENS
            || openers > MAX_OPENERS
            || arithmetic_operators > MAX_ARITHMETIC_OPERATORS
        {
            return Err(InvalidScript::Complexity);
        }
        tokens.push(token);
    }
    if let Some(reason) = tokens
        .array_windows::<2>()
        .find_map(|[first, second]| unsupported_pair(first, second))
    {
        return Err(InvalidScript::Unsupported(reason));
    }
    Ok(tokens)
}

/// Rejects adjacencies whose interpretation changes POSIX word or portable descriptor boundaries.
fn unsupported_pair(first: &Token, second: &Token) -> Option<&'static str> {
    if matches!((first, second), (Token::Equals, Token::Pound)) {
        Some("assignment-leading #; quote or escape the hash")
    } else if matches!(first, Token::Bang) && !second.is_word_delimiter() {
        Some("undelimited ! words; separate negation with a space or escape the literal")
    } else if matches!(first, Token::Literal(number) if number.len() > 1 && number.bytes().all(|byte| byte.is_ascii_digit()))
        && redirection_operator(second)
    {
        Some("multidigit or leading-zero file descriptors; use descriptors 0 through 9")
    } else {
        None
    }
}

/// Heredoc operators are already unsupported before descriptor checking.
const fn redirection_operator(token: &Token) -> bool {
    matches!(
        token,
        Token::Less
            | Token::Great
            | Token::LessGreat
            | Token::DGreat
            | Token::Clobber
            | Token::LessAnd
            | Token::GreatAnd
    )
}

/// Rejects Unicode identifier extensions without rejecting Unicode literal words.
fn ascii_identifier(name: &str) -> Result<(), InvalidScript> {
    name.is_ascii()
        .then_some(())
        .ok_or(InvalidScript::Unsupported("non-ASCII shell identifiers"))
}

/// Every arithmetic operation counts, without trying to infer its precedence before parsing.
const fn arithmetic_operator(token: &Token) -> bool {
    matches!(
        token,
        Token::Bang
            | Token::Tilde
            | Token::Plus
            | Token::Dash
            | Token::Equals
            | Token::Question
            | Token::Colon
            | Token::Star
            | Token::Slash
            | Token::Percent
            | Token::Less
            | Token::Great
            | Token::DLess
            | Token::DGreat
            | Token::Amp
            | Token::Pipe
            | Token::Caret
            | Token::AndIf
            | Token::OrIf
            | Token::Comma
    )
}

/// The complete grammar, not a character search, distinguishes quoted operators from syntax.
fn literal_command(
    source: &str,
    tokens: &[Token],
    commands: &[ast::TopLevelCommand<String>],
) -> Option<Vec<String>> {
    let [command] = commands else { return None };
    let AstCommand::List(list) = &command.0 else {
        return None;
    };
    if !list.rest.is_empty() {
        return None;
    }
    let ListableCommand::Single(PipeableCommand::Simple(simple)) = &list.first else {
        return None;
    };
    if !simple.redirects_or_env_vars.is_empty() {
        return None;
    }
    let mut words = Vec::new();
    let mut walker = Walker::default();
    for part in &simple.redirects_or_cmd_words {
        let ast::RedirectOrCmdWord::CmdWord(word) = part else {
            return None;
        };
        let Word::Literal(word) = walker.word(word).ok()? else {
            return None;
        };
        words.push(word);
    }
    if words.is_empty() || words.len() > super::MAX_WORDS || words[0].is_empty() {
        return None;
    }
    let mut parser = DefaultParser::new(tokens.iter().cloned());
    parser.linebreak();
    parser.simple_command().ok()?;
    parser.linebreak();
    (parser.pos().byte == source.len()).then_some(words)
}

#[cfg(test)]
mod tests;
