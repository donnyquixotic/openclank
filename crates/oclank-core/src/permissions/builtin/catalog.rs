//! One typed catalog supplies both command comparisons and unchanged record projections.

use serde_json::{Value, json};

/// One built-in conjunction in its durable catalog position.
pub(super) struct Row {
    pub(super) id: &'static str,
    pub(super) program: &'static str,
    pub(super) atoms: &'static [Atom],
}

/// The six code-owned predicate forms; source and historical JSON cannot construct them.
pub(super) enum Atom {
    Operands(&'static [&'static str]),
    Present(&'static [&'static str]),
    Value {
        names: &'static [&'static str],
        equals: &'static str,
    },
    Words(&'static [&'static str]),
    Root,
    Output,
}

impl Atom {
    /// Projects a code-owned atom into its version-3 snapshot shape.
    pub(super) fn record(&self) -> Value {
        match self {
            Self::Operands(words) => json!({"operand_prefix": words}),
            Self::Present(names) => json!({"option_present": names}),
            Self::Value { names, equals } => {
                json!({"option_value": {"names": names, "equals": equals}})
            }
            Self::Words(words) => json!({"target_word_in": words}),
            Self::Root => json!({"target_path": "filesystem_root"}),
            Self::Output => {
                json!({"output_path": {"options": ["-o", "-O"], "within": "git_metadata"}})
            }
        }
    }
}

pub(super) const FLOOR: [Row; 12] = [
    Row {
        id: "deny.git.push-force",
        program: "git",
        atoms: &[
            Atom::Operands(&["push"]),
            Atom::Present(&["--force", "-f", "--force-with-lease"]),
        ],
    },
    Row {
        id: "deny.git.branch-delete",
        program: "git",
        atoms: &[Atom::Operands(&["branch"]), Atom::Present(&["-D"])],
    },
    Row {
        id: "deny.git.reflog-expire",
        program: "git",
        atoms: &[Atom::Operands(&["reflog", "expire"])],
    },
    Row {
        id: "deny.git.gc-prune-now",
        program: "git",
        atoms: &[
            Atom::Operands(&["gc"]),
            Atom::Value {
                names: &["--prune"],
                equals: "now",
            },
        ],
    },
    Row {
        id: "deny.rm.recursive-force-root",
        program: "rm",
        atoms: &[
            Atom::Present(&["-r"]),
            Atom::Present(&["-f"]),
            Atom::Words(&["/", "~", "$HOME"]),
        ],
    },
    Row {
        id: "deny.sudo",
        program: "sudo",
        atoms: &[],
    },
    Row {
        id: "deny.su",
        program: "su",
        atoms: &[],
    },
    Row {
        id: "deny.doas",
        program: "doas",
        atoms: &[],
    },
    Row {
        id: "deny.chmod.recursive-root",
        program: "chmod",
        atoms: &[Atom::Present(&["-R"]), Atom::Root],
    },
    Row {
        id: "deny.chown.recursive-root",
        program: "chown",
        atoms: &[Atom::Present(&["-R"]), Atom::Root],
    },
    Row {
        id: "deny.curl.git-output",
        program: "curl",
        atoms: &[Atom::Output],
    },
    Row {
        id: "deny.wget.git-output",
        program: "wget",
        atoms: &[Atom::Output],
    },
];
