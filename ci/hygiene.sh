#!/usr/bin/env bash
# Repository hygiene gate. Fails on non-LF line endings, private filesystem
# paths, credential-looking strings, attribution trailers and references to
# private material in tracked files, in the commit messages of a range and in
# the pull request body.
#
# Usage: ci/hygiene.sh [<base> <head>]
# Environment: PR_BODY holds the pull request body when run from CI.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

status=0
fail() {
    printf 'hygiene: %s\n' "$1" >&2
    status=1
}

# Every tracked text file is stored with LF endings.
if endings=$(git ls-files --eol | grep -E '^i/(crlf|mixed)'); then
    fail "non-LF line endings in tracked files:"
    printf '%s\n' "$endings" >&2
fi

# Content patterns. This script is exempt because it holds the patterns.
scan() {
    local hits
    if hits=$(git grep -n -I -i -E -e "$2" -- ':(exclude)ci/hygiene.sh'); then
        fail "$1:"
        printf '%s\n' "$hits" >&2
    fi
}
scan "private filesystem paths" \
    '(/home/[a-z][a-z0-9_-]*/|/Users/[A-Za-z][A-Za-z0-9_-]*/|[A-Za-z]:\\Users\\)'
scan "credential-looking strings" \
    '(sk-[A-Za-z0-9_-]{20,}|sk-or-v1-[0-9a-f]{16,}|gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[abprs]-[A-Za-z0-9-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY-----)'
scan "attribution trailers" \
    '^(co-authored-by|generated with|reviewed-by|signed-off-by)'
scan "references to private material" \
    '(openclank-notes|review outcome|closure review|acceptance review)'

# Commit messages in the range carry no trailers.
if [ "$#" -eq 2 ]; then
    if trailers=$(git log --format='%B' "$1..$2" | grep -i -E '^(co-authored-by|generated with|reviewed-by|signed-off-by)'); then
        fail "attribution trailers in commit messages:"
        printf '%s\n' "$trailers" >&2
    fi
fi

# The pull request body describes the final state only.
if [ -n "${PR_BODY:-}" ] && printf '%s' "$PR_BODY" | grep -i -E -q '(co-authored-by|generated with|🤖)'; then
    fail "attribution in the pull request body"
fi

exit "$status"
