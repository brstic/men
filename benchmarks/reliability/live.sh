#!/bin/bash
# start the resident process of a seed with the semantic model: live.sh <cond> <port>
d=$PWD/seed/$1; ln -sfn /Volumes/WORK/MEN/bench/v3/real/models $d/home/models; export MEN_HOME=$d/home MEN_VAULT_KEYSTORE=off MEN_CLAUDE_BIN=/Volumes/WORK/MEN/bench/vibemem/claude-pinned
[ -z "$FULL" ] && export MEN_LLM=0
(cd $d/repo && MEN_NO_BACKGROUND=1 $d/men vectors build | tail -1; nohup $d/men ui --port $2 > $d/ui.log 2>&1 &) ; sleep 8; ls $d/home/locks/*.sock; touch $d/LIVE
