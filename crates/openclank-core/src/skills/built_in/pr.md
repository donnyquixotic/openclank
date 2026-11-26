Open a pull request for the current work.

1. Run `git status`. If there are uncommitted changes that belong to the work, commit them first, as the commit skill does: in the repository's own style, staged by name, in one command.
2. Find the default branch with `gh repo view --json defaultBranchRef --jq .defaultBranchRef.name`. If you are on it, create a branch named `openclank/<slug>`, where the slug is a few lowercase words for the change joined by hyphens: `git switch -c openclank/<slug>`.
3. Push the branch with `git push -u origin <branch>`. Never force a push.
4. Read the commits the branch adds with `git log <default>..HEAD`, and the template in `.github/pull_request_template.md` or `.github/PULL_REQUEST_TEMPLATE.md` if there is one. Write a title in the style of the repository's recent pull requests or commits, and a body that follows the template: what changed, why, and how it was checked.
5. Open it with `gh pr create --title "<title>" --body "<body>"`, and report its link.
