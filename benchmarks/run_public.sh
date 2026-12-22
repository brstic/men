#!/bin/bash
# Repeats MEN's published measurements that need no account and no model call:
#   1. search on the fictional project: the tuned questions, and the two sets written blind (held-out 7 and 8)
#   2. LongMemEval-S: is the session with the evidence found
#   3. whole-process hook latency on a generated repository
# Needs: rust, git, python3, curl, ~4 GB of disk, about 10 minutes. Usage: benchmarks/run_public.sh [work directory]
# Everything it writes stays in the work directory; your own MEN store is not touched.
set -euo pipefail
cd "$(dirname "$0")/.."
W=${1:-$PWD/target/public-bench}; mkdir -p "$W/out"; W=$(cd "$W" && pwd)
export MEN_VAULT_KEYSTORE=file MEN_NO_BACKGROUND=1 MEN_HOME=$W/men-home
cargo build --release
M=${CARGO_TARGET_DIR:-$PWD/target}/release/men
[ -e "$MEN_HOME/models" ] || "$M" vectors install                       # the static embedding model, ~500 MB
MODELS=$(dirname "$(find -L "$MEN_HOME/models" -name model.safetensors | head -1)")
show() { python3 - "$@" <<'P'
import json, sys
for f in sys.argv[1:]:
    d = json.load(open(f))
    if "by_type" in d: print(f"{f.split('/')[-1]:<28} {d['mode']:<8} evidence in first 5: {d['by_type']['all']['any@5']}%  first: {d['by_type']['all']['any@1']}%  p95 {d['recall_latency_ms']['p95']} ms")
    else: print(f"{f.split('/')[-1]:<28} {d['mode']:<8} R@5 {d['recall_at_5']['men']} (plain FTS {d['recall_at_5']['plain_fts_baseline']})  R@1 {d['recall_at_1']['men']}  no-answer {d['negatives']['men_correct']}  p95 {d['recall_latency_ms']['p95']} ms")
P
}
E=tests/eval; export MEN_EMBED_MODEL=$MODELS MEN_ASKED_CACHE=$W/asked.json; cp $E/asked-v3.json "$MEN_ASKED_CACHE"
for q in v3 heldout7 heldout8; do
  ask=(); [ $q = v3 ] || ask=(--ask=$E/$q.json)
  "$M" eval run $E/dataset-v3.json "$W/eval-$q" --questions ${ask[@]+"${ask[@]}"} > "$W/out/$q.json" 2>/dev/null &
done; wait
F=$W/longmemeval_s_cleaned.json
URL=https://huggingface.co/datasets/xiaowu0162/longmemeval-cleaned/resolve/98d7416c24c778c2fee6e6f3006e7a073259d48f/longmemeval_s_cleaned.json
[ -e "$F" ] || curl -L --fail -o "$F" "$URL"
echo "d6f21ea9d60a0d56f34a05b609c79c88a451d2ae03597821ea3d5a9678c3a442  $F" | shasum -a 256 -c -
"$M" eval longmem "$F" "$W/longmem" > "$W/out/longmemeval.json"
MEN_LONGMEM_CONTROL=1 "$M" eval longmem "$F" "$W/longmem" > "$W/out/longmemeval-control.json"   # wrong questions: must fail
[ -e "$W/corpus" ] || "$M" bench gen "$W/corpus" 10000 1 >/dev/null
"$M" bench run "$W/corpus" "$W/corpus-home" 100 > "$W/out/hooks.json"
show "$W"/out/{v3,heldout7,heldout8,longmemeval,longmemeval-control}.json
echo "hook latency: $W/out/hooks.json · agent benchmark (needs Docker and Claude): benchmarks/vibemem/PROTOCOL.md"
