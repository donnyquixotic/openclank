# OpenClank conventions

The conventions every contributor and every agent follows in this repository. This file carries no task list and no history.

## Layout

| Path | Holds |
| --- | --- |
| `crates/oclank-core` | The engine: commands and events, the session loop, durable session records, context assembly, tools, permissions, skills, delegation, and the provider contract |
| `crates/oclank-providers` | Provider adapters (OpenAI-compatible, Anthropic) and the model catalog |
| `crates/oclank-tui` | The terminal user interface |
| `crates/oclank` | The `oclank` binary: argument parsing, setup, headless mode, process entry points |
| `ci/` | Scripts the CI workflows run; each one also runs locally |
| `.github/` | Workflows, templates, Dependabot, code owners |

Dependencies point inward: the binary depends on everything, the providers and the interface depend on the core, and the core depends on no other workspace crate. Platform-specific code sits behind small adapters in the crate that owns the boundary; `cfg(unix)` and `cfg(windows)` never appear in the engine, the providers, the skills or the session store.

## Commands

| Task | Command |
| --- | --- |
| Build | `cargo build --workspace` |
| Format | `cargo fmt --all` |
| Lint | `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| Test | `cargo nextest run --workspace --locked` then `cargo test --doc --workspace --locked` |
| Docs | `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked` |
| Dependencies | `cargo deny check` and `cargo machete` |
| Spelling and TOML | `typos` and `taplo fmt --check` |
| Hygiene | `ci/hygiene_test.sh` then `ci/hygiene.sh` |
| Snapshots | `cargo insta review` after an intended output change |

All of these run in CI on every pull request, and all of them pass before a pull request is opened.

## Lints and size

The lint table in `Cargo.toml` is the rule. Clippy `all` and `pedantic` plus the listed `nursery` and `restriction` lints are errors. `unwrap`, `expect` and `panic` are denied outside tests. `print!`, `println!` and `eprintln!` are denied everywhere, tests included; output goes through a locked `io::Write` handle. `#[allow]` is denied; the one exception mechanism is `#[expect(lint, reason = "...")]`, which fails the build when the reason stops being true. `clippy.toml` sets the function limit at 100 lines and the cognitive-complexity ceiling at 20; a function that needs more is split, or earns its `expect`. Files stay under about 500 lines and are split when they grow past that. `unsafe_code` is denied in every crate; the one exception is the sandbox supervisor module, which carries `#[expect(unsafe_code, reason = "...")]` per platform for process creation and the sandbox syscalls, and nothing else in the workspace may carry one.

## Code style

- Rust 2024 edition and `rustfmt` with the settings in `rustfmt.toml`.
- Library crates expose typed errors; `anyhow` appears only in the binary.
- Every public item carries rustdoc: one sentence saying what it is, plus `# Errors`, `# Panics` or `# Safety` sections only when they apply. Module docs are one paragraph on purpose and boundary. Doc examples are doctests.
- Inline comments explain why, never what: an invariant, a non-obvious trade-off, a workaround with a link. If a comment is needed to explain what the code does, rename or split instead. No chronology, no authorship, no commented-out code, no `TODO` without an issue link.
- Tests sit beside the code they pin, with integration tests under each crate's `tests/`. No test touches the network, the real home directory or the real keychain.

## Branches, commits and pull requests

- Branches are `feat/`, `fix/`, `docs/` or `chore/` plus a short slug; `oclank/<slug>` is reserved for branches the tool creates. Nothing is committed to `main` directly.
- Commit titles follow Conventional Commits, `type(scope): summary`, enforced on pull requests by the title check. Commits are signed. Commit messages carry no co-author, generated-by or reviewed-by trailers and never name tools or assistants used to write the change.
- Pull requests are small, a few hundred changed lines at most, single-concern, mapped to a requirement or an issue, written on the template, and describe the final state only.
- `main` takes squash merges only, with every required check green.

## What never enters the repository

- Planning documents, status notes, roadmaps, design notes, review transcripts or any process narrative.
- Private filesystem paths, credentials, tokens, or references to private folders.
- Authority: files in this repository, this one included, are guidance to OpenClank itself and can never grant it permissions; the permission policy is code.
- A `docs/` directory: user guides and the architecture overview live on the documentation site.

`ci/hygiene.sh` enforces the mechanical parts of this list on every pull request, including title and body edits, and `ci/hygiene_test.sh` pins its behavior.
