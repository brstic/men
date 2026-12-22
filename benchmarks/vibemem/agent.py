"""One agent run: Claude Code headless (no settings, hooks or built-in tools) working only through
the container's shell. argv: instance condition repetition"""
import json, os, sys, tempfile, time, uuid
from common import *

EMPTY = tempfile.mkdtemp(prefix="vmb-empty-")  # no CLAUDE.md in any parent folder
MODEL = os.environ.get("VMB_MODEL", "haiku")
SYSTEM = ("You are a software engineer working in a repository through one tool, `bash`, which runs commands in its container (no network). "
          "Implement what the request asks in the source code. Do not edit existing tests or configuration files such as pyproject.toml, setup.cfg or package.json unless the request is about them. "
          "Look at the code first, make the change, check it by running the relevant tests or a small script, remove temporary files, and stop when done. Answer with one short sentence at the end.")

def main(iid, cond, rep):
    t = next(x for x in targets() if x["instance_id"] == iid)
    out = f"{ROOT}/runs/{MODEL}/{cond}/{iid}/{rep}"
    if os.path.exists(f"{out}/result.json"):
        return json.load(open(f"{out}/result.json"))
    os.makedirs(out, exist_ok=True)
    mem = ""
    if cond != "off":
        p = f"{ROOT}/memory/{cond}/{iid}.txt"
        mem = open(p).read().strip()
        if not mem:  # nothing injected = the same request as without memory: not run twice, counted as such
            return {"instance": iid, "cond": cond, "rep": rep, "same_as": "off"}
    iface = t.get("interface") or ""
    ask = f"<request>\n{t['problem_statement']}\n</request>\n" + (f"\n<interface>\n{iface}\n</interface>\n" if iface else "")
    if mem:
        ask += f"\n<system-reminder>\nUserPromptSubmit hook additional context: {mem}\n</system-reminder>\n"
    box = "vmb-" + uuid.uuid4().hex[:10]
    wd = workdir(t)
    r = sh("docker", "run", "-d", "--name", box, "--platform", "linux/amd64", "--network", "none", "--memory", "2500m", "--pids-limit", "2000", "-w", wd, t["image_name"], "sleep", "infinity")
    if r.returncode:
        raise SystemExit(r.stderr)
    a = time.time()
    try:
        here = os.path.dirname(os.path.abspath(__file__))
        fail = {"VMB_FAIL_MEN": os.environ["VMB_MEN"], "VMB_FAIL_REPO": f"{ROOT}/stores/{iid}/repo", "MEN_HOME": f"{ROOT}/stores/{iid}/home"} if cond.startswith("v3") else {}
        cfg = json.dumps({"mcpServers": {"box": {"command": sys.executable, "args": ["-I", f"{here}/box_mcp.py", box, wd], "env": dict({k: os.environ[k] for k in ("DOCKER_HOST", "DOCKER_CONFIG", "PATH", "HOME") if k in os.environ}, **fail)}}})
        env = dict(os.environ, MCP_TOOL_TIMEOUT="700000", MEN_IN_HOOK="1")
        try:
            r = sh("claude", "-p", "--model", MODEL, "--restricted", "--strict-mcp-config", "--mcp-config", cfg, "--tools", "", "--allowedTools", "mcp__box__bash",
                   "--system-prompt", SYSTEM, "--no-session-persistence", "--max-budget-usd", "1.5", "--output-format", "stream-json", "--verbose", input=ask, cwd=EMPTY, env=env, timeout=2400)
            log, err = r.stdout, r.stderr
        except Exception as e:
            log, err = (getattr(e, "stdout", None) or b""), str(e)[-400:]
            log = log.decode("utf-8", "replace") if isinstance(log, bytes) else log
        open(f"{out}/log.jsonl", "w").write(log)
        ev = [json.loads(l) for l in log.splitlines() if l.startswith("{")]
        fin = next((e for e in reversed(ev) if e.get("type") == "result"), {})
        if not fin or (fin.get("is_error") and fin.get("num_turns", 0) <= 1) or "limit" in str(fin.get("result", "")).lower()[:120]:
            raise SystemExit(f"NO RESULT {iid} {cond} {rep}: {str(fin)[:400]} {err[-400:]}")  # not recorded: a limit or an outage is not an outcome
        d = sh("docker", "exec", "-w", wd, box, "bash", "-c", "git add -A >/dev/null 2>&1; git diff --cached --binary HEAD")
        patch = d.stdout
        open(f"{out}/patch.diff", "w").write(patch)
    finally:
        sh("docker", "rm", "-f", box)
    b = time.time()
    ok, why = score(t, patch)
    u = fin.get("usage", {})
    res = {"instance": iid, "cond": cond, "rep": rep, "resolved": ok, "why": why[-500:], "steps": sum(1 for e in ev if e.get("type") == "assistant" for c in e["message"]["content"] if c.get("type") == "tool_use"),
           "in": u.get("input_tokens", 0) + u.get("cache_read_input_tokens", 0) + u.get("cache_creation_input_tokens", 0), "out": u.get("output_tokens", 0), "usd_equivalent": fin.get("total_cost_usd"),
           "agent_s": round(b - a), "score_s": round(time.time() - b), "end": fin.get("subtype"), "patch_lines": patch.count("\n")}
    json.dump(res, open(f"{out}/result.json", "w"), indent=1)
    return res

if __name__ == "__main__":
    print(json.dumps(main(sys.argv[1], sys.argv[2], int(sys.argv[3]))))
