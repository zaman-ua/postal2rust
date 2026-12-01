#!/bin/bash
# PGO A/B on the board with the headless benches (deterministic game logic, no GL): per-frame wall time of the
# game tick (tick_bench) and of the script UI frame (hud_bench), plain build against PGO build, A B B A.
# Usage: tools/board-pgo-ab.sh <dir with tick_bench-arm tick_bench-arm-pgo hud_bench-arm hud_bench-arm-pgo>
D=${1:?dir}; H=root@${BOARD_IP:-10.77.0.2}
scp -q $D/tick_bench-arm $D/tick_bench-arm-pgo $D/hud_bench-arm $D/hud_bench-arm-pgo $H:/home/zaman/games/postal2rust/ 2>&1 | grep -v '^#'
ssh $H 'cd /home/zaman/games/postal2rust; chmod +x tick_bench-arm* hud_bench-arm*; chown zaman:zaman tick_bench-arm* hud_bench-arm*
export POSTAL2_DIR=/home/zaman/games/postal2 P2_BENCH_WARMUP=300 P2_BENCH_URL="?Game=GameTypes.GameSinglePlayer?SetDay=1"
for r in plain pgo pgo plain; do
  s=""; [ $r = pgo ] && s="-pgo"
  echo -n "$r tick: "; ./tick_bench-arm$s suburbs-3 600 2>&1 | grep -E "^tick|state hash" | sed "s/.*mean \([0-9.]*\) ms.*/mean \1 ms/; s/ *(.*//" | tr "\n" " "; echo
  echo -n "$r hud:  "; ./hud_bench-arm$s suburbs-3 300 2>&1 | grep "ui frame" | sed "s/.*mean \([0-9.]*\) ms.*/mean \1 ms/"
done' 2>&1 | grep -v '^#'
