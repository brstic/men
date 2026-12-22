"""Minimal MCP server (stdio): one tool, `bash`, which runs inside one container. argv: container workdir"""
import json, os, subprocess, sys

BOX, WD = sys.argv[1], sys.argv[2]
TOOL = {"name": "bash", "description": "Run a shell command in the repository's container. State does not persist between calls except on disk; the working directory is always the repository root.",
        "inputSchema": {"type": "object", "required": ["command"], "properties": {"command": {"type": "string"}, "timeout": {"type": "integer", "description": "seconds, at most 600 (default 180)"}}}}

MEN = {k: os.environ[k] for k in ("VMB_FAIL_MEN", "VMB_FAIL_REPO", "MEN_HOME", "HOME", "PATH") if k in os.environ}
shown = set()

def at_failure(out):
    """What MEN's hook adds to the result of a failed command (v3 only), each record once per run."""
    if "VMB_FAIL_MEN" not in MEN:
        return ""
    try:
        r = subprocess.run([MEN["VMB_FAIL_MEN"], "preview", "--failure", "--", out[-6000:]], capture_output=True, text=True, cwd=MEN["VMB_FAIL_REPO"], timeout=20,
                           env={**MEN, "MEN_VAULT_KEYSTORE": "off", "MEN_NO_BACKGROUND": "1"})
    except Exception:
        return ""
    k = r.stdout[:400]
    if not r.stdout.strip() or k in shown:
        return ""
    shown.add(k)
    return "\n<system-reminder>\nPostToolUseFailure hook additional context: " + r.stdout.strip() + "\n</system-reminder>"

def run(a):
    t = max(5, min(int(a.get("timeout") or 180), 600))
    try:
        r = subprocess.run(["docker", "exec", "-w", WD, BOX, "timeout", str(t), "bash", "-lc", a["command"]], capture_output=True, timeout=t + 60)
        rc, out = r.returncode, (r.stdout + r.stderr).decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        rc, out = 124, "(timed out)"
    if len(out) > 10000:
        out = out[:5000] + f"\n… {len(out) - 10000} characters left out …\n" + out[-5000:]
    return f"exit code {rc}\n{out}" + (at_failure(out) if rc else ""), rc

for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if "id" not in m:
        continue
    q = m.get("method")
    if q == "initialize":
        r = {"protocolVersion": m["params"].get("protocolVersion", "2025-06-18"), "capabilities": {"tools": {}}, "serverInfo": {"name": "box", "version": "1"}}
    elif q == "tools/list":
        r = {"tools": [TOOL]}
    elif q == "tools/call":
        text, rc = run(m["params"].get("arguments") or {})
        r = {"content": [{"type": "text", "text": text}], "isError": False}
    else:
        r = {}
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
