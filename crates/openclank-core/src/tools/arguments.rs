//! Validated arguments of the read tools: each value is constructible only
//! by its tool's validator, which agrees with the offered schema.

use serde_json::Value;

use crate::record::JsonObject;

/// The longest path argument, in characters, as JSON Schema counts them.
pub const MAX_PATH_CHARS: usize = 4096;

/// The longest search pattern, in characters.
pub const MAX_PATTERN_CHARS: usize = 1024;

/// The most lines one read returns, and its default.
pub const MAX_LINES: u32 = 2000;

/// The path a listing or search starts from when the call names none.
const ROOT: &str = ".";

/// Arguments that do not satisfy the tool's schema: the first argument
/// found wrong, and how, which the model is told.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{argument}` {problem}")]
pub struct InvalidArguments {
    /// The argument's name; a list item's is `items[2].status`.
    argument: String,
    problem: Problem,
}

impl InvalidArguments {
    pub(crate) fn new(argument: impl Into<String>, problem: Problem) -> Self {
        Self {
            argument: argument.into(),
            problem,
        }
    }
}

/// What is wrong with one argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Problem {
    #[error("is not an argument this tool takes")]
    Unknown,
    #[error("is required")]
    Required,
    /// Of the wrong JSON type; it holds the type wanted, with its article.
    #[error("must be {0}")]
    Type(&'static str),
    #[error("must be from {min} to {max}")]
    Range { min: u64, max: u64 },
    #[error("must not be empty")]
    Empty,
    #[error("must be at most {0} characters")]
    Chars(usize),
    #[error("must be at most {0} bytes")]
    Bytes(usize),
    #[error("must not contain a NUL character")]
    Nul,
    /// Not one of the values it holds, written out.
    #[error("must be one of {0}")]
    OneOf(&'static str),
    #[error("must have at most {0} items")]
    Items(usize),
}

/// A validated call of one read tool.
#[expect(missing_docs, reason = "each variant carries its tool's arguments")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadCall {
    Glob(GlobArgs),
    Grep(GrepArgs),
    List(ListArgs),
    Read(ReadArgs),
}

impl ReadCall {
    /// The path the call names, as the model wrote it.
    #[must_use]
    pub fn path(&self) -> &str {
        match self {
            Self::Glob(args) => args.path(),
            Self::Grep(args) => args.path(),
            Self::List(args) => args.path(),
            Self::Read(args) => args.path(),
        }
    }
}

/// A validated `read`: a path and a line range within [`MAX_LINES`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadArgs {
    path: String,
    offset: u32,
    limit: u32,
}

impl ReadArgs {
    /// The tool's name.
    pub const NAME: &str = "read";

    pub(super) fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["path", "offset", "limit"])?;
        Ok(Self {
            path: required(path(args)?, "path")?,
            offset: integer(args, "offset", u32::MAX)?.unwrap_or(1),
            limit: integer(args, "limit", MAX_LINES)?.unwrap_or(MAX_LINES),
        })
    }

    /// A read of the whole of `path`, as far as [`MAX_LINES`] reach.
    #[must_use]
    pub fn whole(path: &str) -> Self {
        Self {
            path: path.to_owned(),
            offset: 1,
            limit: MAX_LINES,
        }
    }

    /// As the model wrote it.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The first line to read, from 1.
    #[must_use]
    pub const fn offset(&self) -> u32 {
        self.offset
    }

    /// The most lines to read, from 1 to [`MAX_LINES`].
    #[must_use]
    pub const fn limit(&self) -> u32 {
        self.limit
    }
}

/// A validated `list`: the directory to list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListArgs {
    path: String,
}

impl ListArgs {
    /// The tool's name.
    pub const NAME: &str = "list";

    pub(super) fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["path"])?;
        Ok(Self {
            path: path(args)?.unwrap_or_else(|| ROOT.to_owned()),
        })
    }

    /// As the model wrote it; `.` when the call named none.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// A validated `glob`: a pattern and where to search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlobArgs {
    pattern: String,
    path: String,
}

impl GlobArgs {
    /// The tool's name.
    pub const NAME: &str = "glob";

    pub(super) fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["pattern", "path"])?;
        Ok(Self {
            pattern: required(string(args, "pattern", MAX_PATTERN_CHARS)?, "pattern")?,
            path: path(args)?.unwrap_or_else(|| ROOT.to_owned()),
        })
    }

    /// A glob in `.gitignore` syntax, unchecked: whether it compiles is the
    /// search's to report.
    #[must_use]
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// As the model wrote it; `.` when the call named none.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// A validated `grep`: a pattern, where to search, which files, and whether
/// case counts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrepArgs {
    pattern: String,
    path: String,
    glob: Option<String>,
    ignore_case: bool,
}

impl GrepArgs {
    /// The tool's name.
    pub const NAME: &str = "grep";

    pub(super) fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["pattern", "path", "glob", "ignore_case"])?;
        Ok(Self {
            pattern: required(string(args, "pattern", MAX_PATTERN_CHARS)?, "pattern")?,
            path: path(args)?.unwrap_or_else(|| ROOT.to_owned()),
            glob: string(args, "glob", MAX_PATTERN_CHARS)?,
            ignore_case: boolean(args, "ignore_case")?.unwrap_or(false),
        })
    }

    /// The glob a searched file must match, if any.
    #[must_use]
    pub fn glob(&self) -> Option<&str> {
        self.glob.as_deref()
    }

    /// A regular expression, unchecked: whether it compiles is the search's
    /// to report.
    #[must_use]
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// As the model wrote it; `.` when the call named none.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether lines match without regard to case.
    #[must_use]
    pub const fn ignore_case(&self) -> bool {
        self.ignore_case
    }
}

/// Refuses any field outside `known`, naming the first.
pub(super) fn only(args: &JsonObject, known: &[&str]) -> Result<(), InvalidArguments> {
    match args.keys().find(|key| !known.contains(&key.as_str())) {
        Some(unknown) => Err(InvalidArguments::new(unknown, Problem::Unknown)),
        None => Ok(()),
    }
}

/// `value`, or the argument `key` is required.
pub(super) fn required<T>(value: Option<T>, key: &str) -> Result<T, InvalidArguments> {
    value.ok_or_else(|| InvalidArguments::new(key, Problem::Required))
}

pub(super) fn path(args: &JsonObject) -> Result<Option<String>, InvalidArguments> {
    string(args, "path", MAX_PATH_CHARS)
}

/// A string field of 1 to `max_chars` characters, if present.
pub(super) fn string(
    args: &JsonObject,
    key: &str,
    max_chars: usize,
) -> Result<Option<String>, InvalidArguments> {
    let problem = match args.get(key) {
        None => return Ok(None),
        Some(Value::String(text)) if text.is_empty() => Problem::Empty,
        Some(Value::String(text)) if text.chars().count() > max_chars => Problem::Chars(max_chars),
        Some(Value::String(text)) => return Ok(Some(text.clone())),
        Some(_) => Problem::Type("a string"),
    };
    Err(InvalidArguments::new(key, problem))
}

/// A whole-number field from 1 to `max`, if present. JSON Schema counts
/// any integral number as an integer, so `10`, `10.0` and `1e1` agree.
pub(super) fn integer(
    args: &JsonObject,
    key: &str,
    max: u32,
) -> Result<Option<u32>, InvalidArguments> {
    let Some(value) = args.get(key) else {
        return Ok(None);
    };
    if value.as_f64().is_none_or(|number| number.fract() != 0.0) {
        return Err(InvalidArguments::new(key, Problem::Type("an integer")));
    }
    value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .or_else(|| value.as_f64().and_then(integral))
        .filter(|number| (1..=max).contains(number))
        .map(Some)
        .ok_or_else(|| {
            InvalidArguments::new(
                key,
                Problem::Range {
                    min: 1,
                    max: max.into(),
                },
            )
        })
}

/// `number` as a `u32` when it is a whole number in range.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a whole number checked to lie within the range of u32 converts exactly"
)]
fn integral(number: f64) -> Option<u32> {
    if number.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&number) {
        Some(number as u32)
    } else {
        None
    }
}

fn boolean(args: &JsonObject, key: &str) -> Result<Option<bool>, InvalidArguments> {
    match args.get(key) {
        None => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(InvalidArguments::new(key, Problem::Type("true or false"))),
    }
}
