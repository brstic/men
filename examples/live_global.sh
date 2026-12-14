#!/usr/bin/env bash
# Live check (F8.4) with real Claude Code (`claude -p`, model haiku; a few cents of tokens):
# a brand-new repo, never seen by MEN, must get (1) the user's personal preference recorded in project A
# and (2) a person recorded in project B — through the global hooks and the MCP server alone.
set -euo pipefail
MEN="${MEN:-$(cd "$(dirname "$0")/.." && pwd)/target/release/men}"
BASE="${BASE:-/Volumes/WORK/MEN/bench/live-global}"
MODEL="${MODEL:-haiku}"
rm -rf "$BASE"; mkdir -p "$BASE"
export MEN_HOME="$BASE/home"
mk() { mkdir -p "$BASE/$1" && (cd "$BASE/$1" && git init -q -b main && echo "# $1" > README.md && git add . &&
  git -c user.email=t@example.invalid -c user.name=t commit -qm init); }
mk project-a; mk project-b; mk project-c
(cd "$BASE/project-a" && "$MEN" init --name project-a >/dev/null &&
  env -u CLAUDECODE "$MEN" remember preference "Always answer the user in Serbian (Latin script), briefly" --scope personal >/dev/null)
(cd "$BASE/project-b" && "$MEN" init --name project-b >/dev/null &&
  env -u CLAUDECODE "$MEN" remember fact "Marko Petrović (marko@flashworks-demo.com) maintains the CAN driver and approves changes to can_filter.c" >/dev/null)
echo "== project-c is new; asking Claude there"
cd "$BASE/project-c"
# a clean environment, as from the user's terminal (not the variables of a Claude session this may run in)
env -i HOME="$HOME" PATH="$PATH" USER="${USER:-}" TERM="${TERM:-xterm}" MEN_HOME="$MEN_HOME" \
claude -p "What is Marko's e-mail and what does he maintain? Answer in one sentence." --model "$MODEL" --output-format json \
  --allowedTools "mcp__men__men_recall,mcp__men__men_entity,mcp__men__men_profile" > "$BASE/answer.json" 2> "$BASE/answer.err" || true
python3 - "$BASE/answer.json" <<'PY'
import json, sys, re
d = json.load(open(sys.argv[1])); a = (d.get("result") or "").strip()
print("   answer:", a[:400])
email = "marko@flashworks-demo.com" in a
serbian = bool(re.search(r"[čćšžđ]|\b(je|održava|odrzava|odobrava|drajver|njegov)\b", a))
print(f"   entity from project-b: {'OK' if email else 'MISSING'} · personal preference (Serbian) from project-a: {'OK' if serbian else 'MISSING'}")
sys.exit(0 if email and serbian else 1)
PY
