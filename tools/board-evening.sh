#!/bin/bash
# Everything to check on the board in one go, after it is switched on again.
#   tools/board-evening.sh <dir with p2g-plain p2g-pgo tick_bench-arm* hud_bench-arm*>   (built by the PC, see docs/PERFORMANCE.md)
# 1. copies the binaries, 2. PGO A/B of the headless benches, 3. A/B of the draw-call reductions on four views with the
# plain build, 4. the PGO build with everything on, 5. screenshots of the +180 view (scp'ed back to ./board-shots).
# Nothing here replaces ~/games/postal2rust/Postal2Rust: install the winner by hand (keep Postal2Rust.prev).
set -e
D=${1:?dir}; H=root@${BOARD_IP:-10.77.0.2}; HERE=$(cd "$(dirname "$0")" && pwd)
ping -c1 -W3 ${BOARD_IP:-10.77.0.2} >/dev/null || { echo "board is not reachable"; exit 1; }
scp -q $D/p2g-plain $D/p2g-pgo $H:/home/zaman/games/postal2rust/ 2>&1 | grep -v '^#' || true
ssh $H 'cd /home/zaman/games/postal2rust; chmod +x p2g-plain p2g-pgo; chown zaman:zaman p2g-plain p2g-pgo; df -h / | tail -1' 2>&1 | grep -v '^#'
echo "=== 2. PGO A/B (benches)"; $HERE/board-pgo-ab.sh $D
echo "=== 3. draw-call reductions, plain build"; $HERE/board-views-ab.sh p2g-plain 40
echo "=== 4. PGO build, everything on"; CONFIGS="all" $HERE/board-views-ab.sh p2g-pgo 40
echo "=== 5. screenshots"
P='3537,-12296,-4294'; mkdir -p board-shots
for b in p2g-plain p2g-pgo; do
  ssh $H "cd /home/zaman/games/postal2rust; rm -rf /tmp/p2run; cp -a /home/zaman/.local/share/postal2rust /tmp/p2run; su - zaman -c \"cd ~/games/postal2rust && (P2_USER_DIR=/tmp/p2run DISPLAY=:0 WGPU_BACKEND=gl WGPU_EGL_X11=1 P2GAME_FULLSCREEN=1 P2_TEX_SKIP_MIPS=1 P2GAME_MUTE=1 P2GAME_GLES=1 P2GAME_RES=800x480 P2GAME_HOLD= P2GAME_CAM_AT='1:$P,200,0;700:$P,32968,0' timeout 100 ./$b --game /home/zaman/games/postal2 --map suburbs-3 --profile-secs 50 --no-debug < /dev/null > shot-$b.log 2>&1 &); sleep 36; DISPLAY=:0 XAUTHORITY=/home/zaman/.Xauthority scrot -o shot-$b.png; sleep 20\"" 2>&1 | grep -v '^#' || true
  scp -q $H:/home/zaman/games/postal2rust/shot-$b.png board-shots/ 2>&1 | grep -v '^#' || true
done
ssh $H "DISPLAY=:0 XAUTHORITY=/home/zaman/.Xauthority xrandr --output HDMI-1 --mode 800x480" 2>&1 | grep -v '^#' || true
ls board-shots
