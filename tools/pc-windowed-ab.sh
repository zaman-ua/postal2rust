#!/bin/bash
# The windowed game on the PC: x86-64 build in Docker, run under Xvfb with Mesa's software GL.
# The GPU side is slow software rendering, so only the MAIN THREAD's costs are meaningful (the
# `game ... [script anim physics ai ...]` and `systems [... ui_frame dyn_meshes ...]` buckets of the
# frame log, the same scene as the board: 286 draws / 106k tris at the suburbs-3 spawn).
#
#   docker run --rm -v $PWD:/w debian:trixie /w/local/build-pc.sh   -> local/target-pc/release/p2game
#   docker build -t p2-xvfb local/docker/xvfb                       (once)
#   tools/pc-windowed-ab.sh <name> <binary path> [ENV=value ...]
# Prints the average of the last four 5 s frame lines. Compare A B B A runs of two binaries.
# Profile: run with `--privileged` and `perf record -F 997 --call-graph fp -t <pid>` inside the
# container (the build keeps frame pointers and symbols); `perf report --no-children -g none`.
set -e
N=$1; BIN=$(realpath "$2"); shift 2
G=${POSTAL2_DIR:-$HOME/.local/share/Steam/steamapps/common/POSTAL2Editor}
OUT=${OUT:-/tmp}
docker run --rm --cpuset-cpus=0-5 -v "$(dirname "$BIN")":/b -v "$OUT":/o -v "$G":/g p2-xvfb bash -c "Xvfb :99 -screen 0 800x480x24 >/dev/null 2>&1 & sleep 2; cd /o; export DISPLAY=:99 LIBGL_ALWAYS_SOFTWARE=1 LP_NUM_THREADS=2 P2GAME_GLES=1 P2GAME_RES=800x480 P2GAME_MUTE=1 P2_TEX_SKIP_MIPS=1 P2GAME_HOLD= $*; timeout 200 /b/$(basename "$BIN") --game /g --map suburbs-3 --profile-secs 45 --no-debug > win-$N.log 2>&1"
python3 - "$OUT/win-$N.log" "$N" <<'P'
import re,sys
L=[l for l in open(sys.argv[1]) if l.startswith("frame ")][-4:]
keys=["script","anim","physics","ai","ragdoll","fx_glue","wall:post_update","wall:pre_update","ui_frame","dyn_meshes","pose_rigs","sync","spawn_rigs"]
acc={k:[] for k in keys}; game=[]
for l in L:
    game.append(float(re.search(r"game ([\d.]+) ms",l).group(1)))
    for k in keys:
        m=re.search(re.escape(k)+r" ([\d.]+)",l)
        if m: acc[k].append(float(m.group(1)))
avg=lambda v: sum(v)/len(v) if v else 0
tot=avg(game)+sum(avg(acc[k]) for k in keys[6:])
print(f"{sys.argv[2]} game %.2f | "%avg(game)+" ".join(f"{k.replace('wall:','')} {avg(acc[k]):.2f}" for k in keys)+" | main-thread total %.2f ms"%tot)
P
