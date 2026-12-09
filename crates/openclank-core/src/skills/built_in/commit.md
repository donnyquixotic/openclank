Commit the changes in this repository.

1. Run `git status` and `git diff HEAD` to see what changed. If nothing did, say so and stop.
2. Read the subjects of recent commits with `git log --oneline -20`, and any commit conventions in AGENTS.md. Write the message in that style: its form, its tense and its length. Say what changed and why, not how.
3. Stage only the files that belong to this change, by name, and commit in one shell call, so you are asked once: `git add <paths>` then `git commit -m "<subject>" -m "<body>"`, chained the way the shell tool describes. Leave the body out when the subject says it all. Never use `--no-verify`, and never amend a commit you did not just make.
4. If a hook fails, fix what it reports and commit again as a new commit.
5. Show the commit with `git log -1 --stat`. Don't push.
