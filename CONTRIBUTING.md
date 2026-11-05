# Contributing

OpenClank is developed in the open with a small set of fixed rules, so that every change arrives the same way and reads the same way. [AGENTS.md](AGENTS.md) holds the layout, the commands and the style conventions; this file holds the setup, the gates, the pull request rules, the review tiers and the release steps.

## Setup

1. Install [rustup](https://rustup.rs). The pinned toolchain in `rust-toolchain.toml` installs itself on the first `cargo` call.
2. Install the gate tools:

   ```sh
   cargo install --locked cargo-nextest cargo-deny cargo-machete typos-cli taplo-cli cargo-insta
   ```

3. Install the [GitHub CLI](https://cli.github.com) for pull requests.
4. Build and test once: `cargo build --workspace` and `cargo nextest run --workspace`.

## Gates

Every gate runs in CI on every pull request and must pass locally before a pull request is opened:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo nextest run --workspace --locked
cargo test --doc --workspace --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo deny check
cargo machete
typos
taplo fmt --check
ci/hygiene_test.sh
ci/hygiene.sh
```

A pull request runs the format, lint, test and documentation gates on Linux and Windows once it leaves draft, the dependency, spelling and TOML gates on Linux, and the hygiene gate on the tracked files, the commit messages, and the pull request title and body, again whenever the title or body is edited. A nightly run on main covers all three platforms and refreshes the build cache; `gh workflow run ci.yml --ref <branch>` runs the same three-platform matrix on a branch on demand.

## Polish

[AGENTS.md](AGENTS.md) defines idiomatic Rust and what a comment is for here. Code is reviewed against it in addition to passing the gates, and in particular for the following:

- Ownership and borrowing are idiomatic: borrow where a borrow does, own where ownership is transferred, no clones or allocations the type system did not ask for.
- Errors are typed in library crates, propagated with `?`, and carry what the caller needs; nothing is swallowed, and `unwrap`, `expect` and `panic` stay in tests.
- Functions are cohesive and within the size limits; a function that does two things becomes two functions.
- Every comment tells the reader something the name and type do not. Public items are documented; a field or variant is documented only when that adds something; inline comments explain why and never narrate history.
- Tests pin the behavior the change introduces and would fail if the change were wrong.
- No new `expect` attribute without a reason that is true.

## Pull requests

- One concern per pull request, a few hundred changed lines at most, on a `feat/`, `fix/`, `docs/` or `chore/` branch.
- A Conventional Commit title, `type(scope): summary`, which becomes the squash commit on `main`.
- The template, filled in: a summary naming the requirement or issue, the validation performed as a short list, the checklist, and which review the change needs.
- The body describes the final state only: what the change does and why, and how it was validated. It carries no interim fixes, no review history, no co-author or generated-by trailers, and no reference to tools used to write the change.
- Dependency updates arrive from Dependabot weekly, grouped, and go through the same gates.

## Review tiers

| Tier | Covers | Required before merge |
| --- | --- | --- |
| A, independent review | Anything touching an authority or trust boundary: permissions, rules, the sandbox, secrets, shell and git execution, the session record format, provider request and billing paths, the release workflow, and dependency updates to crates on those paths | Tests for the change, green CI on all three platforms (`gh workflow run ci.yml --ref <branch>` on the branch), and an independent review in a fresh context by a reviewer who did not write the change |
| B, self-review | Features, the interface, skills, adapter happy paths, catalog data, other dependency updates | Tests, green CI, and the author's self-review against the polish list above |
| C, CI only | Documentation and chores | Green CI |

## Releases

Releases are tags on `main`, cut after the checks below.

1. `main` is green, including the hygiene gate.
2. Bump `version` in the workspace `Cargo.toml` and update `CHANGELOG.md` from the commit titles since the previous tag, in one pull request titled `chore(release): vX.Y.Z`.
3. Tag the squash commit with a signed tag, `git tag -s vX.Y.Z -m vX.Y.Z`, and push the tag.
4. Create the GitHub release from the tag with the changelog section as its notes.
5. Install the release on each supported platform and run `oclank --version` and `oclank doctor`.

No release workflow exists yet: a release is the tag and its notes, and step 5 installs from source with `cargo install --locked --path crates/oclank`. Binary packaging with checksums and build provenance arrives with that workflow, and this list is updated when it does.
