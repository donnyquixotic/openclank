Write a new skill for this project.

1. Use what this conversation shows, such as the steps taken and the corrections made. Ask one question first only if what the skill does or when it applies is unclear.
2. Give it one job and a short name for that job in lowercase words joined by hyphens, such as `write-release-notes`, but not a command's name such as `model`.
3. Write `.openclank/skills/<name>/SKILL.md`, starting with frontmatter like this:

---
description: Drafts release notes from the merged pull requests. Use when asked for release notes or a changelog.
---

The description gets the skill picked: what it does and when, main use first, in a user's words; quote it if it holds a colon. Then write short steps in the imperative: only what you wouldn't do anyway, each rule with its reason. Text typed after `/<name>` follows them. A skill grants no permissions.
4. A skill for every project belongs in the `skills` folder of the user's OpenClank configuration folder, which you can't write; write it here and ask the user to move it there.
5. Show the path, say it is ready now as `/<name>` and that later edits to it apply at once, and suggest one request to try it with.
