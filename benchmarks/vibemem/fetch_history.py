"""Download the history files of the selected targets."""
import concurrent.futures as cf, json, os, sys, urllib.request
DATA = sys.argv[1]
B = "https://huggingface.co/datasets/Tongyi-ConvAI/VibeMemBench/resolve/main/"
ps = sorted({h for t in json.load(open(f"{DATA}/targets20.json")) for h in t["history"]})
def get(p):
    d = f"{DATA}/{p}"
    if os.path.exists(d):
        return
    os.makedirs(os.path.dirname(d), exist_ok=True)
    for i in range(4):
        try:
            b = urllib.request.urlopen(B + p, timeout=60).read()
            open(d + ".part", "wb").write(b); os.rename(d + ".part", d); return
        except Exception as e:
            err = e
    raise err
with cf.ThreadPoolExecutor(8) as ex:
    list(ex.map(get, ps))
print(len(ps), "files")
