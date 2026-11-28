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
- Full-auto runs commands inside an operating-system sandbox: bubblewrap on Linux, Seatbelt on macOS and Microsoft's process containers on Windows 11, with writes kept to the project and temporary files, `.git` and project configuration read-only, and no network unless approved or turned on in your own configuration. What you approve on a prompt runs outside the sandbox, as you. Without a sandbox, full-auto refuses to start unless `--no-sandbox` is passed, which the status line then shows. On Windows the sandbox can't read a drive without NTFS-style permissions, such as a disc or a FAT or exFAT stick; approve the command to run outside.
- Secret files are excluded from the file tools. OpenClank's own provider keys are kept out of the shell environment, bound to their endpoints, and replaced by a marker in session records, on screen, in `exec` output and in requests; nothing else is rewritten.
- `git push` asks by default, force pushes included, and a rule of your own or the push switch in `/permissions` can allow it; the switch covers pushes to origin alone. `git push --mirror` asks whatever your rules allow. Protect the branches you never want rewritten in your Git host's settings.
- A visible meter shows the spend, computed from the usage each provider reports; a model without a known price shows its spend as unknown.

## Not covered

- Protection when `--no-sandbox` is passed: full-auto without the sandbox means you trust the repository.
- Detection of prompt injection. Instruction files are guidance, never authority, and tool results are labelled as data.
- A model writing a secret it legitimately read into a committed file; the diff review is the control.
- Remote state beyond your own credentials.

## Implementation status

Pre-release. The controls above are the design the implementation follows; until v1.0.0 ships, no security guarantee is made for any build.
