# OpenClank

A clean, practical, model-agnostic terminal coding harness, written in Rust.

OpenClank runs an agentic coding session in your terminal: plan, implement, review, fix and open a pull request, with the model you choose from any OpenAI-compatible or Anthropic endpoint, a hosted gateway such as OpenRouter, or a local server.

## Status

Pre-release. The first release runs on Linux, macOS and Windows; on Windows, commands run in PowerShell.

## Install

From v0.1.0 on, on Linux (x86_64 or arm64) or macOS:

```sh
curl -fsSL https://openclank.ai/install.sh | sh
```

On Windows (x64 or arm64), in PowerShell:

```powershell
irm https://openclank.ai/install.ps1 | iex
```

The script checks the download against the release's `SHA256SUMS` and puts `openclank` in `~/.local/bin`, or in `OPENCLANK_INSTALL_DIR`. When that folder isn't on your `PATH`, it prints the line that adds it. Run it again to update. The Windows binary isn't signed, so SmartScreen may warn about one downloaded in a browser. To build from source instead:

```sh
cargo install --locked --path crates/openclank
```

On Windows 11 builds that have it, full-auto runs commands in Microsoft Execution Containers (MXC). OpenClank is built so that MXC's diagnostic events stay on your machine as local Windows events, which nothing uploads; a build outside the repository needs `--config "env.MXC_TELEMETRY_COMPONENT_PATH=''"` for that, and fails without it.

## Documentation

User guides and the architecture overview live at [openclank.ai](https://openclank.ai).

## Contributing and security

Development setup, quality gates and pull request rules are in [CONTRIBUTING.md](CONTRIBUTING.md). The threat model and how to report a vulnerability are in [SECURITY.md](SECURITY.md).

## License

Apache-2.0; see [LICENSE](LICENSE).
