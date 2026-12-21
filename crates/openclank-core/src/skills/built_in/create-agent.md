Write a new agent for this project.

1. Give it one narrow job, asking one question first if that is unclear, and a short name in lowercase words joined by hyphens. Naming it `explorer`, `reviewer` or `worker` replaces that built-in agent.
2. Write `.openclank/agents/<name>.md`, starting with frontmatter like this:

---
name: migration-checker
description: Checks a migration for data loss and a way back. Use after writing one.
tools: [read, glob, grep, shell]
---

Keep the description short and specific to this agent, saying when to use it. Give the fewest tools the job needs, without `edit` and `write` if it only inspects. Listed tools come only from edit, glob, grep, list, read, read_output, shell, stop_command, todo, web_fetch and write, with no MCP tools; without `tools` it gets every tool but `delegate`. Set `model`, as `endpoint/model`, only if the user asked. Then write its instructions, short: what to do, what not to do, and the form of its report. A file grants no permissions.
3. An agent for every project belongs in the `agents` folder of the user's OpenClank configuration folder, which you can't write; write it here and ask the user to move it there.
4. Show the path, ask the user to read it over, say it is ready from their next message, and give one line that uses it, such as "Have migration-checker check the new migration."
