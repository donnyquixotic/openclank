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

/// Arguments that do not satisfy the tool's schema; the model is told only
/// to follow it, so no detail is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the arguments do not satisfy the tool's parameter schema")]
pub struct InvalidArguments;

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
    pub(super) fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["path", "offset", "limit"])?;
        Ok(Self {
            path: path(args)?.ok_or(InvalidArguments)?,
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
    pub(super) fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["pattern", "path"])?;
        Ok(Self {
            pattern: string(args, "pattern", MAX_PATTERN_CHARS)?.ok_or(InvalidArguments)?,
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
    pub(super) fn validate(args: &JsonObject) -> Result<Self, InvalidArguments> {
        only(args, &["pattern", "path", "glob", "ignore_case"])?;
        Ok(Self {
            pattern: string(args, "pattern", MAX_PATTERN_CHARS)?.ok_or(InvalidArguments)?,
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

/// Refuses any field outside `known`.
pub(super) fn only(args: &JsonObject, known: &[&str]) -> Result<(), InvalidArguments> {
    if args.keys().all(|key| known.contains(&key.as_str())) {
        Ok(())
    } else {
        Err(InvalidArguments)
    }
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
    match args.get(key) {
        None => Ok(None),
        Some(Value::String(text)) if !text.is_empty() && text.chars().count() <= max_chars => {
            Ok(Some(text.clone()))
        }
        Some(_) => Err(InvalidArguments),
    }
}

/// A whole-number field from 1 to `max`, if present. JSON Schema counts
/// any integral number as an integer, so `10`, `10.0` and `1e1` agree.
pub(super) fn integer(
    args: &JsonObject,
    key: &str,
    max: u32,
) -> Result<Option<u32>, InvalidArguments> {
    match args.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|number| u32::try_from(number).ok())
            .or_else(|| value.as_f64().and_then(integral))
            .filter(|number| (1..=max).contains(number))
            .map(Some)
            .ok_or(InvalidArguments),
    }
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
        Some(_) => Err(InvalidArguments),
    }
}
