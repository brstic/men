"""One question to Claude without tools, hooks, MCP or instruction files; stops everything at the limit agreed with the user."""
import json,os,subprocess,tempfile,threading,time
CL=os.environ.get("CLAUDE_BIN","claude"); STOP_AT=float(os.environ.get("STOP_AT","1")); EMPTY=tempfile.mkdtemp(); used=[0.0]; lock=threading.Lock()
class Limit(Exception): pass
def watch(events):
    """The share of the weekly limit that is used, from the events Claude Code prints; raises when it is time to stop."""
    for e in events:
        if e.get("type")!="rate_limit_event": continue
        i=e["rate_limit_info"]; u=[w.get("utilization") or 0 for w in i.get("unifiedWindows",{}).values()]
        with lock: used[0]=max(u or [used[0]])
        if i.get("status") not in ("allowed","allowed_warning") or used[0]>=STOP_AT: raise Limit(f"limit used {used[0]:.0%} ({i.get('rateLimitType')}, {i.get('status')})")
def events(text): return [json.loads(l) for l in text.splitlines() if l.startswith("{")]
def ask(prompt,model,tries=4,effort=None):
    if used[0]>=STOP_AT: raise Limit(f"limit used {used[0]:.0%}")
    err=""
    for n in range(tries):
        try: o=subprocess.run([CL,"-p","--model",model,"--setting-sources","","--strict-mcp-config","--tools","","--system-prompt","You are a helpful assistant.","--no-session-persistence","--output-format","stream-json","--verbose"]+(["--effort",effort] if effort else []),input=prompt,cwd=EMPTY,env=dict(os.environ,DISABLE_PROMPT_CACHING="1"),capture_output=True,text=True,timeout=400)
        except subprocess.TimeoutExpired: err="timeout"; continue
        ev=events(o.stdout); r=next((e for e in ev[::-1] if e.get("type")=="result"),None); good=r and not r.get("is_error") and r.get("result")
        try: watch(ev)
        except Limit:
            if not good: raise
        if good: return {"text":r["result"],"usd":r.get("total_cost_usd"),"in":sum(r["usage"].get(k,0) for k in ("input_tokens","cache_creation_input_tokens","cache_read_input_tokens")),"out":r["usage"].get("output_tokens"),"model":next(iter(r.get("modelUsage") or {}),model)}
        err=str((r or {}).get("result"))[:200]+o.stderr[-200:]; time.sleep(5*(n+1))
    raise RuntimeError(err)
