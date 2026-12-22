#!/bin/bash
# real.sh <src seed> <cond> <men> <set> <parallel>: one shared store with its resident process, parallel sessions
pkill -f "seed/$2/men ui"; sleep 1; rm -rf runs/haiku2/$2 runs/haiku/$2
H=$(python3 -c "import hashlib,os;print(hashlib.sha256(os.path.abspath('seed/$2/home').encode()).hexdigest()[:16])"); rm -rf ~/.config/men/near/$H ~/.config/men/spool/$H ~/.config/men/spool/$H.slow
python3 heed.py extend $1 $2 $3; FULL=1 ./live.sh $2 7794; export SET=$4; python3 heed.py run $2 1 $5 haiku | grep "^$2"
[ $4 = 2 ] && python3 trace.py $2
echo "slow marks: $(ls ~/.config/men/spool/$H.slow 2>/dev/null) waiting: $(ls ~/.config/men/spool/$H 2>/dev/null | wc -l) near calls: $(cat ~/.config/men/near/$H/calls)"
sqlite3 seed/$2/home/men.db "select k,substr(v,1,120) from meta where k like 'judge_%'"; pkill -f "seed/$2/men ui"
