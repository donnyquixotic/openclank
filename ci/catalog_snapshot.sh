#!/usr/bin/env bash
# Writes the catalog's models.dev snapshot.
#
# Reads models.dev's public dataset and keeps the models of the endpoints
# setup offers, one catalog entry per line in the seed's own fields: prices
# in dollars per million tokens (a tiered price at its first tier), the
# context and output limits, whether the model takes images and tools, and
# how its reasoning is set. Run it before a release and commit the result;
# the dataset's MIT licence sits beside the snapshot, in models_dev.LICENSE.
#
# Usage: ci/catalog_snapshot.sh [<api.json>]
# Without an argument it downloads https://models.dev/api.json.
# Exit status: 0 written, 1 a failed download or an unreadable dataset.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
out=crates/openclank-providers/src/catalog/models_dev.jsonl
if [[ $# -gt 0 ]]; then
    source=$(cat "$1")
else
    source=$(curl -fsS --max-time 60 https://models.dev/api.json)
fi
jq -c '
  def money: if . == null then null else tostring end;
  ["anthropic", "deepseek", "google", "openai", "openrouter"][] as $endpoint
  | .[$endpoint].models // {} | to_entries[] | .value
  | select(.limit.context > 0 and .limit.output > 0)
  | {
      endpoint: $endpoint,
      model: .id,
      name: .name,
      context: .limit.context,
      max_output: .limit.output,
      prices: (if .cost.input == null or .cost.output == null then null else
        {input: (.cost.input | money), output: (.cost.output | money)}
        + (if .cost.cache_read == null then {} else {cache_read: (.cost.cache_read | money)} end)
        + (if .cost.cache_write == null then {} else {cache_write: (.cost.cache_write | money)} end)
      end),
      images: ((.modalities.input // []) | index("image") != null),
      tools: (.tool_call == true),
      reasoning: (
        [(.reasoning_options // [])[].type] as $kinds
        | if $kinds | index("effort") then "effort"
          elif $kinds | index("budget_tokens") then "budget"
          else "none" end),
      open_weight: (.open_weights == true)
    }
' <<<"$source" | LC_ALL=C sort > "$out.tmp"
mv "$out.tmp" "$out"
printf 'wrote %s entries to %s\n' "$(wc -l < "$out")" "$out"
