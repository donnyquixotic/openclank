# OpenClank conventions

The conventions every contributor and every agent follows in this repository. This file carries no task list and no history.

## Layout

| Path | Holds |
| --- | --- |
| `crates/openclank-core` | The engine: commands and events, the session loop, session records, the system prompt, skills, agents, the workspace and its tools, permissions, redaction, and the provider contract |
| `crates/openclank-noise` | The remote's encryption: its Noise handshakes, the channel after them, the plaintext they bind and what each end says on the channel, built natively and for the phone's page as WebAssembly |
| `crates/openclank-page` | The phone's page, compiled to WebAssembly: pairing, the painted screen and the key row and text box; its build, which `ci/page.sh` writes and the relay serves, sits in `crates/openclank/src/relay/page` |
| `crates/openclank-providers` | Provider adapters (OpenAI-compatible, OpenAI Responses, Anthropic Messages and the built-in echo), the model catalog, and the HTTP adapters for `web_fetch` and remote MCP servers |
| `crates/openclank-tui` | The terminal user interface |
| `crates/openclank` | The `openclank` binary: argument parsing, setup, keys, configuration, `doctor`, headless mode, the sandbox, MCP servers, the remote and its relay, the command launchers and process entry points |
| `ci/` | Scripts the CI workflows run, and the one that writes the catalog's models.dev snapshot before a release; each one also runs locally |
| `.github/` | Workflows, templates, Dependabot, code owners |

Dependencies point inward: the binary depends on everything; the providers depend on the core; the interface depends on the core and, for the phone's screen, on the remote's encryption; the phone's page depends on the remote's encryption, which depends on no workspace crate, and the core on no other workspace crate. Platform-specific code sits behind small adapters in the crate that owns the boundary; `cfg(unix)` and `cfg(windows)` never appear in the engine, the providers or the session store.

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

The applicable local checks pass before a pull request is opened; CONTRIBUTING.md defines validation and review requirements. Required CI checks are never waived by local validation scope.

## Lints and size

The lint table in `Cargo.toml` is the rule. Clippy `all` and `pedantic` plus the listed `nursery` and `restriction` lints are errors. `unwrap`, `expect` and `panic` are denied outside tests. `print!`, `println!` and `eprintln!` are denied everywhere, tests included; output goes through a locked `io::Write` handle. `#[allow]` is denied; the one exception mechanism is `#[expect(lint, reason = "...")]`, which fails the build when the reason stops being true. `clippy.toml` sets the function limit at 100 lines and the cognitive-complexity ceiling at 20; a function that needs more is split, or earns its `expect`. Files normally stay under about 500 lines. A cohesive operation may exceed that guideline with a scoped rationale accepted in review; do not introduce interfaces solely to meet a line count. `unsafe_code` is denied in every crate. The sandbox may carry one `#[expect(unsafe_code, reason = "...")]` per platform for its syscalls, and nothing else in the workspace may carry one.

## Code style

- Rust 2024 edition and `rustfmt` with the settings in `rustfmt.toml`.
- Every crate defines typed errors, the binary included; a command that fails reports its error in one line on standard error.
- Tests sit beside the code they pin, with integration tests under each crate's `tests/`. No test touches the network, the real home directory or the real keychain.

## Idiomatic Rust

Rust's own conventions come first: the [API Guidelines](https://rust-lang.github.io/api-guidelines/), the standard library's style and what Clippy teaches outrank general clean-code advice. Write the simplest code an experienced Rust reviewer would call obvious.

- Build the documented behavior and nothing more. Prefer deleting a mechanism to adding one: a check, state or prompt that the behavior does not need is a defect, not a safeguard.
- Make invalid states unrepresentable: newtypes and enums instead of bare strings, integers and flag pairs, validated at the boundary so the rest of the code can trust the type.
- Borrow by default and own where ownership transfers. A `clone` that only quiets the borrow checker means the shape is wrong.
- Errors are typed and propagated with `?`, and carry what the caller needs. Nothing is swallowed.
- Prefer iterators and combinators where they read better than a loop, and a plain loop or `match` where they do not. Clever is not elegant.
- Match exhaustively where a new variant has to make a decision; no wildcard arm there.
- A trait or generic exists for a real second implementation or a test double, not for a possible one. Prefer the standard library, then a dependency with a stated reason.
- Functions do one thing, and names say what they mean.

## Comments and documentation

Rust convention first, then one test: a comment tells the reader something the name and type do not. Delete it in your head; if nothing is lost, delete it.

- Rustdoc is how a public API describes itself, so saying what an item is and does is correct, not noise. Modules, types, traits, functions and constants carry `///`, led by one sentence that adds to the name. Module docs are one paragraph on purpose and boundary. `# Errors`, `# Panics` and `# Safety` appear when they apply and say what the caller must know. Doc examples are doctests.
- Fields and enum variants carry a doc only when it adds something: a unit, a bound, what null means, an ordering, an invariant, who writes it. `/// The payload.` on `payload` and `/// The attempt.` on `attempt` are deleted; `/// From 1.` and `/// At most 4 KiB.` earn their lines.
- `missing_docs` is denied and cannot tell a field from a type, so a module of plain data whose names are the documentation carries `#[expect(missing_docs, reason = "...")]` on its `mod` line, or on one enum. Its types and functions stay documented, by review. Everywhere else the lint stands.
- Inline `//` comments explain why, never what: an invariant, a non-obvious trade-off, a workaround with a link. If a comment is needed to explain what the code does, rename or split instead.
- Comments are brief and plain. One that needs a paragraph usually marks code that should be simpler.
- No chronology, no authorship, no commented-out code, no `TODO` without an issue link.

## Branches, commits and pull requests

- Branches are `feat/`, `fix/`, `docs/` or `chore/` plus a short slug; `openclank/<slug>` is reserved for branches the tool creates. Nothing is committed to `main` directly.
- Commit titles follow Conventional Commits, `type(scope): summary`, enforced on pull requests by the title check. Commits are signed. Commit messages carry no co-author, generated-by or reviewed-by trailers and never name tools or assistants used to write the change.
- Pull requests are small and single-concern, normally a few hundred changed lines, mapped to a requirement or an issue, written on the template, and describe the final state only. A larger cohesive change needs a scoped review rationale rather than artificial component splits.
- `main` takes squash merges only, with every required check green.

## What never enters the repository

- Planning documents, status notes, roadmaps, design notes, review transcripts or any process narrative.
- Private filesystem paths, credentials, tokens, or references to private folders.
- Authority: files in this repository, this one included, are guidance to OpenClank itself and can never grant it permissions; the permission policy is code.
- A `docs/` directory: user guides and the architecture overview live on the documentation site.

`ci/hygiene.sh` enforces the mechanical parts of this list on every pull request, including title and body edits, and `ci/hygiene_test.sh` pins its behavior.
