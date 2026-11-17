# Security policy

## Reporting a vulnerability

Report a vulnerability privately through [GitHub's private vulnerability reporting](https://github.com/donnyquixotic/openclank/security/advisories/new) for this repository, or by email to don@don.live. Do not open a public issue for a security problem. Reports are acknowledged within three days; confirmed reports get a fix or a mitigation plan within thirty days.

## Supported versions

OpenClank has no released version yet. Fixes land on `main`.

## Threat model

OpenClank runs model-directed actions against a repository on your machine. Four actors matter.

| Actor | Threat |
| --- | --- |
| The model | Its output is untrusted and may request destructive or escalating actions |
| Repository content and fetched pages | May carry prompt injection |
| The commands the model asks to run | May destroy data or exfiltrate secrets |
| The user | May run in full-auto on a repository they do not trust |

## Controls

- Permission modes (read-only, ask, auto-edit, full-auto) and structured rules decide what the model may do. Every tool call passes through the same policy, and nothing in a repository, a skill or an instruction file can widen it.
- Shell commands run inside an operating-system sandbox when the platform provides one: Landlock and seccomp on Linux, Seatbelt on macOS, none on Windows. Full-auto requires the sandbox unless `--no-sandbox` is passed for one invocation, which is recorded in the session.
- Secret files are excluded from the file tools. OpenClank's own provider keys are kept out of the shell environment, bound to their endpoints, and replaced by a marker in session records, on screen, in `exec` output and in requests; nothing else is rewritten.
- Pushes, force operations and branch deletion ask below full-auto; a force push is never issued.
- A visible meter shows the spend, computed from the usage each provider reports; a model without a known price shows its spend as unknown.

## Not covered

- Protection when `--no-sandbox` is passed: full-auto without the sandbox means you trust the repository.
- Detection of prompt injection. Instruction files are guidance, never authority, and tool results are labelled as data.
- A model writing a secret it legitimately read into a committed file; the diff review is the control.
- Remote state beyond your own credentials.

## Implementation status

Pre-release. The controls above are the design the implementation follows; until v0.1.0 ships, no security guarantee is made for any build.
