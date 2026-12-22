"""Make recipes and counted habits again in the benchmark stores (after a change to the miner). LLM memories stay."""
import json, os, sqlite3
from common import *
MEN = os.environ["VMB_MEN"]
for t in targets():
    b = f"{ROOT}/stores/{t['instance_id']}"; c = sqlite3.connect(f"{b}/home/men.db")
    ids = [r[0] for r in c.execute("SELECT id FROM memories WHERE kind='recipe'")]
    for i in ids:
        c.execute("DELETE FROM memories WHERE id=?", (i,)); c.execute("DELETE FROM links WHERE from_id=?", (i,)); c.execute("DELETE FROM vectors WHERE ref=?", (i,)); c.execute("DELETE FROM fts_mem WHERE ref=?", (i,))
    c.execute("DELETE FROM meta WHERE k LIKE 'habits:%'"); c.execute("DELETE FROM cursors WHERE consumer LIKE 'recipes:%'"); c.execute("DELETE FROM meta WHERE k LIKE 'recipes:%'"); c.commit(); c.close()
    r = sh(MEN, "import-episodes", f"{b}/episodes.jsonl", cwd=f"{b}/repo", env=dict(os.environ, MEN_HOME=f"{b}/home", MEN_VAULT_KEYSTORE="off", MEN_NO_BACKGROUND="1"))
    print(t["instance_id"], len(ids), "→", r.stdout.strip() or r.stderr[-200:])
