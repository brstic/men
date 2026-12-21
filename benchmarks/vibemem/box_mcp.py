"""Minimal MCP server (stdio): one tool, `bash`, which runs inside one container. argv: container workdir"""
import json, os, subprocess, sys

BOX, WD = sys.argv[1], sys.argv[2]
TOOL = {"name": "bash", "description": "Run a shell command in the repository's container. State does not persist between calls except on disk; the working directory is always the repository root.",
        "inputSchema": {"type": "object", "required": ["command"], "properties": {"command": {"type": "string"}, "timeout": {"type": "integer", "description": "seconds, at most 600 (default 180)"}}}}

def run(a):
    t = max(5, min(int(a.get("timeout") or 180), 600))
    try:
        r = subprocess.run(["docker", "exec", "-w", WD, BOX, "timeout", str(t), "bash", "-lc", a["command"]], capture_output=True, timeout=t + 60)
        rc, out = r.returncode, (r.stdout + r.stderr).decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        rc, out = 124, "(timed out)"
    if len(out) > 10000:
        out = out[:5000] + f"\n… {len(out) - 10000} characters left out …\n" + out[-5000:]
    return f"exit code {rc}\n{out}", rc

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
