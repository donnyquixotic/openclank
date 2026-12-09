Review the current changes in this repository.

1. Call `delegate` with the agent `reviewer` and a task that says what to review: the working tree's changes against the last commit, or what the user names. Pass on anything the user said to focus on. Don't review the changes yourself first; the reviewer sees none of this conversation, so the task must say everything it needs.
2. The reviewer runs in the background: once it has started, say so and end your reply. When its report arrives as a message, pass on what it found, most severe first, as it gave it: each finding with its file and line, and the checks it ran. Add nothing it didn't find.
3. Don't change any file. The user fixes the findings with /fix.
