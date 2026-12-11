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

Behavioral changes pass these gates locally before a pull request is opened:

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

For a verified prose-only change, run applicable formatting, documentation, spelling and hygiene checks; executable examples and doctests count as behavior. Record which checks ran and which unchanged-code results are reused. Required CI checks are never waived by a narrower local run.

A pull request runs the format, lint, test and documentation gates on Linux and Windows once it leaves draft, the dependency, spelling and TOML gates on Linux, and the hygiene gate on the tracked files, the commit messages, and the pull request title and body, again whenever the title or body is edited. A nightly run on main covers all three platforms and refreshes the build cache; `gh workflow run ci.yml --ref <branch>` runs the same three-platform matrix on a branch on demand.

Tier A adds macOS evidence with `gh workflow run ci-macos.yml --ref main -f revision=<full-commit-sha>`. Use the current PR merge commit, which the ordinary PR jobs check; obtain it from `gh api repos/<owner>/<repo>/pulls/<number> --jq .merge_commit_sha` after GitHub has calculated mergeability. Record the reviewed base/head, the tested merge commit and the supplement run. The supplement summary records the checked-out revision; its workflow run head identifies the workflow version on main, not the input revision. A new commit of the change's own requires a current review. When main moves, merging it needs a new review only if it conflicts with the pull request's own files. Either way, CI and a new supplement run on the new merge commit.

The supplement emits one unique macOS check and runs no common quality job. It cannot replace any required PR context, including one that is pending or failed. Required check names remain unchanged. When introducing or repairing the supplement, use the full manual workflow before merge; verify the supplement on a known commit after it reaches main. Keep the full manual workflow as fallback if the supplement cannot run.

## Polish

[AGENTS.md](AGENTS.md) defines idiomatic Rust and what a comment is for here. Code is reviewed against it in addition to passing the gates, and in particular for the following:

- Ownership and borrowing are idiomatic: borrow where a borrow does, own where ownership is transferred, no clones or allocations the type system did not ask for.
- Errors are typed in library crates, propagated with `?`, and carry what the caller needs; nothing is swallowed, and `unwrap`, `expect` and `panic` stay in tests.
- Functions are cohesive and meet the lint limits or carry a justified exception; a function that does two things becomes two functions. Review scoped file and change-size exceptions on cohesion, not line count alone.
- Every comment tells the reader something the name and type do not. Public items are documented; a field or variant is documented only when that adds something; inline comments explain why and never narrate history.
- Tests pin the behavior the change introduces and would fail if the change were wrong.
- No new `expect` attribute without a reason that is true.
- The change builds the documented behavior and nothing more. A check, state, prompt, retry or proof that the behavior does not need is removed, not added. Examine new abstractions, duplicated state, unused callers and platform assumptions for simpler alternatives.
- Code that a change replaces leaves in the same change, with its tests; no adapters, flags or shims keep it alive.

Mutation tests are useful for disputed test quality, not a quota for each change. Tests pin behavior a user can observe; tests that pin removed behavior leave with it. A commit, review verdict and CI result normally provide sufficient validation evidence.

## Pull requests

- One concern per pull request, on a `feat/`, `fix/`, `docs/` or `chore/` branch. Size alone is no reason to split: replacing a subsystem together with its tests is one concern.
- A Conventional Commit title, `type(scope): summary`, which becomes the squash commit on `main`.
- The template, filled in: a summary naming the requirement or issue, the validation performed as a short list, the checklist, and which review the change needs.
- The body describes the final state only: what the change does and why, and how it was validated. It carries no interim fixes, no review history, no co-author or generated-by trailers, and no reference to tools used to write the change.
- Dependency updates arrive from Dependabot weekly, grouped, and go through the same gates.
- A bump of `wasm-bindgen` raises the `wasm-bindgen` tools' version the CI's WebAssembly job installs in the same pull request, since they must match the crate, and the phone's page is built again with `ci/page.sh`. So does any change to `openclank-page` or `openclank-noise`, or to the toolchain: CI fails while the committed page isn't what its sources build.

## Review tiers

| Tier | Covers | Required before merge |
| --- | --- | --- |
| A, independent review | Changes to what runs or is read without asking (permission evaluation and rules), the sandbox, the handling of secrets, the release workflow, dependency updates affecting those, and changes to review or merge requirements | Tests for executable changes, required PR checks plus supplementary macOS evidence as described above (or the full manual fallback), and an independent review in a fresh context by a reviewer who did not write the change |
| B, self-review | Every other behavior change: tools, sessions and their records, providers, the interface, skills, catalog data, other dependency updates | Tests, green CI, and the author's self-review against the polish list above |
| C, CI only | Documentation and chores | Green CI |

Classify risk by changed behavior, not directory alone. A blocking finding states a plausible failure in normal use, data loss, or a security hole, with its consequence and the smallest correction. A mechanism the change adds beyond the documented behavior is also blocking, until it is removed or the maintainer approves it. A request for more rigor than the documented behavior needs is a suggestion, never a block. Suggestions may be folded in or explicitly deferred without another review solely to restate them. An independent review takes at most three rounds. After a second round that still blocks, the change is checked as a whole before it is fixed again: whether the findings share a class a narrower design removes, whether it has grown mechanism its goal doesn't need, and whether it still does only what its title says. A blocker left after the third round goes to the maintainer, and no limit ever permits merging an unresolved blocker. A blocker that only waits on CI or macOS evidence clears when that evidence passes, with no new round.

Review the diff and checkout from fixed base and head commits. Check that review and CI still apply at merge, and use `gh pr merge --match-head-commit <reviewed-head>` to refuse a changed head. An absent, malformed or failed review is not acceptance.

## Releases

Releases are tags on `main`, cut after the checks below.

1. `main` is green, including the hygiene gate.
2. Bump `version` in the workspace `Cargo.toml`, in one pull request titled `chore(release): vX.Y.Z`.
3. Tag the squash commit with a signed tag, `git tag -s vX.Y.Z -m vX.Y.Z`, and push the tag.
4. The tag runs the release workflow:
   - it builds `openclank` for Linux x86_64 and aarch64, as static musl binaries, for macOS arm64 and x86_64, and for Windows x86_64 and aarch64, checking that each Windows binary keeps MXC's events local;
   - it archives each build with `LICENSE`, `README.md` and `THIRD-PARTY-NOTICES.txt`, which `cargo about` writes from `about.toml` and `about.hbs`, as `.tar.gz` or on Windows `.zip`, and sums the archives in `SHA256SUMS`;
   - it makes a draft release of them, `install.sh` and `install.ps1`, with the notes in `.github/release-notes/vX.Y.Z.md` when the version has them, or else notes git-cliff writes from the pull request titles since the last tag, as `cliff.toml` sets them: features, fixes and speed-ups;
   - it installs the draft with `install.sh`, or `install.ps1` on Windows, on a clean runner of each platform, and checks `openclank --version`, `openclank doctor` and an `exec` on the echo model;
   - once all six pass, it attests the archives' build provenance, while the repository is public, and publishes the release.
5. A failed run leaves the draft unpublished. Delete the draft, fix the cause on `main`, and release the next patch version.

`gh workflow run release.yml --ref <branch>` is the dry run: everything but the release. `ci/install_test.sh` pins `install.sh` itself, and runs in the Linux CI job.

macOS builds are signed with a Developer ID, with a hardened runtime, and notarized when the repository has the `APPLE_CERTIFICATE` (a base64 `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_API_KEY` (the App Store Connect `.p8` key's text), `APPLE_API_KEY_ID` and `APPLE_API_ISSUER` secrets. Without them a dry run signs them ad hoc and its summary says so, while a tag fails. A notarization whose status isn't `Accepted` fails the run too.
