#!/usr/bin/env bash
# Repository hygiene gate.
#
# Scans the tracked files, the commit messages of an optional range, and the
# pull request title and body when CI provides them, for private filesystem
# paths, credential-looking strings, attribution trailers and references to
# private material. Tracked files are also checked for LF line endings, and
# a docs/ directory is refused.
#
# Usage: ci/hygiene.sh [<base> <head>]
# Environment: PR_TITLE and PR_BODY, when set, are scanned as well.
# Exit status: 0 clean, 1 findings, 2 invalid arguments or a Git failure.
set -u
cd "$(git rev-parse --show-toplevel)" || exit 2

status=0
fail() {
    printf 'hygiene: %s\n' "$1" >&2
    status=1
}
abort() {
    printf 'hygiene: %s\n' "$1" >&2
    exit 2
}

# One label, one extended regular expression and its case rule per check.
# Credentials are matched with their own case, since every key format has a
# fixed one, and an `sk-` key only where it starts a token, so that words
# such as "ask-again-..." pass.
labels=(
    "private filesystem paths"
    "credential-looking strings"
    "attribution trailers"
    "references to private material"
)
patterns=(
    '(/home/[a-z][a-z0-9_.-]*/|/Users/[A-Za-z][A-Za-z0-9_.-]*/|[A-Za-z]:\\Users\\)'
    '((^|[^A-Za-z0-9])sk-(or-v1-[0-9a-f]{16,}|[A-Za-z0-9_-]{20,})|gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[abprs]-[A-Za-z0-9-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY-----)'
    '(^(co-authored-by|generated[- ](with|by)|reviewed-by|signed-off-by)|🤖)'
    '(openclank-notes|review outcome|closure review|acceptance review)'
)
cases=(--ignore-case --no-ignore-case --ignore-case --ignore-case)

DEPENDABOT_SIGNOFF='Signed-off-by: dependabot[bot] <support@github.com>'

# report <source> <grep status> <hits> <label> <shape>: grep answers 0 for
# matches, 1 for none and anything else for a failure, which must not pass
# as clean. Only locations are printed, never the matching text, so that a
# detected credential is not copied into the log. The shape of the hits is
# "files" for `git grep -n` output, "text" for `grep -n` output, or "paths".
report() {
    case "$2" in
        0)
            fail "$4 in $1 at:"
            case "$5" in
                files) printf '%s\n' "$3" | cut -d: -f1,2 >&2 ;;
                text) printf '%s\n' "$3" | cut -d: -f1 | sed 's/^/line /' >&2 ;;
                paths) printf '%s\n' "$3" >&2 ;;
            esac
            ;;
        1) ;;
        *) abort "scanning $1 for $4 failed with status $2" ;;
    esac
}

# The two hygiene scripts hold the patterns and the fixtures, so review
# covers them instead of this gate.
scan_files() {
    local i hits
    for i in "${!patterns[@]}"; do
        hits=$(git grep -n -I "${cases[$i]}" -E -e "${patterns[$i]}" -- ':(exclude)ci/hygiene.sh' ':(exclude)ci/hygiene_test.sh')
        report "tracked files" "$?" "$hits" "${labels[$i]}" files
    done
}

# scan_text <source> <text>
scan_text() {
    local i hits
    for i in "${!patterns[@]}"; do
        hits=$(grep -n "${cases[$i]}" -E -e "${patterns[$i]}" <<< "$2")
        report "$1" "$?" "$hits" "${labels[$i]}" text
    done
}

endings=$(git ls-files --eol) || abort "git ls-files failed"
crlf=$(grep -E '^i/(crlf|mixed)' <<< "$endings")
crlf_status=$?
hits=$(printf '%s\n' "$crlf" | cut -f2)
report "tracked files" "$crlf_status" "$hits" "non-LF line endings" paths

# Guides and the architecture overview live on the documentation site.
tracked_docs=$(git ls-files -- 'docs/*') || abort "git ls-files failed"
if [ -n "$tracked_docs" ]; then
    fail "tracked files under docs/:"
    printf '%s\n' "$tracked_docs" >&2
fi

scan_files

if [ "$#" -eq 2 ]; then
    for revision in "$1" "$2"; do
        git rev-parse --verify --quiet "$revision^{commit}" > /dev/null || abort "unknown revision $revision"
    done
    messages=$(git log --format='commit %h%n%B' "$1..$2") || abort "git log failed"
    # Dependabot signs off every commit it writes. That exact line names the
    # bot that opened the pull request, not a tool that wrote a change, so it
    # alone is left out; any other trailer still fails.
    messages=$(grep -v -x -F -e "$DEPENDABOT_SIGNOFF" <<< "$messages")
    [ "$?" -le 1 ] || abort "filtering commit messages failed"
    scan_text "commit messages" "$messages"
elif [ "$#" -ne 0 ]; then
    abort "usage: ci/hygiene.sh [<base> <head>]"
fi

if [ -n "${PR_TITLE:-}" ]; then
    scan_text "the pull request title" "$PR_TITLE"
fi
if [ -n "${PR_BODY:-}" ]; then
    scan_text "the pull request body" "$PR_BODY"
fi

exit "$status"
