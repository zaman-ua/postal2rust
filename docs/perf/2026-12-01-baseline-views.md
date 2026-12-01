# 2026-12-01 — stage 0 baseline: the view direction decides the bottleneck

Base: `logic-perf` @ 2d8f3f2 + `P2GAME_CAM_LOG` (camera pose log, `window.rs::cam_override`).
Build: `docker run --rm -e P2_PROFILE=dist -e P2_FEATURES= -v $PWD:/w debian:trixie /w/build-p2rust-fp-feat.sh`
(dist, **no `arm-board`**, `-C target-cpu=cortex-a55 -C force-frame-pointers=yes`), 109.8 MB.

## Platform

X96 Air P3 (S905X3, 4x A55, Mali-G31), Debian trixie, kernel 6.18.59-meson64, Mesa 26.1.6 (Panfrost),
governor `performance`, 800x480 fullscreen, muted, `P2_TEX_SKIP_MIPS=1`, `P2GAME_GLES=1`, vsync on
(as in `run.sh`). SoC 63.6 °C at the end of the run. Peak RSS ~1.38 GB, no swap.

## 1. `arm-board` does not matter for the GLES path

Spawn view, 30 s, order A B B A (A = previous dist build with `arm-board`, B = same code without it):

| run | frame (4 windows, ms) | game | systems |
|---|---|---|---|
| A1 | 26.6 26.6 26.5 26.6 | 14.36 | 11.33 |
| B1 | 26.5 26.7 26.5 26.4 | 14.14 | 11.37 |
| B2 | 25.9 26.1 26.2 26.7 | 14.21 | 11.59 |
| A2 | 26.4 26.9 27.1 26.8 | 14.36 | 11.51 |

Parity (A 26.6, B 26.4 median), same draws/tris. The no-feature build is the baseline from here on.
Boot: first interactive frame 21.7 s after boot (scene built in 1.75 s).

## 2. Camera at the spawn point, turned around

The spawn view (trailer + shed) is the lightest one. Camera pinned at the spawn position
`3537,-12296,-4294` (Unreal units) with `P2GAME_CAM_AT`, yaw changed by 90° every 800 script
frames, 100 s total, the player/NPC simulation runs as usual. Yaw is in Unreal units (65536 = 360°).

| view | yaw | frame p50 | p95 | draws | tris | game | wall:draw_frame | GL draw+swap | main waited for GL |
|---|---|---|---|---|---|---|---|---|---|
| spawn | 200 | 26.0–26.9 | 29.5–30.9 | 290 | 103.7k | 14.0 | 0.7–1.0 | 14.4 | 0.0 |
| +90° | 16584 | 34.1–34.6 | 35.8–38.1 | 769 | 229k | 13.9 | 6.8–7.6 | 31.8 | 5.4 |
| +180° | 32968 | 42.9–43.1 | 45–49 | 867 | 253k | 14.0 | 16.2 | 40.6 | 13.3 |
| +270° | 49352 | 24.8 | 28.0 | 120 | 35.6k | 12.7 | 0.7 | 6.7 | 0.0 |

(p99 at the 90° switch: 86 ms with a 250 ms hitch in the window right after the camera jump;
other windows p99 ≤ 53 ms.)

Findings:

- Frame time varies 1.7x with the view direction (25 → 43 ms, 40 → 23 fps), matching the in-game
  observation (lights + NPCs behind the player).
- `game` (VM, anim, physics) stays ~14 ms in every view; the difference is entirely in the render
  side. In the heavy views the **GL thread is the bottleneck** (draw+swap 32–41 ms, the main thread
  waits for it 5–13 ms per frame; `wall:draw_frame` grows from 0.7 to 16 ms because the
  queue to the GL thread is full). Triangles x2.4 and draws x3 versus the spawn view.
- In the light views (spawn, +270°) the main thread is the limit (GL 7–14 ms, no waiting),
  as in the crate-split perf analysis. **That analysis (Bevy ≈ 3.5 ms of a main-thread-bound frame)
  holds only for the spawn view.** Removing Bevy cannot help the +180° view: it needs fewer
  draws/triangles or a cheaper GL pass (batching, culling, light/fog cost, overdraw on the G31).
- Stage 0 must therefore include at least these four views per map; the spawn view alone hides
  the GPU-bound case.

## 3. Not fill-rate bound: `P2GAME_GLES_SCALE=0.5` (diagnostic only)

Same four views, 3D rendered at 400x240 (a quarter of the pixels), HUD at 800x480:

| view | frame p50 full res | frame p50 scale 0.5 | GL draw+swap full / 0.5 | draws | tris |
|---|---|---|---|---|---|
| spawn | 26.0–26.9 | 26.2–27.0 | 14.4 / 15.0 | 290 | 103.7k |
| +90° | 34.1–34.6 | 36.0–36.2 | 31.8 / 33.8 | 767 | 226k |
| +180° | 42.9–43.1 | 42.6–43.0 | 40.6 / 40.5 | 857 | 244k |

Four times fewer pixels changed nothing (the +90° view is even 1.5 ms slower, noise/thermal). The
heavy views are **not limited by fragment work**; the GL thread's time scales with draws / triangles
(vertex work, per-draw driver cost, state changes, dynamic uploads or lights drawn as extra passes).
Next step to localise it: per-draw-class GL timing (static cells, dynamic meshes/skinned actors,
canvas, fx) in the GL thread, and a run with dynamic meshes disabled in the +180° view.

## How to reproduce

`P2GAME_CAM_LOG=N` prints `CAM@frame: x,y,z,yaw,pitch` every N script frames (the pose of the
camera as the game placed it, before `P2GAME_CAM_AT` overrides it; use it to find a viewpoint).
`bench-p2rust.sh` pastes `BENCH_ENV` into `su -c '...'`, so a `;` inside `P2GAME_CAM_AT` breaks it:
use a wrapper on the board (`camwrap.sh`: `export P2GAME_CAM_AT="..."; exec ./p2g-cam "$@"`) and
`BIN=camwrap.sh`. Views: `100:P,200,0;900:P,16584,0;1700:P,32968,0;2500:P,49352,0` with
`P=3537,-12296,-4294`, `--profile-secs 100`.

Not done yet: estates, moving camera / roam, HUD/menu, level travel, PSS, binary-size table,
the `P2GAME_GLES_THREAD=0` / `SERIAL_POSE` / `SCALE=0.5` A/B switches (the last one is the quickest
test of the GPU-bound hypothesis).
