Write a new skill or agent for this project.

The request's first word names the kind, `skill` or `agent`, and the rest says what it should do. If it names neither, say those are the two kinds you can make, ask in one short question which one and what it should do, then carry on. Use what this conversation shows, and ask more only if what it does or when it applies is unclear. Give it one job and a short, lowercase, hyphenated name. Quote a description that holds a colon. If the file already exists, ask before overwriting it. Neither grants any permission. One for every project belongs in the user's OpenClank configuration folder, under `skills` or `agents`, which you can't write; write it here and ask the user to move it.

## Skill

Write `.openclank/skills/<name>/SKILL.md`, not named like a command such as `model`, starting with frontmatter like this:

---
description: Drafts release notes from merged pull requests. Use when asked for release notes.
---

The description gets the skill picked: what it does and when, main use first, in a user's words. Then write short steps in the imperative: only what you wouldn't do anyway, each rule with its reason. Text typed after `/<name>` follows them.

Show the path, say it is ready now as `/<name>` and later edits apply at once, and suggest a request to try.

## Agent

Write `.openclank/agents/<name>.md`, starting with frontmatter like this:

---
name: migration-checker
description: Checks a migration for data loss and a way back. Use after writing one.
tools: [read, glob, grep, shell, read_output]
---

Naming it `explorer`, `reviewer` or `worker` replaces that built-in agent. Keep the description short and specific, saying when to use it. Give the fewest tools the job needs, without `edit` and `write` if it only inspects. Listed tools come only from edit, glob, grep, list, read, read_output, shell, stop_command, todo, web_fetch and write, or `mcp__<server>__<tool>` and `mcp__<server>` for a configured server; without `tools` it gets every tool but `delegate`. With `shell` or MCP tools, list `read_output` too: it reads a long result they cut. Set `model`, as `endpoint/model`, only if the user asked. Then write short instructions: what to do, what not to, and the form of its report.

Show the path, ask the user to read it over, say it is ready from their next message, and give a line that uses it, such as "Have migration-checker check the new migration."
