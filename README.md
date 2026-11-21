# OpenClank

A clean, practical, model-agnostic terminal coding harness, written in Rust.

OpenClank runs an agentic coding session in your terminal: plan, implement, review, fix and open a pull request, with the model you choose from any OpenAI-compatible or Anthropic endpoint, a hosted gateway such as OpenRouter, or a local server.

## Status

Pre-release. The first release, v0.1.0, targets Linux and macOS; Windows builds and passes its tests in CI, with a beta to follow.

## Install

From v0.1.0 on, on Linux (x86_64 or arm64) or macOS:

```sh
curl -fsSL https://oclank.ai/install.sh | sh
```

The script checks the download against the release's `SHA256SUMS` and puts `oclank` in `~/.local/bin`, or in `OCLANK_INSTALL_DIR`. When that folder isn't on your `PATH`, it prints the line that adds it. Run it again to update. To build from source instead:

```sh
cargo install --locked --path crates/oclank
```

## Documentation

User guides and the architecture overview live at [oclank.ai](https://oclank.ai).

## Contributing and security

Development setup, quality gates and pull request rules are in [CONTRIBUTING.md](CONTRIBUTING.md). The threat model and how to report a vulnerability are in [SECURITY.md](SECURITY.md).

## License

Apache-2.0; see [LICENSE](LICENSE).
