#!/usr/bin/env bash
# The whole Clobber demo in one go, for a live run or a screen recording.
# PAUSE=1 scripts/demo.sh waits for Enter between steps.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo build --release -q
clobber=./target/release/clobber
out=demo-out
rm -rf "$out" && mkdir -p "$out"

say() { printf '\n\033[1m== %s\033[0m\n' "$*"; }
pause() { if [ "${PAUSE:-0}" = 1 ]; then read -rp $'\n[Enter] ' _; fi; }

say "1. Without Clobber: the coder silently overwrites the planner"
"$clobber" --db "$out/off.rl" story --mode off
pause

say "2. Shadow mode: the same story, recorded"
"$clobber" --db "$out/shadow.rl" story --mode shadow
pause

say "3. Protect mode: the stale write is refused, the coder reads again"
"$clobber" --db "$out/protect.rl" story --mode protect
pause

say "4. The graph (open it in a browser)"
"$clobber" --db "$out/shadow.rl" report --out "$out/story-report.html"
pause

say "5. At scale: 5 agents, 20 updates each, 3 shared tasks"
for mode in off shadow protect; do
  "$clobber" --db "$out/team-$mode.rl" demo --agents 5 --mode "$mode"
done
"$clobber" --db "$out/team-shadow.rl" report --out "$out/team-report.html"

say "Done. Explore in Neo4j Browser:"
echo "  relate serve --database $out/shadow.rl --bolt 7687"
echo "  then open https://browser.neo4j.io and connect to bolt://localhost:7687"
