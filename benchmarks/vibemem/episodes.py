"""History trajectories → the neutral episode format MEN imports (and Claude-style transcripts for v2)."""
import json, re, sys
from common import *

def episode(path):
    ms = json.load(open(f"{DATA}/{path}"))
    ms = ms["messages"] if isinstance(ms, dict) else ms
    user = next((m["content"] for m in ms if m["role"] == "user"), "")
    m = re.search(r"<pr_description>\s*(?:Consider the following PR description:)?(.*?)</pr_description>", user, re.S)
    ask = (m.group(1) if m else user).strip()
    steps, res = [], {x.get("tool_call_id"): x for x in ms if x["role"] == "tool"}
    for x in ms:
        if x["role"] != "assistant":
            continue
        note = (x.get("content") or "").strip() or (x.get("reasoning_content") or "").strip()
        for c in x.get("tool_calls") or []:
            try:
                cmd = json.loads(c["function"]["arguments"])["command"]
            except Exception:
                continue
            r = res.get(c["id"])
            if not r:
                continue
            out = re.sub(r"^<returncode>-?\d+</returncode>\s*<output>\s*|\s*</output>\s*$", "", r.get("content") or "")
            rc = (r.get("extra") or {}).get("returncode")
            if rc is None:
                q = re.search(r"<returncode>(-?\d+)", r.get("content") or "")
                rc = int(q.group(1)) if q else 0
            if rc == -1 or "COMPLETE_TASK_AND_SUBMIT" in cmd:
                continue
            steps.append({"cmd": cmd, "rc": rc, "out": out[-4000:], "note": note[:2000]})
            note = ""
    diff = next((x.get("content") or "" for x in reversed(ms) if x["role"] == "exit"), "")
    return {"id": path.split("/")[3], "ask": ask, "steps": steps, "diff": diff if "diff --git" in diff else ""}

if __name__ == "__main__":
    for t in targets():
        es = [episode(h) for h in t["history"]]
        print(t["instance_id"], len(es), "episodes", sum(len(e["steps"]) for e in es), "steps", sum(1 for e in es if e["diff"]), "with a diff")
