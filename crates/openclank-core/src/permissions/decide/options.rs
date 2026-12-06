//! The options the read-only commands that can also write or run another
//! program take without asking. Each list names what is safe, so an option
//! it doesn't name asks, an abbreviation of a long option included: GNU
//! tools take any unambiguous prefix, so `sort --o=x` is `--output`.

use crate::permissions::command::Word;

/// A command's safe options.
pub(super) struct Safe {
    /// Options taken alone, as `--reverse`, `-print` or `-L`; a GNU long
    /// option among them may carry an attached value, as `--iso-8601=date`.
    alone: &'static [&'static str],
    /// Options taking a value, attached with `=` or the next word.
    valued: &'static [&'static str],
    /// Single letters that may be clustered, as `-rn`.
    letters: &'static str,
    /// Single letters taking a value, the rest of the word or the next word.
    valued_letters: &'static str,
}

pub(super) const SORT: Safe = Safe {
    alone: &[
        "--reverse",
        "--numeric-sort",
        "--general-numeric-sort",
        "--human-numeric-sort",
        "--version-sort",
        "--month-sort",
        "--random-sort",
        "--unique",
        "--stable",
        "--check",
        "--merge",
        "--ignore-case",
        "--ignore-leading-blanks",
        "--ignore-nonprinting",
        "--dictionary-order",
        "--zero-terminated",
    ],
    valued: &["--key", "--field-separator"],
    letters: "bcCdfghiMmnRrsuVz",
    valued_letters: "kt",
};

pub(super) const TREE: Safe = Safe {
    alone: &[
        "--dirsfirst",
        "--noreport",
        "--gitignore",
        "--prune",
        "--matchdirs",
        "--ignore-case",
        "--du",
        "--si",
    ],
    // Unlike GNU tools, `tree` takes a letter's value from the next word
    // even within a cluster, so those letters stand alone.
    valued: &["-I", "-L", "-P", "--filelimit", "--charset", "--sort"],
    letters: "aAcCdDfFghilnNpqQrstuUvxJX",
    valued_letters: "",
};

pub(super) const RG: Safe = Safe {
    alone: &[
        "--hidden",
        "--no-ignore",
        "--follow",
        "--files",
        "--files-with-matches",
        "--files-without-match",
        "--count",
        "--count-matches",
        "--json",
        "--line-number",
        "--no-line-number",
        "--heading",
        "--no-heading",
        "--with-filename",
        "--no-filename",
        "--only-matching",
        "--ignore-case",
        "--smart-case",
        "--case-sensitive",
        "--fixed-strings",
        "--word-regexp",
        "--line-regexp",
        "--invert-match",
        "--multiline",
        "--vimgrep",
        "--column",
        "--stats",
        "--text",
        "--null",
        "--quiet",
        "--unrestricted",
        "--no-messages",
    ],
    valued: &[
        "--glob",
        "--iglob",
        "--ignore-file",
        "--type",
        "--type-not",
        "--regexp",
        "--file",
        "--after-context",
        "--before-context",
        "--context",
        "--max-count",
        "--max-depth",
        "--replace",
        "--sort",
        "--sortr",
        "--color",
    ],
    letters: "acFhHiIlLnNoqsSuUvwx0.",
    valued_letters: "ABCefgmMrtT",
};

pub(super) const FIND: Safe = Safe {
    alone: &[
        "-L",
        "-H",
        "-P",
        "-print",
        "-print0",
        "-ls",
        "-empty",
        "-depth",
        "-prune",
        "-xdev",
        "-mount",
        "-readable",
        "-writable",
        "-executable",
        "-true",
        "-false",
        "-not",
        "-and",
        "-or",
        "-a",
        "-o",
        "-daystart",
    ],
    valued: &[
        "-name",
        "-iname",
        "-path",
        "-ipath",
        "-wholename",
        "-iwholename",
        "-regex",
        "-iregex",
        "-type",
        "-maxdepth",
        "-mindepth",
        "-size",
        "-mtime",
        "-atime",
        "-ctime",
        "-mmin",
        "-amin",
        "-cmin",
        "-newer",
        "-perm",
        "-user",
        "-group",
        "-links",
        "-samefile",
        "-printf",
    ],
    letters: "",
    valued_letters: "",
};

pub(super) const FILE: Safe = Safe {
    alone: &[
        "--brief",
        "--mime",
        "--mime-type",
        "--mime-encoding",
        "--dereference",
        "--no-dereference",
        "--keep-going",
        "--extension",
        "--print0",
    ],
    valued: &["--separator", "--files-from"],
    letters: "bhikLN0",
    valued_letters: "fF",
};

pub(super) const DATE: Safe = Safe {
    // `-I` takes its value only attached, so it stands alone: in `-Id`,
    // `d` is its value, not `-d`.
    alone: &["-I", "--utc", "--universal", "--rfc-email", "--iso-8601"],
    valued: &["--date", "--reference", "--rfc-3339"],
    letters: "uR",
    valued_letters: "dr",
};

/// `rg` as PowerShell gives it, its words lowercased: a letter's case
/// can't be known, as `-F` and `-f` differ, so only long options run.
pub(super) const RG_IN_POWERSHELL: Safe = Safe {
    letters: "",
    valued_letters: "",
    ..RG
};

/// Whether every option among `arguments` is one of `safe`'s, with each
/// value a letter takes attached passing `attached`, and no word is a
/// glob, which could match a file named as an option. A word after `--`
/// is still read as an option, as `find` reads it.
pub(super) fn only_safe(arguments: &[Word], safe: &Safe, attached: impl Fn(&str) -> bool) -> bool {
    if arguments.iter().any(Word::globbed) {
        return false;
    }
    let mut words = arguments.iter().map(Word::text);
    while let Some(text) = words.next() {
        if !text.starts_with('-') || text == "-" || text == "--" {
            continue;
        }
        let value_next = if text.starts_with("--") {
            let (name, has_value) = text
                .split_once('=')
                .map_or((text, false), |(name, _)| (name, true));
            if safe.valued.contains(&name) {
                !has_value
            } else if safe.alone.contains(&name) {
                false
            } else {
                return false;
            }
        } else if safe.valued.contains(&text) {
            true
        } else if safe.alone.contains(&text) {
            false
        } else {
            match letters(&text[1..], safe) {
                Some(Cluster::Whole) => false,
                Some(Cluster::ValueNext) => true,
                Some(Cluster::Value(value)) if attached(value) => false,
                Some(Cluster::Value(_)) | None => return false,
            }
        };
        if value_next {
            words.next();
        }
    }
    true
}

/// How a cluster of safe single letters ends.
enum Cluster<'a> {
    Whole,
    /// Its last letter takes the next word as its value.
    ValueNext,
    /// A letter takes the rest of the cluster as its value.
    Value(&'a str),
}

/// How `cluster` ends, when each of its letters is safe; `None` when one
/// isn't.
fn letters<'a>(cluster: &'a str, safe: &Safe) -> Option<Cluster<'a>> {
    for (at, letter) in cluster.char_indices() {
        if safe.valued_letters.contains(letter) {
            let rest = &cluster[at + letter.len_utf8()..];
            return Some(if rest.is_empty() {
                Cluster::ValueNext
            } else {
                Cluster::Value(rest)
            });
        }
        if !safe.letters.contains(letter) {
            return None;
        }
    }
    Some(Cluster::Whole)
}
