#!/usr/bin/env bash
# Writes the open source licences of everything the desktop app is built
# from to crates/orbit-app/assets/licenses.tsv, which Settings › About ›
# Open source licences shows.
#
#   scripts/licenses.sh           rewrite the list
#   scripts/licenses.sh --check   exit 1 if the list is out of date
#
# Every crate orbit-desktop links (normal and build dependencies, not
# dev-dependencies), from `cargo metadata` without network access: one
# line each, `name<TAB>version<TAB>licence<TAB>repository`, sorted by name.
# Orbit's own crates are left out.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/crates/orbit-app/assets/licenses.tsv"
mode="${1:-write}"

list="$(cd "$root" && cargo metadata --format-version 1 --offline --locked | python3 -I -c '
import json, sys
meta = json.load(sys.stdin)
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
start = next(p["id"] for p in meta["packages"] if p["name"] == "orbit-app")
seen, todo = set(), [start]
while todo:
    pid = todo.pop()
    if pid in seen:
        continue
    seen.add(pid)
    for dep in nodes[pid]["deps"]:
        kinds = [k["kind"] for k in dep["dep_kinds"]]
        if any(k in (None, "build") for k in kinds):
            todo.append(dep["pkg"])
rows = set()
for pid in seen:
    p = packages[pid]
    if p["source"] is None:
        continue  # Orbit itself
    licence = (p.get("license") or "").strip() or ("See " + p["license_file"] if p.get("license_file") else "Unknown")
    repo = (p.get("repository") or p.get("homepage") or "").strip()
    rows.add((p["name"], p["version"], licence.replace("\t", " "), repo.replace("\t", " ")))
for row in sorted(rows, key=lambda r: (r[0].lower(), r[1])):
    print("\t".join(row))
')"

case "$mode" in
  --check)
    if [ "$list" != "$(cat "$out" 2>/dev/null)" ]; then
      echo "crates/orbit-app/assets/licenses.tsv is out of date: run scripts/licenses.sh" >&2
      exit 1
    fi
    ;;
  *)
    printf '%s\n' "$list" > "$out"
    echo "$(wc -l < "$out" | tr -d ' ') crates listed in crates/orbit-app/assets/licenses.tsv"
    ;;
esac
