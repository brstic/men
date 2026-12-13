#!/usr/bin/env bash
# Faza 1 — vertikalni presek, protokolski verni hook payload-i (polja prema code.claude.com/docs/en/hooks).
# init → integracija → user prompt → izmena necommitovanog fajla → namerno neuspešan test → upis razloga
# → prekid procesa (kill -9 usred upisa) → nova sesija → handoff → klikabilan Markdown dokaz.
set -euo pipefail
MEN="${MEN:-$(cd "$(dirname "$0")/.." && pwd)/target/release/men}"
BASE="${BASE:-/Volumes/WORK/MEN/bench/vertical-slice}"
rm -rf "$BASE"; mkdir -p "$BASE"
export MEN_HOME="$BASE/home" MEN_NO_BACKGROUND=1
REPO="$BASE/repo"
mkdir -p "$REPO" && cd "$REPO"
git init -q -b main && git config user.email t@example.invalid && git config user.name test
cat > uploader.py <<'PY'
def upload_retry(send, payload, attempts=3):
    """Retry the upload a few times."""
    last = None
    for i in range(attempts):
        try:
            return send(payload)
        except IOError as e:
            last = e
    raise last
PY
cat > test_uploader.py <<'PY'
import unittest
from uploader import upload_retry
class T(unittest.TestCase):
    def test_backoff_delays(self):
        calls = []
        def send(p):
            calls.append(p)
            raise IOError("down")
        with self.assertRaises(IOError):
            upload_retry(send, "x", attempts=3)
        self.assertEqual(len(calls), 3)
        from uploader import BACKOFF
        self.assertEqual(BACKOFF, [0.1, 0.2, 0.4])
if __name__ == "__main__":
    unittest.main()
PY
git add . && git commit -qm "initial uploader"
hook() { # $1=event, stdin=json
  "$MEN" hook "$1"
}
S1=sess-aaaa-1111
echo "== 1. men init + integrate"
"$MEN" init --name demo | sed 's/^/   /'
"$MEN" integrate claude | tail -n 3 | sed 's/^/   /'
echo "== 2. SessionStart (startup) + UserPromptSubmit"
printf '{"session_id":"%s","transcript_path":"/tmp/none.jsonl","cwd":"%s","hook_event_name":"SessionStart","source":"startup"}' "$S1" "$REPO" | hook SessionStart >/dev/null
printf '{"session_id":"%s","transcript_path":"/tmp/none.jsonl","cwd":"%s","hook_event_name":"UserPromptSubmit","prompt":"Dodaj eksponencijalni backoff u upload_retry (0.1, 0.2, 0.4s)"}' "$S1" "$REPO" | hook UserPromptSubmit >/dev/null
echo "== 3. Edit necommitovanog fajla (PreToolUse/PostToolUse Edit)"
printf '{"session_id":"%s","cwd":"%s","hook_event_name":"PreToolUse","tool_name":"Edit","tool_use_id":"toolu_01","tool_input":{"file_path":"%s/uploader.py","old_string":"x","new_string":"y"}}' "$S1" "$REPO" "$REPO" | hook PreToolUse >/dev/null
cat > uploader.py <<'PY'
import time
BACKOFF = [0.1, 0.2, 0.5]

def upload_retry(send, payload, attempts=3, sleep=time.sleep):
    """Retry the upload with exponential backoff."""
    last = None
    for i in range(attempts):
        try:
            return send(payload)
        except IOError as e:
            last = e
            sleep(BACKOFF[min(i, len(BACKOFF) - 1)])
    raise last
PY
printf '{"session_id":"%s","cwd":"%s","hook_event_name":"PostToolUse","tool_name":"Edit","tool_use_id":"toolu_01","tool_input":{"file_path":"%s/uploader.py"},"tool_response":{"filePath":"%s/uploader.py","success":true}}' "$S1" "$REPO" "$REPO" "$REPO" | hook PostToolUse >/dev/null
echo "== 4. Namerno neuspešan test (pravi proces, pravi exit kod)"
printf '{"session_id":"%s","cwd":"%s","hook_event_name":"PreToolUse","tool_name":"Bash","tool_use_id":"toolu_02","tool_input":{"command":"python3 -m unittest test_uploader"}}' "$S1" "$REPO" | hook PreToolUse >/dev/null
set +e; OUT=$(python3 -m unittest test_uploader 2>&1); RC=$?; set -e
echo "   test exit kod: $RC"
ERR=$(printf '%s' "$OUT" | python3 -c 'import json,sys; print(json.dumps("Exit code %s\n" % sys.argv[1] + sys.stdin.read()))' "$RC")
printf '{"session_id":"%s","cwd":"%s","hook_event_name":"PostToolUseFailure","tool_name":"Bash","tool_use_id":"toolu_02","tool_input":{"command":"python3 -m unittest test_uploader"},"error":%s}' "$S1" "$REPO" "$ERR" | hook PostToolUseFailure >/dev/null
echo "== 5. Upis razloga (kao men_remember preko MCP stdio)"
EV=$("$MEN" search "unittest" --type event --json | python3 -c 'import json,sys; r=json.load(sys.stdin)["results"]; print(next(x["id"] for x in r if x["kind"]=="event:tool_fail"))')
{
  echo '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"0"}}}'
  echo '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  echo "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"men_remember\",\"arguments\":{\"kind\":\"failure_cause\",\"text\":\"test_backoff_delays pada: BACKOFF ima 0.5 umesto 0.4\",\"rationale\":\"korisnik je tražio 0.1/0.2/0.4; treća vrednost je pogrešno upisana\",\"sources\":[\"$EV\"],\"revalidate_paths\":[\"uploader.py\"]}}}"
  echo '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"men_remember","arguments":{"kind":"decision","text":"Backoff se računa u klijentu (upload_retry), ne na serveru","rationale":"server nije pod našom kontrolom; klijent zna broj pokušaja","alternatives":["Retry-After header sa servera","fiksna pauza 1s"],"revalidate_paths":["uploader.py"]}}}'
  sleep 1
} | CLAUDE_PROJECT_DIR="$REPO" "$MEN" mcp 2>/dev/null | python3 -c '
import json,sys
for l in sys.stdin:
    m=json.loads(l)
    if m.get("id")==1: print("   MCP initialize →", m["result"]["protocolVersion"])
    else: print("   men_remember →", m["result"]["structuredContent"].get("id"), m["result"]["structuredContent"].get("status"))'
echo "== 6. Prekid procesa: kill -9 usred upisa (MEN_CRASH_AT=event_before_commit) — sesija nestaje bez Stop/SessionEnd"
set +e
printf '{"session_id":"%s","cwd":"%s","hook_event_name":"PostToolUse","tool_name":"Bash","tool_use_id":"toolu_03","tool_input":{"command":"ls"},"tool_response":{"stdout":"x","stderr":"","interrupted":false}}' "$S1" "$REPO" | MEN_CRASH_AT=event_before_commit "$MEN" hook PostToolUse >/dev/null 2>&1
echo "   hook proces završio sa signalom (rc=$?) — nepotvrđen upis, nema ACK-a"
set -e
"$MEN" verify --json | python3 -c 'import json,sys; v=json.load(sys.stdin); print("   verify ok:", v["ok"], "događaja:", v["events"])'
echo "== 7. Nova sesija (3 nedelje kasnije), korisnik kaže samo „nastavi gde smo stali”"
export MEN_FAKE_NOW_MS=$(( $(date +%s) * 1000 + 21*86400*1000 ))
S2=sess-bbbb-2222
printf '{"session_id":"%s","cwd":"%s","hook_event_name":"SessionStart","source":"startup"}' "$S2" "$REPO" | hook SessionStart | python3 -c 'import json,sys; print(json.load(sys.stdin)["hookSpecificOutput"]["additionalContext"])' | sed 's/^/   | /'
echo "== 8. Markdown dokaz (radi i bez MEN-a)"
"$MEN" export | sed 's/^/   /'
echo "   rg nad Memory/ (bez daemona):"
grep -rn "0.5 umesto 0.4" Memory/ | head -3 | sed 's/^/   /'
grep -rln "Exit code 1" Memory/history/evidence | head -1 | sed 's/^/   dokaz neuspeha: /'
echo "OK: vertikalni presek završen. Repo: $REPO · Memory/INDEX.md"
