use super::{Fixture, PathBuf, fs, io};

pub(super) fn root(fixture: &Fixture) -> io::Result<PathBuf> {
    fs::canonicalize(&fixture.scratch)
}

pub(super) fn effect_components(fixture: &Fixture) -> io::Result<Vec<&'static str>> {
    let root = root(fixture)?;
    let worktrees = root.join("data/bindings/worktrees").ancestors().count();
    let bindings = root.join("data/bindings").ancestors().count();
    let rules = root.join("data/rules").ancestors().count();
    Ok(std::iter::once("association-file")
        .chain(std::iter::repeat_n("association-parent", worktrees))
        .chain(std::iter::once("association-lock-file"))
        .chain(std::iter::repeat_n(
            "association-lock-parent",
            bindings + worktrees,
        ))
        .chain(std::iter::once("scope-lock-file"))
        .chain(std::iter::repeat_n(
            "scope-lock-parent",
            bindings + worktrees,
        ))
        .chain(std::iter::once("rules-file"))
        .chain(std::iter::repeat_n("rules-parent", rules))
        .collect())
}
