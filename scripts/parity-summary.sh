#!/usr/bin/env bash
# Recomputes the Summary table of docs/PARITY.md from its feature rows.
#
#   scripts/parity-summary.sh           rewrite the table in place
#   scripts/parity-summary.sh --check   exit 1 if the table is out of date
#
# A feature row is a table row in sections A to D whose third cell is a
# status (Done, Partial, Missing, N/A) and whose last cell is a priority
# (P0, P1, P2). Section E (design promises) and F (T3 bugs) are not counted.
# The table sits between the `<!-- summary:start -->` and
# `<!-- summary:end -->` markers.
set -euo pipefail

doc="${PARITY_DOC:-$(dirname "$0")/../docs/PARITY.md}"
mode="${1:-write}"

table="$(awk -F'|' '
  /^## / { counted = ($0 ~ /^## [ABCD]\. /) }
  counted && /^\|/ && NF >= 8 {
    status = $4; pri = $(NF - 1)
    gsub(/^ +| +$/, "", status); gsub(/^ +| +$/, "", pri)
    if (status !~ /^(Done|Partial|Missing|N\/A)$/ || pri !~ /^P[012]$/) next
    n[status, pri]++; s[status]++; p[pri]++; total++
  }
  END {
    printf "%d feature rows (sections A to D).\n\n", total
    print "| Status | Rows | P0 | P1 | P2 |"
    print "|---|---:|---:|---:|---:|"
    split("Done Partial Missing N/A", order, " ")
    for (i = 1; i <= 4; i++) {
      st = order[i]
      printf "| %s | %d | %d | %d | %d |\n", st, s[st], n[st, "P0"], n[st, "P1"], n[st, "P2"]
    }
    printf "| **Total** | **%d** | **%d** | **%d** | **%d** |\n", total, p["P0"], p["P1"], p["P2"]
  }
' "$doc")"

current="$(awk '/<!-- summary:end -->/ { on = 0 } on { print } /<!-- summary:start -->/ { on = 1 }' "$doc")"
if [ -z "$current" ] && ! grep -q '<!-- summary:start -->' "$doc"; then
  echo "parity-summary: no <!-- summary:start --> marker in $doc" >&2
  exit 2
fi

if [ "$mode" = "--check" ]; then
  if [ "$current" != "$table" ]; then
    echo "docs/PARITY.md: the Summary table is out of date; run scripts/parity-summary.sh" >&2
    exit 1
  fi
  exit 0
fi

tmp="$(mktemp)"
table="$table" awk '
  /<!-- summary:start -->/ { print; print ENVIRON["table"]; skip = 1; next }
  /<!-- summary:end -->/ { skip = 0 }
  !skip { print }
' "$doc" > "$tmp"
mv "$tmp" "$doc"
echo "$table"
