"""Pull the images of the selected targets (two at a time)."""
import concurrent.futures as cf, json, subprocess, sys, time
DATA = sys.argv[1]
def pull(t):
    a = time.time()
    r = subprocess.run(["docker", "pull", "-q", "--platform", "linux/amd64", t["image_name"]], capture_output=True, text=True)
    print(t["instance_id"], "ok" if r.returncode == 0 else r.stderr.strip()[-200:], f"{time.time()-a:.0f}s", flush=True)
with cf.ThreadPoolExecutor(2) as ex:
    list(ex.map(pull, json.load(open(f"{DATA}/targets20.json"))))
