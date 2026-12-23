# Security policy

## Reporting a vulnerability

Report a vulnerability privately through [GitHub's private vulnerability reporting](https://github.com/donnyquixotic/openclank/security/advisories/new) for this repository, or by email to security@openclank.ai. Do not open a public issue for a security problem. Include the version or commit, your operating system, the steps that reproduce the problem and what it lets an attacker do. Reports are acknowledged within three days; confirmed reports get a fix or a mitigation plan within thirty days.

## Supported versions

OpenClank has no released version yet. Fixes land on `main`.

## Threat model

OpenClank runs model-directed actions against a repository on your machine. Four actors matter.

| Actor | Threat |
| --- | --- |
| The model | Its output is untrusted and may request destructive or escalating actions |
| Repository content and fetched pages | May carry prompt injection |
| The commands the model asks to run | May destroy data or exfiltrate secrets |
| The user | May run in auto mode on a repository they do not trust |

With the phone remote on, four more matter.

| Actor | Can see or do |
| --- | --- |
| The relay, a tunnel or the network between | Encrypted bytes, their sizes and timing, and the addresses connecting |
| Whoever can change the page your phone loads | Everything you can do at the desk, at your next visit; the page comes from the relay you run |
| Someone holding your unlocked, paired phone | Your keyboard, until you forget the phone at the desk |
| Someone who sees a pairing code | Nothing without your yes at the desk, and nothing after five minutes or one use |

## Controls

- Permission modes (read, ask, allow, auto) and structured rules decide what the model may do. Every tool call passes through the same policy, and nothing in a repository, a skill or an instruction file can widen it.
- Auto mode runs commands inside an operating-system sandbox: bubblewrap on Linux, Seatbelt on macOS and Microsoft's process containers on Windows 11, with writes kept to the project and temporary files, `.git` and project configuration read-only, and no network unless approved or turned on in your own configuration. What you approve on a prompt runs outside the sandbox, as you. Without a sandbox, auto refuses to start. Auto without the sandbox runs commands as you, unasked, and the status line shows it. You choose it with `--mode auto --no-sandbox` at launch, `/permissions` in a session, `mode = "auto-no-sandbox"` in your own `config.toml`, which every start then uses unless `--mode` says otherwise, or Shift+Tab in a session started with the flag or that saved mode, or where it was chosen before. On Windows the sandbox can't read a drive without NTFS-style permissions, such as a disc or a FAT or exFAT stick; approve the command to run outside.
- Secret files are excluded from the file tools. OpenClank's own provider keys are kept out of the shell environment and bound to their endpoints. Those keys, the values taken from environment variables for remote MCP servers' authentication and request headers, and the remote relay's stored secrets, a newly stored one from the next session on, are replaced by a marker in session records, on screen, in `exec` output and in requests; nothing else is rewritten.
- `git push` asks by default, force pushes included, and a rule of your own or the push switch in `/permissions` can allow it; the switch covers pushes to origin alone. `git push --mirror` asks whatever your rules allow. Protect the branches you never want rewritten in your Git host's settings.
- Release binaries are signed: on macOS with a Developer ID and notarized by Apple, and on Windows, x64 and ARM64, through Microsoft's Artifact Signing with a timestamp. A release whose binaries can't be signed fails, and `SHA256SUMS` lists every archive's checksum.
- A visible meter shows the spend, computed from the usage each provider reports, or the tokens instead with a local model or when set to tokens only; a model without a known price shows its spend as unknown.
- The phone remote is off until you turn it on with `/remote` or `--remote`. The session never listens on the network: it connects out to a relay you run, on your own server or behind a tunnel, which joins it to your phone's page and forwards bytes it can't read. Session and phone talk over Noise, through the `snow` crate on both ends, compiled to WebAssembly in the page. A phone pairs from a QR code holding a one-time secret good for five minutes, and only once you say yes at the desk, where the question starts on "Don't pair it". Reconnecting mixes in a pre-shared key the phone made when it paired, kept beside the phone's key in the page's storage and with the computer's own key in the keychain or a private file; a pre-shared key protects recorded sessions if X25519 is later broken, as WireGuard's optional key does. A paired phone has your keyboard's power, `!` commands included; forgetting it at the desk or with `openclank remote forget` cuts it off. Provider keys are never shown on either screen, and remote settings come only from your own configuration.

## Not covered

- Protection in auto without the sandbox, however you chose it: it means you trust the repository.
- Detection of prompt injection. Instruction files are guidance, never authority, and tool results are labelled as data.
- A model writing a secret it legitimately read into a committed file; the diff review is the control.
- Remote state beyond your own credentials.
- Recorded remote sessions against someone who can later break X25519 and also takes that phone's pre-shared key from the phone or the computer, since the key never changes. A recorded pairing gives up both ends' long-term keys to such a break, though not the pre-shared key unless they also hold a copy of that QR code. The relay's HTTPS has no such key: someone who can break today's public-key cryptography as it happens could serve your phone a changed page.
- The integrity of the phone's page beyond the relay you run, or the tunnel that ends HTTPS for it: whoever controls either can serve a page that acts as you. Run the relay on a server you trust, or on your own computer behind a tunnel.

## Implementation status

Pre-release. The controls above are the design the implementation follows; until v1.0.0 ships, no security guarantee is made for any build.
