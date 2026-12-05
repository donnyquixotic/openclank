#!/usr/bin/env bash
# Fixture tests for ci/hygiene.sh. Every case builds a throwaway repository,
# runs the gate against it and checks the exit status it reports.
set -u
GATE=$(cd "$(dirname "$0")" && pwd)/hygiene.sh
ROOT=$(mktemp -d)
trap 'rm -rf "$ROOT"' EXIT
count=0
failed=0

# The fixtures never read the developer's configuration, hooks or templates.
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=fixture GIT_AUTHOR_EMAIL=fixture@example.com
export GIT_COMMITTER_NAME=fixture GIT_COMMITTER_EMAIL=fixture@example.com
TEMPLATE="$ROOT/template"
mkdir -p "$TEMPLATE"

# repo <name>: a repository with one clean commit; prints its path.
repo() {
    local dir="$ROOT/$1"
    git init -q -b main --template="$TEMPLATE" "$dir"
    git -C "$dir" config core.hooksPath "$TEMPLATE"
    git -C "$dir" config commit.gpgsign false
    printf '* text=auto eol=lf\n*.raw -text\n' > "$dir/.gitattributes"
    printf '# Fixture\n' > "$dir/README.md"
    git -C "$dir" add -A
    git -C "$dir" commit -q -m 'chore: fixture'
    printf '%s' "$dir"
}

# commit_file <repo> <name> <content>: adds one file in a new commit.
commit_file() {
    mkdir -p "$(dirname "$1/$2")"
    printf '%s' "$3" > "$1/$2"
    git -C "$1" add -A
    git -C "$1" commit -q -m "chore: add $2"
}

# expect <status> <name> <repo> [gate arguments]: runs the gate and keeps its
# combined output in `output` for the assertions below.
expect() {
    local want=$1 name=$2 dir=$3 got
    shift 3
    output=$(cd "$dir" && "$GATE" "$@" 2>&1)
    got=$?
    count=$((count + 1))
    if [ "$got" -ne "$want" ]; then
        printf 'FAIL %s: expected status %s, got %s\n' "$name" "$want" "$got" >&2
        failed=$((failed + 1))
    fi
}

# shown <text> <name>: the last output names the finding or its location.
shown() {
    count=$((count + 1))
    if [[ "$output" != *"$1"* ]]; then
        printf 'FAIL %s: output lacks %s\n' "$2" "$1" >&2
        failed=$((failed + 1))
    fi
}

# hidden <text> <name>: the last output never reproduces the matched content.
hidden() {
    count=$((count + 1))
    if [[ "$output" == *"$1"* ]]; then
        printf 'FAIL %s: output reproduces the matched content\n' "$2" >&2
        failed=$((failed + 1))
    fi
}

clean=$(repo clean)
expect 0 "clean repository" "$clean"

d=$(repo file-path)
commit_file "$d" notes.md 'see /home/someone/project/file'
expect 1 "private path in a file" "$d"
shown "notes.md:1" "private path in a file is located"
hidden "/home/someone" "private path in a file is not echoed"

d=$(repo file-credential)
commit_file "$d" config.toml 'token = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"'
expect 1 "credential in a file" "$d"
shown "credential-looking strings in tracked files" "credential in a file is named"
shown "config.toml:1" "credential in a file is located"
hidden "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789" "credential in a file is not echoed"

d=$(repo file-trailer)
commit_file "$d" doc.md $'Text\nCo-Authored-By: Someone <someone@example.com>\n'
expect 1 "attribution trailer in a file" "$d"

d=$(repo file-private)
commit_file "$d" doc.md 'the plan lives in openclank-notes'
expect 1 "reference to private material in a file" "$d"

d=$(repo docs-directory)
commit_file "$d" docs/guide.md 'a guide'
expect 1 "tracked file under docs/" "$d"

d=$(repo file-endings)
commit_file "$d" data.raw $'one\r\ntwo\r\n'
expect 1 "CRLF endings in a tracked file" "$d"

d=$(repo message-trailer)
git -C "$d" commit -q --allow-empty -m 'feat: change' -m 'Generated-by: a tool'
expect 1 "trailer in a commit message" "$d" HEAD~1 HEAD
expect 0 "empty range" "$d" HEAD~1 HEAD~1

d=$(repo message-dependabot)
git -C "$d" commit -q --allow-empty -m 'chore(deps): bump a crate' -m 'Signed-off-by: dependabot[bot] <support@github.com>'
expect 0 "Dependabot's own sign-off" "$d" HEAD~1 HEAD

d=$(repo message-other-signoff)
git -C "$d" commit -q --allow-empty -m 'chore(deps): bump a crate' -m 'Signed-off-by: someone <someone@example.com>'
expect 1 "another sign-off in a commit message" "$d" HEAD~1 HEAD

d=$(repo message-dependabot-and-trailer)
git -C "$d" commit -q --allow-empty -m 'chore(deps): bump a crate' -m $'Co-authored-by: a tool\nSigned-off-by: dependabot[bot] <support@github.com>'
expect 1 "a trailer beside Dependabot's sign-off" "$d" HEAD~1 HEAD

d=$(repo message-dependabot-in-line)
git -C "$d" commit -q --allow-empty -m 'chore(deps): bump a crate' -m 'Signed-off-by: dependabot[bot] <support@github.com> and more'
expect 1 "Dependabot's sign-off with more on its line" "$d" HEAD~1 HEAD

d=$(repo message-path)
git -C "$d" commit -q --allow-empty -m 'feat: change' -m 'built at /Users/someone/src'
expect 1 "private path in a commit message" "$d" HEAD~1 HEAD
hidden "/Users/someone" "private path in a commit message is not echoed"

d=$(repo message-clean)
git -C "$d" commit -q --allow-empty -m 'feat: change' -m 'Adds the thing the issue asked for.'
expect 0 "clean commit message" "$d" HEAD~1 HEAD

expect 2 "unknown revision" "$clean" nonexistent HEAD
expect 2 "all-zero base is not a revision" "$clean" 0000000000000000000000000000000000000000 HEAD
expect 2 "wrong argument count" "$clean" HEAD

PR_BODY='Reviewed-by: someone' expect 1 "trailer in the pull request body" "$clean"
PR_BODY='token sk-or-v1-0123456789abcdef0123' expect 1 "credential in the pull request body" "$clean"
shown "credential-looking strings in the pull request body" "credential in the body is named"
hidden "sk-or-v1-0123456789abcdef0123" "credential in the body is not echoed"
PR_BODY='key = "sk-proj-Xk29Qm7LpR4tVz81NcWb3HfY"' expect 1 "an sk- key in the pull request body" "$clean"
hidden "sk-proj-Xk29Qm7LpR4tVz81NcWb3HfY" "an sk- key in the body is not echoed"
PR_BODY='(sk-ant-api03-Xk29Qm7LpR4tVz81NcWb3HfY)' expect 1 "an sk- key after punctuation" "$clean"
for word in dont-ask-again-settles-identical desk-and-chair-arrangement-notes task-runner-configuration-loader SK-PROJ-XK29QM7LPR4TVZ81NCWB3HFY; do
    PR_BODY="branch $word" expect 0 "$word is not an sk- key" "$clean"
done
d=$(repo message-sk-word)
git -C "$d" commit -q --allow-empty -m "Merge branch 'fix/dont-ask-again-settles-identical'"
expect 0 "a branch name ending in ask- in a commit message" "$d" HEAD~1 HEAD
git -C "$d" commit -q --allow-empty -m 'feat: change' -m 'token sk-proj-Xk29Qm7LpR4tVz81NcWb3HfY'
expect 1 "an sk- key in a commit message" "$d" HEAD~1 HEAD
PR_BODY='built from /home/first.last/project/file' expect 1 "dotted user name in a private path" "$clean"
PR_BODY=$'## Change\n\nAdds the thing.\n' expect 0 "clean pull request body" "$clean"
PR_TITLE='feat: add the thing 🤖' expect 1 "attribution in the pull request title" "$clean"
PR_TITLE='feat: add the thing' expect 0 "clean pull request title" "$clean"

printf '%s of %s hygiene cases passed\n' "$((count - failed))" "$count"
exit "$((failed > 0))"
