#!/bin/bash
# A/B of the draw-call reductions on the board, four views of suburbs-3 per configuration.
# Usage: tools/board-views-ab.sh <binary name on the board> [seconds per view, default 40]
# Configurations (env on the board): base = everything off, then each switch alone, then all on.
# CONFIGS="base compact all" limits the configurations. Prints the p50 of the 5 s windows of each view plus draws/tris. Needs ../bench-p2rust.sh's ssh setup.
BIN=${1:?binary name in ~/games/postal2rust on the board}; SECS=${2:-40}
HOST=root@192.168.8.136; P='3537,-12296,-4294'
FR=$(( SECS * 38 ))   # script frames per view at ~38 fps; windows 2.. of each view are the steady ones
CAMV="1:$P,200,0;$FR:$P,16584,0;$((2*FR)):$P,32968,0;$((3*FR)):$P,49352,0"
ssh $HOST "cd /home/zaman/games/postal2rust; printf '#!/bin/bash\nexport P2GAME_CAM_AT=\"$CAMV\"\nexec ./$BIN \"\$@\"\n' > camwrap4.sh; chown zaman:zaman camwrap4.sh; chmod +x camwrap4.sh" 2>&1 | grep -v '^#'
run() { # name env...
  local name=$1; shift
  [ -n "$CONFIGS" ] && ! echo " $CONFIGS " | grep -q " $name " && return
  ssh $HOST "cd /home/zaman/games/postal2rust
su - zaman -c \"cd ~/games/postal2rust && DISPLAY=:0 WGPU_BACKEND=gl WGPU_EGL_X11=1 P2GAME_FULLSCREEN=1 P2_TEX_SKIP_MIPS=1 P2GAME_MUTE=1 P2GAME_GLES=1 P2GAME_RES=800x480 P2GAME_HOLD= $* timeout $((4*SECS+240)) ./camwrap4.sh --game /home/zaman/games/postal2 --map suburbs-3 --profile-secs $((4*SECS+25)) --no-debug < /dev/null > ab-$name.log 2>&1\"
echo == $name; grep -E '^frametimes' ab-$name.log | awk '{printf \"%s \", \$5} END {print \"\"}'
grep -E '^gles: [0-9]' ab-$name.log | awk 'NR%$((SECS/5))==0' | sed 's/ms\/frame.*), //; s/; ECS.*//' | tail -5" 2>&1 | grep -v '^#'
}
run base    P2GLES_MERGE_TRIS=0 P2GLES_COMPACT=0 P2GAME_MIN_PX=0 P2GAME_LOD_SCALE=0
run compact P2GLES_MERGE_TRIS=0 P2GLES_COMPACT=1 P2GAME_MIN_PX=0 P2GAME_LOD_SCALE=0
run merge   P2GLES_MERGE_TRIS=400 P2GLES_COMPACT=0 P2GAME_MIN_PX=0 P2GAME_LOD_SCALE=0
run minpx   P2GLES_MERGE_TRIS=0 P2GLES_COMPACT=0 P2GAME_MIN_PX=2 P2GAME_LOD_SCALE=0
run lod     P2GLES_MERGE_TRIS=0 P2GLES_COMPACT=0 P2GAME_MIN_PX=0 P2GAME_LOD_SCALE=1
run all     P2GLES_MERGE_TRIS=0 P2GLES_COMPACT=1 P2GAME_MIN_PX=2 P2GAME_LOD_SCALE=1
run anim3   P2GLES_MERGE_TRIS=0 P2GLES_COMPACT=1 P2GAME_MIN_PX=2 P2GAME_LOD_SCALE=1 P2GAME_ANIM_THREADS=3
ssh $HOST "DISPLAY=:0 XAUTHORITY=/home/zaman/.Xauthority xrandr --output HDMI-1 --mode 800x480" 2>&1 | grep -v '^#'
