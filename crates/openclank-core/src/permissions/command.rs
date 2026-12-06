//! Command text as the permission rules read it: split at the shell's
//! operators into the simple commands it runs, with leading variable
//! assignments and the wrappers that only change how a command runs set
//! aside. Commands inside subshells, substitutions and control-flow bodies
//! are kept apart, for deny and ask rules. This reader follows the common
//! shell syntax and nothing more; text it cannot follow is not a command
//! line, and the caller asks.

use std::borrow::Cow;

/// How deeply substitutions may nest before the text counts as unreadable.
const MAX_DEPTH: usize = 8;

/// The wrappers set aside before matching, which run the command after them.
const WRAPPERS: [&str; 5] = ["timeout", "time", "nice", "nohup", "stdbuf"];

/// Command text split into the simple commands it runs.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CommandLine {
    parts: Vec<Part>,
    nested: Vec<Part>,
    compound: bool,
}

/// One simple command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    assignments: Vec<String>,
    /// Whether an assignment's value expands, which can itself set a
    /// variable before the command is found: `CI=$((PATH=0))`.
    assignment_expands: bool,
    /// Whether a wrapper such as `timeout` was set aside.
    wrapped: bool,
    words: Vec<Word>,
}

/// One word of a command, quotes removed and expansions left as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    text: String,
    /// As in the command text, quotes and expansions kept.
    written: String,
    expanded: bool,
    /// Whether an unquoted `{` could start a brace expansion, such as
    /// `{a,b}` or `{1..3}`, turning the word into others the reader never
    /// sees.
    braced: bool,
    /// Whether an unquoted `*`, `?` or `[` could match file names, turning
    /// the word into names the reader never sees, an option among them.
    globbed: bool,
}

impl CommandLine {
    /// Reads `text`, or `None` when it uses syntax this reader does not
    /// follow: `case`, functions, `[[`, unbalanced quotes or brackets, and
    /// the like.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Lexer::new(text, 0).line().ok()
    }

    /// The commands joined at the top level by `&&`, `||`, `;`, `|`, `|&`,
    /// `&` and newlines, in order.
    #[must_use]
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// The commands inside subshells, substitutions and control-flow bodies.
    #[must_use]
    pub fn nested(&self) -> &[Part] {
        &self.nested
    }

    /// Whether the text holds something no allow rule covers: a redirect to
    /// a file, a substitution, a subshell, a here-document or control flow.
    /// Descriptor redirects such as `2>&1` and `/dev/null` targets do not
    /// count.
    #[must_use]
    pub const fn compound(&self) -> bool {
        self.compound
    }

    /// Every command, top level first.
    pub fn all(&self) -> impl Iterator<Item = &Part> {
        self.parts.iter().chain(&self.nested)
    }
}

impl Part {
    /// Whether a leading assignment's value holds an expansion.
    #[must_use]
    pub const fn assignment_expands(&self) -> bool {
        self.assignment_expands
    }

    /// Whether a wrapper such as `timeout` or `time` came before the words.
    #[must_use]
    pub const fn wrapped(&self) -> bool {
        self.wrapped
    }

    /// The names of the leading assignments, such as `RUST_LOG` in
    /// `RUST_LOG=debug cargo run`.
    #[must_use]
    pub fn assignments(&self) -> &[String] {
        &self.assignments
    }

    /// The words after the assignments and wrappers; the first is the
    /// program.
    #[must_use]
    pub fn words(&self) -> &[Word] {
        &self.words
    }

    /// The program, as written.
    #[must_use]
    pub fn program(&self) -> &str {
        self.words.first().map_or("", Word::text)
    }

    /// The words after the program.
    #[must_use]
    pub fn arguments(&self) -> &[Word] {
        self.words.get(1..).unwrap_or_default()
    }

    /// The words as the command text has them, joined by single spaces.
    #[must_use]
    pub fn written(&self) -> String {
        self.words
            .iter()
            .map(|word| word.written.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl Word {
    /// The word with its quotes removed; an expansion is left as written.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether an unquoted `{` could start a brace expansion.
    #[must_use]
    pub const fn braced(&self) -> bool {
        self.braced
    }

    /// Whether an unquoted `*`, `?` or `[` could match file names.
    #[must_use]
    pub const fn globbed(&self) -> bool {
        self.globbed
    }

    /// Whether the shell expands the word: a `$` expansion, a substitution
    /// or a leading `~`.
    #[must_use]
    pub const fn expanded(&self) -> bool {
        self.expanded
    }
}

impl Word {
    /// The word as the command text has it.
    pub(super) fn written(&self) -> &str {
        &self.written
    }

    /// A word read as `text` from `written` in the command, with nothing
    /// expanded.
    pub(super) const fn literal(text: String, written: String) -> Self {
        Self {
            text,
            written,
            expanded: false,
            braced: false,
            globbed: false,
        }
    }
}

/// The words of one plain command such as a rule's text, or `None` when it
/// holds anything but words.
pub(super) fn words(text: &str) -> Option<Vec<Word>> {
    let mut lexer = Lexer::new(text, 0);
    let tokens = lexer.tokens(false).ok()?;
    if lexer.compound || !lexer.nested.is_empty() {
        return None;
    }
    let raws = tokens
        .into_iter()
        .map(|token| match token {
            Token::Word(raw) => Some(raw),
            Token::End | Token::Open | Token::Close => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if raws.first().is_none_or(|raw| raw.assignment) {
        return None;
    }
    Some(raws.into_iter().map(|raw| raw.word).collect())
}

/// The plain commands `text` lists, separated by `;` or another operator,
/// or `None` when it holds anything but words between them.
pub(super) fn word_lists(text: &str) -> Option<Vec<Vec<Word>>> {
    let mut lexer = Lexer::new(text, 0);
    let tokens = lexer.tokens(false).ok()?;
    if lexer.compound || !lexer.nested.is_empty() {
        return None;
    }
    let mut lists = vec![Vec::new()];
    for token in tokens {
        match (token, lists.last_mut()) {
            (Token::Word(raw), Some(list)) if !(list.is_empty() && raw.assignment) => {
                list.push(raw.word);
            }
            (Token::End, Some(list)) if !list.is_empty() => lists.push(Vec::new()),
            (Token::End, _) => {}
            (Token::Word(_) | Token::Open | Token::Close, _) => return None,
        }
    }
    lists.retain(|list| !list.is_empty());
    (!lists.is_empty()).then_some(lists)
}

/// The word, and an option's value: what follows the first `=` in an
/// `--option=value`, or else the first `:` in PowerShell's
/// `-Parameter:value`, and every rest of a short option's cluster, since
/// any of its letters may take the rest as its value, as `-f.env` does.
/// Every check of what a word names reads it through this.
pub(super) fn values(word: &Word) -> impl Iterator<Item = &str> {
    let text = word.text();
    let value = text
        .starts_with('-')
        .then(|| text.split_once('=').or_else(|| text.split_once(':')))
        .flatten()
        .map(|(_, value)| value);
    let cluster = text
        .strip_prefix('-')
        .filter(|rest| !rest.starts_with('-'))
        .unwrap_or_default();
    let attached = cluster
        .char_indices()
        .skip(1)
        .map(move |(at, _)| &cluster[at..]);
    std::iter::once(text).chain(value).chain(attached)
}

/// `words` as a shell would read them back.
pub(super) fn join(words: &[Word]) -> String {
    words
        .iter()
        .map(|word| quote(&word.text))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `text` single-quoted unless every character is one a shell reads
/// literally.
fn quote(text: &str) -> Cow<'_, str> {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-+=:,./@%^".contains(c));
    if plain {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(format!("'{}'", text.replace('\'', r"'\''")))
    }
}

/// Text this reader does not follow.
#[derive(Debug)]
struct Unreadable;

/// A word as lexed, before it is known to be a command word.
#[derive(Debug)]
struct Raw {
    word: Word,
    /// No quoting and no expansion, so it can be a reserved word.
    plain: bool,
    /// Starts with an unquoted `NAME=` or `NAME+=`.
    assignment: bool,
}

#[derive(Debug)]
enum Token {
    Word(Raw),
    /// Any operator that ends a command: `&&`, `||`, `;`, `|`, `|&`, `&`
    /// or a newline.
    End,
    Open,
    Close,
}

/// A here-document whose body starts on the next line.
struct Heredoc {
    delimiter: String,
    strip_tabs: bool,
    /// A quoted delimiter keeps the body literal.
    literal: bool,
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
    nested: Vec<Part>,
    compound: bool,
    heredocs: Vec<Heredoc>,
}

impl Lexer {
    fn new(text: &str, depth: usize) -> Self {
        Self {
            chars: text.chars().collect(),
            pos: 0,
            depth,
            nested: Vec::new(),
            compound: false,
            heredocs: Vec::new(),
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    /// Whether the text continues with `text` here.
    fn at(&self, text: &str) -> bool {
        text.chars()
            .enumerate()
            .all(|(offset, c)| self.peek_at(offset) == Some(c))
    }

    /// Reads the whole text as a command line.
    fn line(mut self) -> Result<CommandLine, Unreadable> {
        let tokens = self.tokens(false)?;
        let mut line = grammar(&tokens)?;
        line.nested.append(&mut self.nested);
        line.compound |= self.compound;
        Ok(line)
    }

    /// Lexes to the end, or through the `)` that closes a substitution when
    /// `closing`.
    fn tokens(&mut self, closing: bool) -> Result<Vec<Token>, Unreadable> {
        let mut tokens = Vec::new();
        let mut open = 0usize;
        loop {
            while matches!(self.peek(), Some(' ' | '\t')) {
                self.pos += 1;
            }
            let Some(c) = self.peek() else {
                return if closing || open > 0 {
                    Err(Unreadable)
                } else {
                    Ok(tokens)
                };
            };
            match c {
                '\\' if self.peek_at(1) == Some('\n') => self.pos += 2,
                '#' => self.skip_to_line_end(),
                '\n' => {
                    self.pos += 1;
                    self.heredoc_bodies()?;
                    tokens.push(Token::End);
                }
                ';' | '&' | '|' => self.operator(&mut tokens)?,
                '(' => {
                    self.pos += 1;
                    open += 1;
                    tokens.push(Token::Open);
                }
                ')' if open == 0 && closing => {
                    self.pos += 1;
                    return Ok(tokens);
                }
                ')' => {
                    self.pos += 1;
                    open = open.checked_sub(1).ok_or(Unreadable)?;
                    tokens.push(Token::Close);
                }
                '<' | '>' if self.peek_at(1) == Some('(') => {
                    let raw = self.word()?;
                    tokens.push(Token::Word(raw));
                }
                '<' | '>' => self.redirect()?,
                _ if self.fd_redirect() => self.redirect()?,
                _ => {
                    let raw = self.word()?;
                    tokens.push(Token::Word(raw));
                }
            }
        }
    }

    fn skip_to_line_end(&mut self) {
        while self.peek().is_some_and(|c| c != '\n') {
            self.pos += 1;
        }
    }

    /// Reads `;`, `&` or `|` and what follows it.
    fn operator(&mut self, tokens: &mut Vec<Token>) -> Result<(), Unreadable> {
        let c = self.peek().ok_or(Unreadable)?;
        let next = self.peek_at(1);
        if c == '&' && next == Some('>') {
            return self.redirect();
        }
        self.pos += if next == Some(c) || (c == '|' && next == Some('&')) {
            2
        } else {
            1
        };
        tokens.push(Token::End);
        Ok(())
    }

    /// Whether digits here prefix a redirect, as `2` does in `2>&1`.
    fn fd_redirect(&mut self) -> bool {
        let digits = self.chars[self.pos..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        let redirect = digits > 0 && matches!(self.peek_at(digits), Some('<' | '>'));
        if redirect {
            self.pos += digits;
        }
        redirect
    }

    /// Reads a redirect and its target, noting one to a file or a
    /// here-document.
    fn redirect(&mut self) -> Result<(), Unreadable> {
        let operator = [
            "<<<", "<<-", "&>>", "<<", "<>", "<&", ">>", ">&", ">|", "&>", "<", ">",
        ]
        .into_iter()
        .find(|op| self.at(op))
        .ok_or(Unreadable)?;
        self.pos += operator.len();
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.pos += 1;
        }
        let target = self.word()?;
        let text = target.word.text.as_str();
        if text.is_empty() {
            return Err(Unreadable);
        }
        let descriptor = !target.word.expanded
            && (text == "/dev/null"
                || (matches!(operator, ">&" | "<&")
                    && text
                        .trim_end_matches('-')
                        .chars()
                        .all(|c| c.is_ascii_digit())));
        match operator {
            "<<" | "<<-" => {
                self.compound = true;
                self.heredocs.push(Heredoc {
                    delimiter: target.word.text,
                    strip_tabs: operator == "<<-",
                    literal: !target.plain,
                });
            }
            "<<<" => self.compound = true,
            _ => self.compound |= !descriptor,
        }
        Ok(())
    }

    /// Skips the bodies of the here-documents opened on the line just ended.
    fn heredoc_bodies(&mut self) -> Result<(), Unreadable> {
        for heredoc in std::mem::take(&mut self.heredocs) {
            loop {
                if self.peek().is_none() {
                    return Err(Unreadable);
                }
                let start = self.pos;
                self.skip_to_line_end();
                let line: String = self.chars[start..self.pos].iter().collect();
                self.pos = (self.pos + 1).min(self.chars.len());
                let line = if heredoc.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    &line
                };
                if line == heredoc.delimiter {
                    break;
                }
                if !heredoc.literal && (line.contains("$(") || line.contains('`')) {
                    return Err(Unreadable);
                }
            }
        }
        Ok(())
    }

    /// Reads one word up to a blank or an operator.
    fn word(&mut self) -> Result<Raw, Unreadable> {
        let start = self.pos;
        let mut raw = Raw {
            word: Word {
                text: String::new(),
                written: String::new(),
                expanded: false,
                braced: false,
                globbed: false,
            },
            plain: true,
            assignment: false,
        };
        // Whether every character so far is unquoted, as an assignment's
        // name must be.
        let mut bare = true;
        while let Some(c) = self.peek() {
            match c {
                '<' | '>' if self.peek_at(1) == Some('(') => self.substitution(&mut raw, 1)?,
                ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>' => break,
                '\\' => {
                    if self.peek_at(1) != Some('\n') {
                        raw.word.text.extend(self.peek_at(1));
                        raw.plain = false;
                    }
                    self.pos += 2;
                }
                '\'' => {
                    self.single_quoted(&mut raw.word.text)?;
                    raw.plain = false;
                }
                '"' => self.double_quoted(&mut raw)?,
                '$' => self.dollar(&mut raw, false)?,
                '`' => self.backtick(&mut raw)?,
                '=' if bare && is_name(raw.word.text.trim_end_matches('+')) => {
                    raw.assignment = true;
                    raw.word.text.push(c);
                    self.pos += 1;
                }
                _ => {
                    raw.word.expanded |= c == '~' && raw.word.text.is_empty();
                    raw.word.braced |= c == '{';
                    raw.word.globbed |= matches!(c, '*' | '?' | '[');
                    raw.word.text.push(c);
                    self.pos += 1;
                    continue;
                }
            }
            bare = false;
        }
        let written = self.chars.get(start..self.pos).ok_or(Unreadable)?;
        raw.word.written = written.iter().collect();
        raw.plain &= !raw.word.expanded;
        Ok(raw)
    }

    fn single_quoted(&mut self, text: &mut String) -> Result<(), Unreadable> {
        self.pos += 1;
        loop {
            let c = self.peek().ok_or(Unreadable)?;
            self.pos += 1;
            if c == '\'' {
                return Ok(());
            }
            text.push(c);
        }
    }

    fn double_quoted(&mut self, raw: &mut Raw) -> Result<(), Unreadable> {
        raw.plain = false;
        self.pos += 1;
        loop {
            match self.peek().ok_or(Unreadable)? {
                '"' => {
                    self.pos += 1;
                    return Ok(());
                }
                '\\' => {
                    let next = self.peek_at(1).ok_or(Unreadable)?;
                    if !matches!(next, '$' | '`' | '"' | '\\' | '\n') {
                        raw.word.text.push('\\');
                    }
                    if next != '\n' {
                        raw.word.text.push(next);
                    }
                    self.pos += 2;
                }
                '$' => self.dollar(raw, true)?,
                '`' => self.backtick(raw)?,
                c => {
                    raw.word.text.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    /// Reads an expansion starting with `$`.
    fn dollar(&mut self, raw: &mut Raw, quoted: bool) -> Result<(), Unreadable> {
        match (self.peek_at(1), self.peek_at(2)) {
            (Some('('), Some('(')) => self.bracketed(raw, '(', ')')?,
            (Some('('), _) => self.substitution(raw, 1)?,
            (Some('{'), _) => self.bracketed(raw, '{', '}')?,
            // `$[…]`, Bash's old arithmetic, can assign; it is not read.
            (Some('['), _) => return Err(Unreadable),
            // `$'…'` decodes escapes this reader does not follow.
            (Some('\''), _) if !quoted => return Err(Unreadable),
            (Some('"'), _) if !quoted => {
                self.pos += 1;
                return self.double_quoted(raw);
            }
            (Some(c), _) if c.is_ascii_alphanumeric() || "_@*#?$!-".contains(c) => {
                let length = if c.is_ascii_alphabetic() || c == '_' {
                    self.chars[self.pos + 1..]
                        .iter()
                        .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
                        .count()
                } else {
                    1
                };
                raw.word
                    .text
                    .extend(&self.chars[self.pos..=self.pos + length]);
                self.pos += length + 1;
            }
            _ => {
                raw.word.text.push('$');
                self.pos += 1;
                return Ok(());
            }
        }
        raw.word.expanded = true;
        Ok(())
    }

    /// Reads `${…}` or `$((…))`, which expand without running a command.
    fn bracketed(&mut self, raw: &mut Raw, open: char, close: char) -> Result<(), Unreadable> {
        let start = self.pos;
        self.pos += 1;
        let mut depth = 0usize;
        loop {
            let c = self.peek().ok_or(Unreadable)?;
            self.pos += 1;
            match c {
                '`' => return Err(Unreadable),
                '$' if self.peek() == Some('(') && open == '{' => return Err(Unreadable),
                '$' if self.peek() == Some('(') && self.peek_at(1) != Some('(') => {
                    return Err(Unreadable);
                }
                c if c == open => depth += 1,
                c if c == close => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        raw.word.text.extend(&self.chars[start..self.pos]);
        raw.word.expanded = true;
        Ok(())
    }

    /// Reads `$(…)`, `<(…)` or `>(…)`, whose commands are nested.
    fn substitution(&mut self, raw: &mut Raw, prefix: usize) -> Result<(), Unreadable> {
        if self.depth >= MAX_DEPTH {
            return Err(Unreadable);
        }
        let start = self.pos;
        self.pos += prefix + 1;
        self.depth += 1;
        let tokens = self.tokens(true)?;
        self.depth -= 1;
        self.nest(grammar(&tokens)?);
        raw.word.text.extend(&self.chars[start..self.pos]);
        raw.word.expanded = true;
        raw.plain = false;
        Ok(())
    }

    /// Reads a backquoted substitution.
    fn backtick(&mut self, raw: &mut Raw) -> Result<(), Unreadable> {
        if self.depth >= MAX_DEPTH {
            return Err(Unreadable);
        }
        let start = self.pos;
        self.pos += 1;
        let mut inner = String::new();
        loop {
            match self.peek().ok_or(Unreadable)? {
                '`' => break,
                '\\' if matches!(self.peek_at(1), Some('`' | '\\' | '$')) => {
                    inner.extend(self.peek_at(1));
                    self.pos += 2;
                }
                c => {
                    inner.push(c);
                    self.pos += 1;
                }
            }
        }
        self.pos += 1;
        self.nest(Self::new(&inner, self.depth + 1).line()?);
        raw.word.text.extend(&self.chars[start..self.pos]);
        raw.word.expanded = true;
        raw.plain = false;
        Ok(())
    }

    fn nest(&mut self, line: CommandLine) {
        self.nested.extend(line.parts);
        self.nested.extend(line.nested);
        self.compound = true;
    }
}

/// Whether `word` holds a character that starts brace or pathname
/// expansion, quoted or not.
pub(super) fn patterned(word: &Word) -> bool {
    word.text.contains(['*', '?', '[', '{'])
}

/// Whether `text` is a shell variable name.
fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Commands split at the operators outside brackets, sorted into the top
/// level and the nested.
fn grammar(tokens: &[Token]) -> Result<CommandLine, Unreadable> {
    let mut grammar = Grammar::default();
    let mut depth = 0usize;
    let mut start = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => depth += 1,
            Token::Close => depth = depth.checked_sub(1).ok_or(Unreadable)?,
            Token::End if depth == 0 => {
                grammar.command(&tokens[start..index])?;
                start = index + 1;
            }
            Token::End | Token::Word(_) => {}
        }
    }
    grammar.command(&tokens[start..])?;
    if grammar.blocks > 0 {
        return Err(Unreadable);
    }
    Ok(grammar.line)
}

#[derive(Default)]
struct Grammar {
    line: CommandLine,
    /// Control-flow blocks open at this point.
    blocks: usize,
}

impl Grammar {
    /// Reads the tokens of one command between operators.
    fn command(&mut self, mut tokens: &[Token]) -> Result<(), Unreadable> {
        let mut inside = self.blocks > 0;
        while let Some(token) = tokens.first() {
            match token {
                Token::Word(raw) if raw.plain => match self.keyword(&raw.word.text, tokens)? {
                    Keyword::Not => {}
                    Keyword::Body => inside = true,
                    Keyword::Skip => return Ok(()),
                    Keyword::Closed => {
                        return if tokens.len() == 1 {
                            Ok(())
                        } else {
                            Err(Unreadable)
                        };
                    }
                    Keyword::None => break,
                },
                Token::Open => return self.subshell(tokens),
                Token::Word(_) => break,
                Token::Close | Token::End => return Err(Unreadable),
            }
            tokens = &tokens[1..];
        }
        let raws = tokens
            .iter()
            .map(|token| match token {
                Token::Word(raw) => Ok(raw),
                Token::Open | Token::Close | Token::End => Err(Unreadable),
            })
            .collect::<Result<Vec<_>, _>>()?;
        if !raws.is_empty() {
            let part = Part::from_raw(&raws);
            if inside {
                self.line.nested.push(part);
            } else {
                self.line.parts.push(part);
            }
        }
        Ok(())
    }

    /// What a reserved word at the start of a command does.
    fn keyword(&mut self, word: &str, tokens: &[Token]) -> Result<Keyword, Unreadable> {
        let keyword = match word {
            "!" => return Ok(Keyword::Not),
            "if" | "while" | "until" | "{" => {
                self.blocks += 1;
                Keyword::Body
            }
            "then" | "elif" | "else" | "do" if self.blocks > 0 => Keyword::Body,
            "fi" | "done" | "}" if self.blocks > 0 => {
                self.blocks -= 1;
                Keyword::Closed
            }
            "for" | "select" if !tokens.iter().any(|t| matches!(t, Token::Open)) => {
                self.blocks += 1;
                Keyword::Skip
            }
            "then" | "elif" | "else" | "do" | "fi" | "done" | "}" | "for" | "select" | "case"
            | "esac" | "in" | "function" | "[[" | "]]" | "coproc" => return Err(Unreadable),
            _ => return Ok(Keyword::None),
        };
        self.line.compound = true;
        Ok(keyword)
    }

    /// Reads `( … )`, whose commands are nested.
    fn subshell(&mut self, tokens: &[Token]) -> Result<(), Unreadable> {
        let mut depth = 0usize;
        let close = tokens
            .iter()
            .position(|token| {
                match token {
                    Token::Open => depth += 1,
                    Token::Close => depth -= 1,
                    Token::Word(_) | Token::End => {}
                }
                depth == 0
            })
            .ok_or(Unreadable)?;
        if close + 1 != tokens.len() {
            return Err(Unreadable);
        }
        let inner = grammar(&tokens[1..close])?;
        self.line.nested.extend(inner.parts);
        self.line.nested.extend(inner.nested);
        self.line.compound = true;
        Ok(())
    }
}

/// What a reserved word at the start of a command means for the rest of it.
enum Keyword {
    /// `!`, which only negates the status.
    Not,
    /// Opens or continues a body; the command after it is nested.
    Body,
    /// `for` or `select`, whose words are not a command.
    Skip,
    /// Closes a body.
    Closed,
    None,
}

impl CommandLine {
    /// The command line of top-level `parts`, as a PowerShell command that
    /// is only parts gives one.
    pub(super) const fn of(parts: Vec<Part>) -> Self {
        Self {
            parts,
            nested: Vec::new(),
            compound: false,
        }
    }
}

impl Part {
    /// The part of `words`, with no assignment or wrapper before them.
    pub(super) const fn of(words: Vec<Word>) -> Self {
        Self {
            assignments: Vec::new(),
            assignment_expands: false,
            wrapped: false,
            words,
        }
    }

    /// The command these words form, its assignments and wrappers set
    /// aside. Assignments alone are a part with no words, since they change
    /// what later parts run.
    fn from_raw(raws: &[&Raw]) -> Self {
        let split = raws.iter().take_while(|raw| raw.assignment).count();
        let assignments = raws[..split]
            .iter()
            .filter_map(|raw| raw.word.text.split_once('='))
            .map(|(name, _)| name.trim_end_matches('+').to_owned())
            .collect();
        let assignment_expands = raws[..split].iter().any(|raw| raw.word.expanded);
        let mut words: Vec<Word> = raws[split..].iter().map(|raw| raw.word.clone()).collect();
        let mut wrapped_by = false;
        while let Some(skip) = wrapped(&words) {
            words.drain(..skip);
            wrapped_by = true;
        }
        Self {
            assignments,
            assignment_expands,
            wrapped: wrapped_by,
            words,
        }
    }
}

/// How many words a leading wrapper and its options take, when a command
/// follows them.
fn wrapped(words: &[Word]) -> Option<usize> {
    let wrapper = words.first().filter(|word| !word.expanded)?.text.as_str();
    if !WRAPPERS.contains(&wrapper) {
        return None;
    }
    let takes_value: &[&str] = match wrapper {
        "timeout" => &["-s", "-k", "--signal", "--kill-after"],
        "nice" => &["-n", "--adjustment"],
        "stdbuf" => &["-i", "-o", "-e", "--input", "--output", "--error"],
        _ => &[],
    };
    let mut skip = 1;
    while let Some(option) = words.get(skip).map(Word::text) {
        if option == "--" {
            skip += 1;
            break;
        }
        if !option.starts_with('-') || option == "-" {
            break;
        }
        skip += if takes_value.contains(&option) { 2 } else { 1 };
    }
    if wrapper == "timeout" {
        skip += 1;
    }
    // An expansion among the wrapper's words could name the command itself.
    let plain = words
        .get(1..skip)
        .is_some_and(|set| set.iter().all(|word| !word.expanded && !patterned(word)));
    (skip < words.len() && plain).then_some(skip)
}

#[cfg(test)]
mod tests;
