//! PowerShell command text as the permission rules read it. A plain
//! command, programs and literal words joined by `;`, `|`, `&&`, `||` or
//! newlines, is split into parts the rules decide as they decide a bash
//! command's. Names are compared without case: each word is read in lower
//! case, `.exe`, `.cmd`, `.bat` and `.com` are dropped from the program, and
//! PowerShell's built-in aliases read as their cmdlet. Text with anything
//! else in it is not followed: only its words are searched, wherever they
//! stand, for the words of deny and ask rules, `git push` and secret names.

use super::command::{CommandLine, Part, Word};
use super::rules::Rule;

/// What the rules can read in a PowerShell command.
pub(super) enum Reading {
    Plain(CommandLine),
    /// Text the reader doesn't follow, as runs of words between the
    /// characters that could end a command, every word read in lower case.
    Opaque(Vec<Vec<Word>>),
}

/// Reads `text` as PowerShell.
pub(super) fn read(text: &str) -> Reading {
    plain(text).map_or_else(|| Reading::Opaque(runs(text)), Reading::Plain)
}

/// Whether `part`, a PowerShell command's, starts with `rule`'s words, its
/// program read as a program is.
pub(super) fn matches(rule: &Rule, part: &Part) -> bool {
    let words = rule.words();
    part.words().len() >= words.len()
        && words
            .iter()
            .zip(part.words())
            .enumerate()
            .all(|(at, (rule, word))| {
                let rule = if at == 0 {
                    program(rule.text())
                } else {
                    rule.text().to_lowercase()
                };
                rule == word.text()
            })
}

/// Every part that starts at a word of `runs`, as the whole-text search
/// reads them.
pub(super) fn every_start(runs: &[Vec<Word>]) -> impl Iterator<Item = Part> {
    runs.iter().flat_map(|run| {
        (0..run.len()).map(|start| {
            let mut words = run[start..].to_vec();
            let first = &words[0];
            words[0] = Word::literal(program(first.text()), first.text().to_owned());
            Part::of(words)
        })
    })
}

/// The cmdlet or program `name` runs, in lower case: an alias as its
/// cmdlet, and a program without `.exe`, `.cmd`, `.bat` or `.com`.
pub(super) fn program(name: &str) -> String {
    let lower = name.to_lowercase();
    let bare = [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|extension| {
            lower
                .strip_suffix(extension)
                .filter(|rest| !rest.is_empty())
        })
        .unwrap_or(&lower);
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == bare)
        .map_or(bare, |(_, cmdlet)| cmdlet)
        .to_owned()
}

/// The program's name without its directory.
pub(super) fn basename(program: &str) -> &str {
    program.rsplit(['/', '\\']).next().unwrap_or(program)
}

/// Whether `word` names nothing a read-only command asks for: no drive, no
/// stream, no provider such as `HKLM:` and no network path, nothing from
/// a root or `~`, no `..` and no wildcard.
pub(super) fn local_literal(word: &Word) -> bool {
    let text = word.text();
    !text.contains([':', '*', '?', '[', ']'])
        && !text.starts_with(['\\', '/', '~'])
        && !text.split(['\\', '/']).any(|part| part == "..")
}

/// What the built-in deny list refuses in `part`, a PowerShell command's,
/// if anything.
pub(super) fn built_in_denial(part: &Part) -> Option<&'static str> {
    let arguments = part.arguments();
    match basename(part.program()) {
        "remove-item" if removes_root(arguments) => {
            Some("removing a drive or your profile folder recursively")
        }
        "format" | "format-volume" | "clear-disk" => Some("formatting or clearing a disk"),
        "git" if super::decide::force_push(arguments) => Some("force pushes"),
        _ => None,
    }
}

/// Whether `Remove-Item`, or `rd /s`, is told to remove a drive's root or
/// your profile folder recursively, a target given alone or as a
/// `-Parameter:value`'s value.
fn removes_root(arguments: &[Word]) -> bool {
    let profile = std::env::home_dir().map(|home| home.display().to_string().to_lowercase());
    let (mut recursive, mut root) = (false, false);
    for text in arguments.iter().map(Word::text) {
        let (name, value) = match text.split_once(':') {
            Some((name, value)) if name.starts_with('-') => (Some(name), Some(value)),
            _ if text.starts_with('-') => (Some(text), None),
            _ => (None, Some(text)),
        };
        recursive |= text == "/s"
            || name.is_some_and(|name| name.len() >= 2 && "-recurse".starts_with(name));
        root |=
            value.is_some_and(|target| target != "/s" && names_root(target, profile.as_deref()));
    }
    recursive && root
}

/// Whether `text` names a drive's root, `~` or the `profile` folder.
fn names_root(text: &str, profile: Option<&str>) -> bool {
    let target = text.trim_end_matches(['\\', '/', '*']);
    let drive = target.len() == 2 && target.ends_with(':');
    (target.is_empty() && text.starts_with(['\\', '/']))
        || target == "~"
        || drive
        || profile.is_some_and(|home| home.trim_end_matches(['\\', '/']) == target)
}

/// The name a version check looks for on the `PATH`: the program as it was
/// written, an extension included, so the check finds what PowerShell
/// runs; `None` for an alias, which runs a cmdlet, or a quoted name.
pub(super) fn located_name(part: &Part) -> Option<String> {
    let written = part.words().first()?.written();
    let name = written.to_lowercase();
    let alias = ALIASES.iter().any(|(alias, _)| *alias == name);
    (!alias && !written.contains(['\'', '"'])).then_some(name)
}

/// Keywords that start a statement a plain command never holds.
const KEYWORDS: [&str; 26] = [
    "begin",
    "break",
    "catch",
    "class",
    "continue",
    "data",
    "do",
    "dynamicparam",
    "else",
    "elseif",
    "end",
    "enum",
    "exit",
    "filter",
    "finally",
    "for",
    "foreach",
    "function",
    "if",
    "param",
    "process",
    "return",
    "switch",
    "throw",
    "trap",
    "try",
];

/// The command's parts, when it is plain.
fn plain(text: &str) -> Option<CommandLine> {
    let mut lexer = Lexer {
        chars: text.chars().peekable(),
        parts: vec![Vec::new()],
        word: None,
    };
    lexer.run()?;
    // A keyword is read as written: `foreach` is one, and an alias too.
    if lexer.parts.iter().any(|words| {
        words
            .first()
            .is_some_and(|first| KEYWORDS.contains(&first.text()))
    }) {
        return None;
    }
    let parts: Vec<Part> = lexer
        .parts
        .into_iter()
        .filter(|words| !words.is_empty())
        .map(|mut words| {
            let first = &words[0];
            words[0] = Word::literal(program(first.text()), first.written().to_owned());
            Part::of(words)
        })
        .collect();
    parts.iter().all(followed).then(|| CommandLine::of(parts))
}

/// Whether a plain part runs only what its words say: no dot-sourcing, no
/// `Invoke-Expression`, no encoded command and no `--%`, after which
/// PowerShell stops reading arguments.
fn followed(part: &Part) -> bool {
    let program = part.program();
    let encoded = matches!(program, "powershell" | "pwsh")
        && part
            .arguments()
            .iter()
            .any(|word| encoded_command(word.text()));
    program != "."
        && program != "invoke-expression"
        && !encoded
        && part.words().iter().all(|word| word.text() != "--%")
}

/// Whether `option` names PowerShell's `-EncodedCommand`, which it accepts
/// shortened to any prefix from `-e` and spelled `-ec`.
fn encoded_command(option: &str) -> bool {
    let Some(name) = option.strip_prefix('-') else {
        return false;
    };
    name == "ec" || (!name.is_empty() && "encodedcommand".starts_with(name))
}

/// Reads a command's words into parts, giving up at anything a plain
/// command doesn't hold.
struct Lexer<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    parts: Vec<Vec<Word>>,
    /// The word being read: its text in lower case, and as written.
    word: Option<(String, String)>,
}

impl Lexer<'_> {
    fn run(&mut self) -> Option<()> {
        while let Some(c) = self.chars.next() {
            match c {
                ' ' | '\t' => self.end_word(),
                '\n' | '\r' | ';' => self.end_part(),
                '|' => {
                    self.chars.next_if_eq(&'|');
                    self.end_part();
                }
                '&' if self.chars.next_if_eq(&'&').is_some() => self.end_part(),
                '\'' => self.single_quoted()?,
                '"' => self.double_quoted()?,
                '>' => self.redirect()?,
                '#' | '[' if self.word.is_none() => return None,
                '$' | '@' | '(' | ')' | '{' | '}' | '`' | '<' | '&' | ',' => return None,
                c => self.push(c, c),
            }
        }
        self.end_part();
        Some(())
    }

    /// Adds `text` to the word's text and `written` to how it was written.
    fn push(&mut self, text: char, written: char) {
        let (read, as_written) = self.word.get_or_insert_default();
        read.extend(text.to_lowercase());
        as_written.push(written);
    }

    fn end_word(&mut self) {
        if let (Some((text, written)), Some(part)) = (self.word.take(), self.parts.last_mut()) {
            part.push(Word::literal(text, written));
        }
    }

    fn end_part(&mut self) {
        self.end_word();
        self.parts.push(Vec::new());
    }

    /// A `'…'` string, where `''` is a quote.
    fn single_quoted(&mut self) -> Option<()> {
        self.word.get_or_insert_default().1.push('\'');
        loop {
            match self.chars.next()? {
                '\'' if self.chars.next_if_eq(&'\'').is_some() => self.push('\'', '\''),
                '\'' => {
                    self.word.get_or_insert_default().1.push('\'');
                    return Some(());
                }
                c => self.push(c, c),
            }
        }
    }

    /// A `"…"` string with nothing in it to expand, where `""` is a quote.
    fn double_quoted(&mut self) -> Option<()> {
        self.word.get_or_insert_default().1.push('"');
        loop {
            match self.chars.next()? {
                '"' if self.chars.next_if_eq(&'"').is_some() => self.push('"', '"'),
                '"' => {
                    self.word.get_or_insert_default().1.push('"');
                    return Some(());
                }
                '$' | '`' => return None,
                c => self.push(c, c),
            }
        }
    }

    /// A redirect that writes no file: `2>&1`, or a stream sent to `$null`.
    fn redirect(&mut self) -> Option<()> {
        // A stream number written against the `>` belongs to the redirect.
        if let Some((text, _)) = &self.word {
            if !matches!(text.as_str(), "1" | "2" | "3" | "4" | "5" | "6" | "*") {
                return None;
            }
            self.word = None;
        }
        if self.chars.next_if_eq(&'&').is_some() {
            return self.chars.next_if(|c| matches!(c, '1' | '2')).map(drop);
        }
        self.chars.next_if_eq(&'>');
        while self.chars.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
        let target: String = "$null"
            .chars()
            .map_while(|expected| self.chars.next_if(|c| c.eq_ignore_ascii_case(&expected)))
            .collect();
        let ends = self
            .chars
            .peek()
            .is_none_or(|c| c.is_whitespace() || matches!(c, ';' | '|'));
        (target.len() == "$null".len() && ends).then_some(())
    }
}

/// The text's words, in lower case with quotes and backticks removed and
/// a comma's names apart, split into runs at every character that could end
/// or open a command; a line a backtick continues stays one.
fn runs(text: &str) -> Vec<Vec<Word>> {
    let joined = text.replace("`\r\n", " ").replace("`\n", " ");
    joined
        .split(|c: char| {
            matches!(
                c,
                ';' | '|' | '&' | '{' | '}' | '(' | ')' | '\n' | '\r' | '@'
            )
        })
        .map(|run| {
            run.split(|c: char| c.is_whitespace() || c == ',')
                .map(|word| {
                    let text: String = word
                        .chars()
                        .filter(|c| !matches!(c, '\'' | '"' | '`'))
                        .flat_map(char::to_lowercase)
                        .collect();
                    Word::literal(text, word.to_owned())
                })
                .filter(|word| !word.text().is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|run| !run.is_empty())
        .collect()
}

/// PowerShell's built-in aliases on Windows, PowerShell 7's with Windows
/// PowerShell 5.1's own, and the cmdlet or function each runs, in lower
/// case.
const ALIASES: [(&str, &str); 158] = [
    ("%", "foreach-object"),
    ("?", "where-object"),
    ("ac", "add-content"),
    ("asnp", "add-pssnapin"),
    ("cat", "get-content"),
    ("cd", "set-location"),
    ("chdir", "set-location"),
    ("clc", "clear-content"),
    ("clear", "clear-host"),
    ("clhy", "clear-history"),
    ("cli", "clear-item"),
    ("clp", "clear-itemproperty"),
    ("cls", "clear-host"),
    ("clv", "clear-variable"),
    ("cnsn", "connect-pssession"),
    ("compare", "compare-object"),
    ("copy", "copy-item"),
    ("cp", "copy-item"),
    ("cpi", "copy-item"),
    ("cpp", "copy-itemproperty"),
    ("curl", "invoke-webrequest"),
    ("cvpa", "convert-path"),
    ("dbp", "disable-psbreakpoint"),
    ("del", "remove-item"),
    ("diff", "compare-object"),
    ("dir", "get-childitem"),
    ("dnsn", "disconnect-pssession"),
    ("ebp", "enable-psbreakpoint"),
    ("echo", "write-output"),
    ("epal", "export-alias"),
    ("epcsv", "export-csv"),
    ("epsn", "export-pssession"),
    ("erase", "remove-item"),
    ("etsn", "enter-pssession"),
    ("exsn", "exit-pssession"),
    ("fc", "format-custom"),
    ("fhx", "format-hex"),
    ("fl", "format-list"),
    ("foreach", "foreach-object"),
    ("ft", "format-table"),
    ("fw", "format-wide"),
    ("gal", "get-alias"),
    ("gbp", "get-psbreakpoint"),
    ("gc", "get-content"),
    ("gcb", "get-clipboard"),
    ("gci", "get-childitem"),
    ("gcm", "get-command"),
    ("gcs", "get-pscallstack"),
    ("gdr", "get-psdrive"),
    ("gerr", "get-error"),
    ("ghy", "get-history"),
    ("gi", "get-item"),
    ("gin", "get-computerinfo"),
    ("gjb", "get-job"),
    ("gl", "get-location"),
    ("gm", "get-member"),
    ("gmo", "get-module"),
    ("gp", "get-itemproperty"),
    ("gps", "get-process"),
    ("gpv", "get-itempropertyvalue"),
    ("group", "group-object"),
    ("gsn", "get-pssession"),
    ("gsnp", "get-pssnapin"),
    ("gsv", "get-service"),
    ("gtz", "get-timezone"),
    ("gu", "get-unique"),
    ("gv", "get-variable"),
    ("gwmi", "get-wmiobject"),
    ("h", "get-history"),
    ("history", "get-history"),
    ("icm", "invoke-command"),
    ("iex", "invoke-expression"),
    ("ihy", "invoke-history"),
    ("ii", "invoke-item"),
    ("ipal", "import-alias"),
    ("ipcsv", "import-csv"),
    ("ipmo", "import-module"),
    ("ipsn", "import-pssession"),
    ("irm", "invoke-restmethod"),
    ("ise", "powershell_ise"),
    ("iwmi", "invoke-wmimethod"),
    ("iwr", "invoke-webrequest"),
    ("kill", "stop-process"),
    ("lp", "out-printer"),
    ("ls", "get-childitem"),
    ("man", "help"),
    ("md", "mkdir"),
    ("measure", "measure-object"),
    ("mi", "move-item"),
    ("mount", "new-psdrive"),
    ("move", "move-item"),
    ("mp", "move-itemproperty"),
    ("mv", "move-item"),
    ("nal", "new-alias"),
    ("ndr", "new-psdrive"),
    ("ni", "new-item"),
    ("nmo", "new-module"),
    ("npssc", "new-pssessionconfigurationfile"),
    ("nsn", "new-pssession"),
    ("nv", "new-variable"),
    ("ogv", "out-gridview"),
    ("oh", "out-host"),
    ("popd", "pop-location"),
    ("ps", "get-process"),
    ("pushd", "push-location"),
    ("pwd", "get-location"),
    ("r", "invoke-history"),
    ("rbp", "remove-psbreakpoint"),
    ("rcjb", "receive-job"),
    ("rcsn", "receive-pssession"),
    ("rd", "remove-item"),
    ("rdr", "remove-psdrive"),
    ("ren", "rename-item"),
    ("ri", "remove-item"),
    ("rjb", "remove-job"),
    ("rm", "remove-item"),
    ("rmdir", "remove-item"),
    ("rmo", "remove-module"),
    ("rni", "rename-item"),
    ("rnp", "rename-itemproperty"),
    ("rp", "remove-itemproperty"),
    ("rsn", "remove-pssession"),
    ("rsnp", "remove-pssnapin"),
    ("rujb", "resume-job"),
    ("rv", "remove-variable"),
    ("rvpa", "resolve-path"),
    ("rwmi", "remove-wmiobject"),
    ("sajb", "start-job"),
    ("sal", "set-alias"),
    ("saps", "start-process"),
    ("sasv", "start-service"),
    ("sbp", "set-psbreakpoint"),
    ("sc", "set-content"),
    ("scb", "set-clipboard"),
    ("select", "select-object"),
    ("set", "set-variable"),
    ("shcm", "show-command"),
    ("si", "set-item"),
    ("sl", "set-location"),
    ("sleep", "start-sleep"),
    ("sls", "select-string"),
    ("sort", "sort-object"),
    ("sp", "set-itemproperty"),
    ("spjb", "stop-job"),
    ("spps", "stop-process"),
    ("spsv", "stop-service"),
    ("start", "start-process"),
    ("stz", "set-timezone"),
    ("sujb", "suspend-job"),
    ("sv", "set-variable"),
    ("swmi", "set-wmiinstance"),
    ("tee", "tee-object"),
    ("trcm", "trace-command"),
    ("type", "get-content"),
    ("wget", "invoke-webrequest"),
    ("where", "where-object"),
    ("wjb", "wait-job"),
    ("write", "write-output"),
];

#[cfg(test)]
mod tests;
