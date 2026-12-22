import json, os, re, subprocess, sys, tempfile, importlib.util

ROOT = os.environ.get("VMB_ROOT", "/Volumes/WORK/MEN/bench/vibemem")
DATA, HARNESS = f"{ROOT}/data", f"{ROOT}/harness/VibeMemBench/scripts"

def targets():
    return json.load(open(f"{DATA}/targets20.json"))

def workdir(t):
    return "/" + t["repo"].split("/")[1]

def sh(*a, **k):
    return subprocess.run(list(a), capture_output=True, text=True, errors="replace", **k)

def _vendor():
    sys.path.insert(0, f"{HARNESS}/vendor")
    spec = importlib.util.spec_from_file_location("vmb_eval", f"{HARNESS}/vendor/eval.py")
    m = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(m)
    return m

def score(t, patch, timeout=1800):
    """The benchmark's own scoring: apply patch + hidden tests, run its test command, use its log parser,
    and require exactly the expected set of passing tests. Returns (resolved, detail)."""
    if not patch.strip():
        return False, "empty patch"
    ev = _vendor()
    cfg = t["install_config"]
    cmds = ev.normalize_command_list(cfg.get("test_cmd", []), "test_cmd", t["instance_id"])
    with tempfile.TemporaryDirectory(dir=f"{ROOT}/tmp") as d:
        open(f"{d}/patch.diff", "w").write(patch if patch.endswith("\n") else patch + "\n")
        open(f"{d}/test_patch.diff", "w").write(t["test_patch"])
        ap = "git apply -v --3way --recount --ignore-space-change --whitespace=nowarn "
        script = "\n".join(["set -e", "git reset --hard HEAD", ap + "/patches/patch.diff", ap + "/patches/test_patch.diff", *cmds])
        name = f"score-{os.getpid()}-{os.path.basename(d)}"
        try:
            c = sh("docker", "create", "--name", name, "--platform", "linux/amd64", "-w", workdir(t), t["image_name"], "/bin/bash", "-c", script)  # with network, like the official scorer: some test commands fetch dependencies
            if c.returncode or sh("docker", "cp", f"{d}/.", f"{name}:/patches").returncode:
                raise SystemExit("docker: " + c.stderr[-300:])
            r = sh("docker", "start", "-a", name, timeout=timeout)
        except subprocess.TimeoutExpired:
            return False, "scoring timed out"
        finally:
            sh("docker", "rm", "-f", name)
    out = (r.stdout or "") + (r.stderr or "")
    parsed = {ev._normalize_test_name(k): v for k, v in ev.get_parser(cfg["log_parser"])(out).items()}
    passed = {k for k, v in parsed.items() if v == "PASSED"}
    want = {ev._normalize_test_name(n) for n in t["PASS_TO_PASS"] + t["FAIL_TO_PASS"]}
    ok = passed == want
    return ok, "" if ok else f"missing {sorted(want - passed)[:4]} extra {sorted(passed - want)[:4]} rc {r.returncode}: {out[-300:] if not passed else ''}"

TAKE = "git add -A >/dev/null 2>&1; git diff --cached --binary HEAD"

def sections(patch):
    """The patch split per file."""
    return [x for x in re.split(r"^(?=diff --git )", patch, flags=re.M) if x.startswith("diff --git ")]

def pristine(t):
    """What the untouched image already differs from its own commit by (left-over archives, lock files)."""
    p = f"{ROOT}/pristine/{t['instance_id']}.diff"
    if not os.path.exists(p):
        r = sh("docker", "run", "--rm", "--platform", "linux/amd64", "--network", "none", "-w", workdir(t), t["image_name"], "bash", "-c", TAKE)
        if r.returncode:
            raise SystemExit("docker: " + r.stderr[-300:])
        os.makedirs(os.path.dirname(p), exist_ok=True)
        open(p, "w").write(r.stdout)
    return open(p).read()

def own_changes(t, patch):
    """The agent's patch without the files that were already like that before it started."""
    before = {x.strip() for x in sections(pristine(t))}
    return "".join(x if x.endswith("\n") else x + "\n" for x in sections(patch) if x.strip() not in before)
