#!/bin/bash
# one pilot walk on the board, windowed (scripted); usage: pilot.sh <binary> <log name> [env...]
B=$1; L=$2; shift 2
cd /home/zaman/games/postal2rust
rm -rf /tmp/p2run; cp -a /home/zaman/.local/share/postal2rust /tmp/p2run; su - zaman -c "cd ~/games/postal2rust && env P2_USER_DIR=/tmp/p2run $* DISPLAY=:0 WGPU_BACKEND=gl WGPU_EGL_X11=1 P2GAME_FULLSCREEN=1 P2_TEX_SKIP_MIPS=1 P2GAME_MUTE=1 P2GAME_GLES=1 P2GAME_PILOT='roam 14 3' timeout 105 ./$B --game /home/zaman/games/postal2 --map suburbs-3 --no-debug < /dev/null > $L 2>&1"
echo "$L: $(grep -a '^frametimes' $L | awk '{p50+=$5; p95+=$7; n++} END {printf "windows %d avg p50 %.1f avg p95 %.1f", n, p50/n, p95/n}') hitches $(grep -a -c '^hitch:' $L)"
