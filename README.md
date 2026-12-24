<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/wordmark-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/wordmark-light.svg">
    <img alt="OpenClank" src=".github/assets/wordmark-light.svg" height="44">
  </picture>
</h1>

**Automated agentic coding in your terminal.**

A model-agnostic, terminal-native coding harness, written in Rust, with parallel agents and sandboxed auto mode.

It runs any model that can call tools, hosted or local, through the endpoint you choose. In auto mode it edits files and runs commands inside your operating system's own sandbox, so the system, not a prompt, keeps them in bounds. The model can hand parts of a task to agents that work in parallel in your folder. Four permission modes and your own rules decide what it may do, and nothing in a repository can widen them. No telemetry.

[Documentation](https://openclank.ai/docs/) · [Quickstart](https://openclank.ai/docs/quickstart/) · [Install](https://openclank.ai/docs/install/) · [Changelog](https://openclank.ai/changelog/)

<!--
  The recording goes here. For a video, attach the .mp4 in any comment box on
  GitHub (10 MB at most on a free plan), copy the address it gives, and put
  that address on a line of its own in place of the picture below. For an
  image, add a .gif or .webp to .github/assets and point an <img> at it.
-->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/assets/recording-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset=".github/assets/recording-light.svg">
  <img alt="A recording will go here: auto mode on a real task, with parallel agents in /tasks." src=".github/assets/recording-light.svg">
</picture>

## Install

On macOS or Linux:

```sh
curl -fsSL https://openclank.ai/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://openclank.ai/install.ps1 | iex
```

The script checks the download against the release's `SHA256SUMS` and puts `openclank` in `~/.local/bin`, or in `OPENCLANK_INSTALL_DIR`. Run it again to update. [Install](https://openclank.ai/docs/install/) has the scripts' choices and what each platform needs.

Each release, with its notes, checksums and archives for every platform, is on the [releases page](https://github.com/donnyquixotic/openclank/releases), and the [changelog](https://openclank.ai/changelog/) covers them all. With `OPENCLANK_VERSION` set to a release's version, the script installs that release instead of the latest.

## Get started

```sh
cd ~/projects/shop
openclank            # the first run asks for an endpoint, a model and its key
```

`openclank setup` changes them later.

Ask for what you want. To hand over a whole task, switch to auto and say what it is:

```text
/permissions auto
Add rate limiting to the API, with tests.
```

To try OpenClank without an account, the built-in echo model repeats what you send and costs nothing:

```sh
openclank exec --model echo/echo "Hello."
```

The [quickstart](https://openclank.ai/docs/quickstart/) takes about five minutes.

## What it does

- **Auto mode, inside a sandbox.** Commands run in the operating system's own sandbox. Writes stay in the project, and there is no network unless you turn it on. A command that needs more asks first, and what you approve runs as you. For a project you trust, `/permissions auto --no-sandbox` runs auto without the sandbox, as you. [Auto mode](https://openclank.ai/docs/auto/)
- **Agents in parallel.** The model hands parts of a task to as many as six agents at once by default. They run in the background and work in your folder, beside each other, while you go on. [Agents](https://openclank.ai/docs/agents/)
- **Any model.** Any endpoint that speaks the OpenAI chat-completions protocol, such as OpenRouter, Google Gemini, DeepSeek, Groq, Ollama, LM Studio or a server of your own; OpenAI's Responses API, as OpenAI and xAI offer it; or Anthropic's Messages protocol. The model needs to support tool calls. [Models](https://openclank.ai/docs/models/)
- **Your rules, not the repository's.** Four modes, read, ask, allow and auto, say how much the model may do without asking, and your own allow and deny rules sit on top. Nothing in a repository can widen either. [Permissions](https://openclank.ai/docs/permissions/)
- **No telemetry.** OpenClank reports nothing to its authors: no analytics, no crash reports, no update check. It talks to the model endpoint you chose, to the web pages the model fetches and to what you add yourself, and with a local model, the model's requests stay on your machine. [Privacy and data](https://openclank.ai/docs/privacy/)
- **Your own tools.** MCP servers, local or remote, add tools. Skills and an `AGENTS.md` teach it your project, and hooks from your own configuration run around tool calls. [MCP servers](https://openclank.ai/docs/mcp/) · [Instructions and skills](https://openclank.ai/docs/instructions-and-skills/)
- **Scripts and schedules.** `openclank exec` runs one task without the interface, for CI, cron or a timer. [Headless mode](https://openclank.ai/docs/headless/) · [Scheduled runs](https://openclank.ai/docs/scheduled-runs/)
- **From your phone.** `/remote` shows a running session in your phone's browser, paired once with a QR code and encrypted end to end, through a relay you run on your own server or behind a tunnel. It's off until you turn it on. [Remote](https://openclank.ai/docs/remote/)
- **Every session is a record.** Each session is one file of JSON lines. Continue it later, undo a turn's file changes, or read it from a script. [Sessions](https://openclank.ai/docs/sessions/)

Or drive it step by step, with `/plan`, `/test`, `/review`, `/fix`, `/commit` and `/pr`: [a task from plan to pull request](https://openclank.ai/docs/plan-to-pull-request/).

## Platforms

| | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Architectures | x86_64 and arm64 | Apple silicon and Intel | x64 and arm64 |
| Commands run in | bash | bash | PowerShell |
| Auto mode's sandbox | bubblewrap | Seatbelt | Microsoft Execution Containers |

Microsoft Execution Containers need Windows 11 24H2 build 26100.9278, 25H2 build 26200.9278, or later. [Platform support](https://openclank.ai/docs/platforms/) has what each sandbox needs.

## Documentation

The guides, the reference and the architecture overview are at [openclank.ai/docs](https://openclank.ai/docs/). Some places to start:

- [Auto mode](https://openclank.ai/docs/auto/) and [the sandbox](https://openclank.ai/docs/sandbox/)
- [Models](https://openclank.ai/docs/models/), and [local models](https://openclank.ai/docs/local-models/)
- [The command line](https://openclank.ai/docs/cli/) and [the commands of a session](https://openclank.ai/docs/commands/)
- [Coming from another tool](https://openclank.ai/docs/coming-from/)

## Build from source

```sh
git clone https://github.com/donnyquixotic/openclank
cd openclank
cargo install --locked --path crates/openclank
```

The toolchain pinned in `rust-toolchain.toml` installs itself on the first `cargo` call.

On Windows, build inside the repository. Its Cargo configuration keeps the diagnostic events of Microsoft Execution Containers on your machine, as local Windows events that nothing uploads. A build outside the repository needs `--config "env.MXC_TELEMETRY_COMPONENT_PATH=''"` for that, and fails without it.

| Crate | Holds |
| --- | --- |
| `crates/openclank` | The `openclank` binary: arguments, setup, keys, configuration, `doctor`, headless mode, MCP servers, the sandbox and the remote's relay |
| `crates/openclank-core` | The engine: the session loop and its records, tools, permissions, agents and skills |
| `crates/openclank-providers` | The adapters for model endpoints, and the model catalog |
| `crates/openclank-tui` | The terminal interface |
| `crates/openclank-noise` | The phone remote's encryption, built natively and for the phone's page |
| `crates/openclank-page` | The phone's page, compiled to WebAssembly |

## Contributing and security

Setup, the checks a change passes and the pull request rules are in [CONTRIBUTING.md](CONTRIBUTING.md), and the conventions of the code are in [AGENTS.md](AGENTS.md). The threat model and how to report a vulnerability are in [SECURITY.md](SECURITY.md). Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).

## License

Apache-2.0; see [LICENSE](LICENSE).
