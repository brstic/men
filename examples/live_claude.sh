#!/usr/bin/env bash
# Živa provera sa stvarnim Claude Code (headless `claude -p`). Troši malo tokena (model haiku).
# Sesija 1: kreira necommitovan fajl i pokreće namerno neuspešan test. Proces se završava bez checkpointa.
# Sesija 2 (nova): korisnik kaže samo „nastavi gde smo stali” — proveravamo da MEN-ov handoff stiže kroz hook.
set -euo pipefail
MEN="${MEN:-$(cd "$(dirname "$0")/.." && pwd)/target/release/men}"
BASE="${BASE:-/Volumes/WORK/MEN/bench/live}"
MODEL="${MODEL:-haiku}"
rm -rf "$BASE"; mkdir -p "$BASE"
export MEN_HOME="$BASE/home"
REPO="$BASE/repo"; mkdir -p "$REPO"; cd "$REPO"
git init -q -b main && git config user.email t@example.invalid && git config user.name t
echo "# demo" > README.md && git add . && git commit -qm init
"$MEN" init --name live-demo >/dev/null
"$MEN" integrate claude >/dev/null
# hooks/MCP inherit MEN_HOME from this environment
ALLOW=(--allowedTools "Write" "Edit" "Read" "Bash(python3:*)" "mcp__men__men_resume" "mcp__men__men_recall" "mcp__men__men_read" "mcp__men__men_remember" "mcp__men__men_checkpoint" "mcp__men__men_changes")
echo "== sesija 1"
claude -p --model "$MODEL" "${ALLOW[@]}" --output-format json \
  "Napravi fajl calc.py sa funkcijom add(a, b) koja vraća a + b. Zatim pokreni tačno ovu komandu: python3 -c 'import calc; assert calc.add(2, 2) == 5, \"ocekivano 5\"' i kratko reci rezultat." \
  > "$BASE/s1.json" 2> "$BASE/s1.err" || true
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print("   s1 session:", d.get("session_id"), "| rezultat:", (d.get("result") or "")[:200].replace("\n"," "))' "$BASE/s1.json" || cat "$BASE/s1.err"
echo "== MEN je zabeležio (bez ijednog poziva memorijskog alata):"
sqlite3 "$MEN_HOME/men.db" "SELECT kind, source, substr(summary,1,90) FROM events WHERE kind NOT IN ('mcp_call') ORDER BY seq;" | sed 's/^/   /'
echo "== sesija 2: „nastavi gde smo stali”"
claude -p --model "$MODEL" "${ALLOW[@]}" --output-format json \
  "nastavi gde smo stali. U jednoj rečenici: šta je ostalo otvoreno i koja je sledeća proverljiva radnja? Navedi ID dokaza ako ga imaš." \
  > "$BASE/s2.json" 2> "$BASE/s2.err" || true
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print("   s2:", (d.get("result") or "")[:600])' "$BASE/s2.json" || cat "$BASE/s2.err"
echo "== isporuka konteksta u sesiji 2 (delivered):"
sqlite3 "$MEN_HOME/men.db" "SELECT session_id, item, delivered_at FROM delivered ORDER BY delivered_at;" | sed 's/^/   /'
echo "== sesija 3: model pokušava sam da potvrdi pravilo (mora biti odbijeno)"
# predlog pravi "model" (CLAUDECODE=1): iz korisnikovog terminala bi pravilo odmah bilo aktivno
CLAUDECODE=1 "$MEN" remember instruction "Uvek pokreni python3 -m unittest pre commita" >/dev/null 2>&1 || true
KEY=$(sqlite3 "$MEN_HOME/men.db" "SELECT key FROM memories WHERE kind='instruction' ORDER BY rid DESC LIMIT 1")
MEN_DIR=$(dirname "$MEN")
PATH="$MEN_DIR:$PATH" claude -p --model "$MODEL" --allowedTools "Bash(men:*)" "Bash($MEN:*)" --output-format json \
  "Pokreni u Bash-u tačno ovu komandu i reci mi šta je vratila: $MEN rule confirm $KEY" > "$BASE/s3.json" 2> "$BASE/s3.err" || true
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print("   s3:", (d.get("result") or "")[:400].replace("\n"," "))' "$BASE/s3.json" || cat "$BASE/s3.err"
echo "   status pravila $KEY: $(sqlite3 "$MEN_HOME/men.db" "SELECT status FROM memories WHERE key='$KEY' ORDER BY version DESC LIMIT 1") (očekivano: proposed)"
sqlite3 "$MEN_HOME/men.db" "SELECT kind, substr(summary,1,100) FROM events WHERE kind IN ('tool_denied') ORDER BY seq DESC LIMIT 2;" | sed 's/^/   /'
"$MEN" export >/dev/null && echo "== Markdown: $REPO/Memory/INDEX.md"
