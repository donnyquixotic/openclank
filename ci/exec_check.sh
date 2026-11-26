#!/usr/bin/env bash
# Runs `openclank exec` against Claude Haiku 5.5 in a throwaway repository and
# checks how each run exits.
#
# Makes a git repository with two commits in a new temporary directory,
# configures the given openclank binary for Anthropic with the key from
# ANTHROPIC_API_KEY, and runs three tasks there: a summary of the last
# commit, a review of its diff piped in, and an edit that ask mode refuses.
# Each run's output is printed unless it holds the key, which must appear in
# none of it nor in the session files.
#
# Usage: ANTHROPIC_API_KEY=... ci/exec_check.sh <openclank>
# Exit status: 0 when the three runs exit 0, README.md is unchanged, the
# edit's JSON shows a refused call and the key appears nowhere; 1 otherwise.
# Each run makes a paid request.
set -euo pipefail
if [[ $# -ne 1 ]]; then
    echo "usage: ci/exec_check.sh <openclank>" >&2
    exit 1
fi
openclank=$(realpath "$1")
if [[ -z "${ANTHROPIC_API_KEY:-}" ]]; then
    echo "ANTHROPIC_API_KEY is not set" >&2
    exit 1
fi
root=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/openclank-exec.XXXXXX")
trap 'rm -rf "$root"' EXIT
export OPENCLANK_NO_KEYCHAIN=1 OPENCLANK_CONFIG_DIR="$root/config" OPENCLANK_DATA_DIR="$root/data"
mkdir -p "$OPENCLANK_CONFIG_DIR" "$OPENCLANK_DATA_DIR" "$root/work" "$root/out"
cat > "$OPENCLANK_CONFIG_DIR/config.toml" <<'TOML'
model = "anthropic/claude-haiku-5-5"

[endpoints.anthropic]
protocol = "anthropic_messages"
base_url = "https://api.anthropic.com"
key = { env = "ANTHROPIC_API_KEY" }
TOML
cd "$root/work"
git init -q
git config user.name "exec check"
git config user.email "exec-check@example.invalid"
printf '# Greeter\n\nPrints a greeting.\n' > README.md
printf 'fn main() {\n    println!("Hi");\n}\n' > main.rs
git add README.md main.rs
git commit -q -m "Add the greeter"
printf 'fn main() {\n    let name = std::env::args().nth(1).unwrap_or("world".into());\n    println!("Hello, {name}!");\n}\n' > main.rs
git commit -q -am "Greet the name given, or the world"

failed=0
# Whether the key is in any of the files or directories given; a scan that
# fails stops the script.
holds_key() {
    local status=0
    grep -rqF -- "$ANTHROPIC_API_KEY" "$@" || status=$?
    if [[ $status -gt 1 ]]; then
        echo "== the key scan failed" >&2
        exit 1
    fi
    return "$status"
}
# Runs one task as `$@`, with standard input from $input, and checks that it
# exits with $want.
run() {
    local name=$1 want=$2 input=$3 got=0
    shift 3
    # --model wins over an OPENCLANK_MODEL the caller may have exported.
    "$openclank" exec --model anthropic/claude-haiku-5-5 "$@" < "$input" > "$root/out/$name.out" 2> "$root/out/$name.err" || got=$?
    echo "== $name: exit $got, expected $want"
    if holds_key "$root/out/$name.out" "$root/out/$name.err"; then
        echo "(output withheld: it holds the key)"
        failed=1
    else
        cat "$root/out/$name.out" "$root/out/$name.err"
    fi
    if [[ $got -ne $want ]]; then
        failed=1
    fi
}
git diff HEAD~1 > "$root/diff"
run summary 0 /dev/null "Summarize what the last commit changed."
run review 0 "$root/diff" "Review this diff."
run refused 0 /dev/null --json "Add a line saying hello to the end of README.md."
if git diff --quiet HEAD -- README.md; then
    echo "== README.md is unchanged"
else
    echo "== README.md changed"
    failed=1
fi
if jq -se 'any(.[]; .type == "tool_outcome" and .status == "denied")' "$root/out/refused.out" > /dev/null; then
    echo "== the edit's JSON shows the refused call"
else
    echo "== the edit's JSON shows no refused call"
    failed=1
fi
if holds_key "$root/out" "$OPENCLANK_DATA_DIR"; then
    echo "== the key appears in the output or the session files"
    failed=1
else
    echo "== the key appears in no output and no session file"
fi
exit "$failed"
