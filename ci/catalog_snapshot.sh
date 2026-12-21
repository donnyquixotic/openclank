#!/usr/bin/env bash
# Writes the catalog's models.dev snapshot.
#
# Reads models.dev's public dataset and keeps the models of the endpoints
# setup offers, one catalog entry per line in the seed's own fields: prices
# in dollars per million tokens, with a tier for each input size over which
# they change, the context and output limits, whether the model takes images and tools, and
# how its reasoning is set, and whether its endpoint caches it only when
# asked. Run it before a release and commit the result;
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
  def prices:
    {input: (.input | money), output: (.output | money)}
    + (if .cache_read == null then {} else {cache_read: (.cache_read | money)} end)
    + (if .cache_write == null then {} else {cache_write: (.cache_write | money)} end);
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
        (.cost | prices)
        + ([(.cost.tiers // [])[] | select(.tier.type == "context")
             | {above: .tier.size, prices: prices}] as $tiers
           | if $tiers == [] then {} else {tiers: $tiers} end)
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
    # OpenRouter caches the models of Anthropic only when the request asks.
    + (if $endpoint == "openrouter" and (.id | startswith("anthropic/"))
       then {cache_requested: true} else {} end)
' <<<"$source" | LC_ALL=C sort > "$out.tmp"
mv "$out.tmp" "$out"
printf 'wrote %s entries to %s\n' "$(wc -l < "$out")" "$out"
