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

## 4. What the GL thread spends it on (`P2GAME_GLES_SKIP`, `P2GAME_GLES_PHASES`)

Diagnostic switches in `p2gles/src/bridge/mod.rs`: `P2GAME_GLES_SKIP=world,dyn,skin,particles,hud`
leaves that part out of the frame (`skin`: draws skinned meshes as rigid, wrong picture, right cost);
`P2GAME_GLES_PHASES=1` does a `glFinish` after every phase and prints per-phase time every 5 s
(it serialises the GPU and adds tile flushes, so use it for proportions only).
Run: spawn view from script frame 100, +180° view from frame 600, 60 s, p50 of the 5 s windows:

| skipped | spawn view | +180° view | draws | tris | GL draw+swap (+180°) |
|---|---|---|---|---|---|
| nothing | 26.3–26.7 | 42.2 | 864 | 249k | 40.1 |
| world | 25.1–26.0 | 30.0 | 402 | 122k | 26.3 |
| dyn meshes | 25.6–26.3 | 29.5 | 492 | 125k | 16.9 |
| skin | 26.2–26.8 | 43.3 | 841 | 244k | 40.8 |
| particles | 26.1–27.1 | 38.7 | 839 | 248k | 38.3 |
| hud | 25.7–26.5 | 40.2 | 850 | 244k | 38.5 |

- World and dynamic meshes cost about the same (~12 ms each) at about the same triangle count
  (123k and 119k): roughly **0.1 ms per 1000 triangles** for both, and the whole frame follows
  triangles (104k tris → GL 14 ms, 253k → 41 ms). With the earlier result (a quarter of the pixels:
  no change) the GL thread is limited by **vertex/triangle throughput**, not by fragments.
- Skinning itself is free (the shader's 4-joint blend is not the cost): the price is in the
  triangle count, not in how a vertex is computed. Matrix upload per draw is not it either.
- Particles: 25 draws and 1.1k triangles cost 3.5 ms (blended, large, fill-bound).
  HUD: 8 draws cost 2 ms (blended full-screen quads, fill-bound). Both are candidates for cheap wins.
- The `phases` run agrees: dyn meshes 12 ms at the spawn view with only 48 draws / 14k triangles
  of dynamic meshes there, but 24–31 ms in the other views.

Where to cut (ordered by expected gain, none implemented yet): fewer triangles for dynamic meshes
(NPCs/props far away or small on screen: mesh LOD), better world culling for the 535 world draws /
150k triangles in the +90°/+180° views (zones/portals/PVS, per-cell frustum + distance), cheaper
particles/HUD blending (half-res or fewer overdraw layers).
Question to answer first: which meshes make up the 119k dynamic triangles (census by mesh name).

## 5. Who makes the dynamic triangles, and skeletal LOD (`P2GAME_GLES_CENSUS`, `P2GAME_LOD_SCALE`)

Census of the dynamic draws in the +180° view (values are per camera pass, about half of the
per-frame numbers; shares are right): skinned characters farther than 60 m are ~60% of the dynamic
triangles (about 1.6k triangles each), 30–60 m another ~14%. Rigid dynamic objects beyond 60 m are
numerous (~175 draws) but cheap in triangles (~13k).

The character meshes ship four LODs (pedestrian: 2286 / 1580 / 782 / 217 faces); the game always
built LOD 0. Now `p2anim::rig` also builds the coarser levels and `rigs.rs::pose_rigs` swaps a rig's
`Mesh3d` by distance (12 / 25 / 45 m, 10% hysteresis, DrawScale-aware; `P2GAME_LOD_SCALE=k` scales the
distances, `0` = off).

| +180° view, 60 s | LOD off | LOD on |
|---|---|---|
| draws / triangles | 855 / 240.5k | 861 / 171.8k (−29% tris) |
| frame p50 (ms) | 41.6–42.8 | 39.7–41.6 |
| GL draw+swap | 38.9–39.2 | 37.9 |

A 29% cut in triangles buys only ~1.3 ms (3%). **The GL thread's time follows the number of draw calls
(~0.03–0.05 ms per draw on this driver/CPU), not the triangles**: spawn 290 draws → 14 ms, +90° 769 → 32 ms,
+180° 855 → 39 ms, +270° 120 → 6.7 ms, and the skip tests above (−370 dynamic draws = −13 ms,
−460 world draws = −12 ms). Panfrost's per-draw CPU cost on an A55 (uniform/state validation) is the
suspect, so the lever is fewer draws: batch characters' sections, instance or merge rigid props,
cull far/small dynamic objects, merge world chunks. LOD stays (it is free, saves triangles/memory
bandwidth) but is not the answer by itself.

## 6. Fewer draw calls (done on the PC, board verification pending)

The standalone `p2gles` viewer reproduces the game's world draw counts on the PC with the same
camera (`p2gles --game DIR --map suburbs-3 --cam 3537,-12296,-4294,YAW,0 --screenshot x.png` prints
draws/tris): +180°: 632 draws / 153k tris against 535 / 151k in the game, so it is a deterministic
proxy for world draw counts. `P2GLES_HIST=1` prints a histogram of the baked chunks: of 1953 draw
records 1310 (67%) have under 200 triangles and carry 15% of the triangles.

1. **Chunk merging** (`p2gles::renderer::merge_small_chunks`, `P2GLES_MERGE_TRIS`, default 400, 0 = off):
   neighbouring chunks of one material (not blended) are merged 2x2/4x4/8x8/16x16 while their union
   stays under the triangle budget. World draws / triangles by budget (yaw 200 / 16584 / 32968 / 49352):

   | budget | spawn | +90° | +180° | +270° |
   |---|---|---|---|---|
   | 0 (before) | 240 / 97k | 645 / 177k | 632 / 153k | 81 / 32k |
   | 400 | 250 / 107k | 463 / 181k | 511 / 161k | 101 / 38k |
   | 1500 | 225 / 136k | 360 / 203k | 450 / 191k | 103 / 55k |
   | 4000 | 195 / 172k | 299 / 247k | 397 / 260k | 99 / 98k |

   Screenshots at budgets 0 / 400 / 1500 are pixel-identical in all four views. Merging trades some
   culling precision (spawn and +270° get a few draws and some triangles worse, the heavy views
   gain 20–45% of the draws). Whether it pays depends on the real per-draw cost: to be measured.
2. **Tiny rigid props** (`collect.rs`, `P2GAME_MIN_PX`, default 2, 0 = off): rigid dynamic meshes
   whose bounding sphere has under ~2 px radius (at 480 lines) are not drawn.
3. **Skeletal LOD** (section 5, `P2GAME_LOD_SCALE`).

Board check (when it is back): `tools/board-views-ab.sh <binary>` runs the four views for base /
merge / minpx / lod / all / merge1500 and prints p50 per window and draws/tris.

## 7. The `ui_frame` bucket on the PC: `hud_bench`

`Frontend` (the script UI: HUD `PostRender`, interactions, input) now lives in the `p2game` library
(Bevy-free), so `examples/hud_bench.rs` runs it headless on top of the world tick:
`POSTAL2_DIR=<POSTAL2Editor> cargo +stable run --release -p p2game --no-default-features --example hud_bench -- suburbs-3 300`
(callgrind: `--toggle-collect=hud_bench::bench_ui`, warm-up frames are not collected).

suburbs-3, spawn: **0.43 ms per UI frame on x86 = ~4 ms on the A55** (the `ui_frame` 4.4–4.8 ms of the
board log), 1595 script statements and 12 canvas items per frame, 2.5 M instructions per frame
(1566 per statement), identical on every run. It is pure VM interpretation: `place` 13%, `eval_value` 11%,
`read` 10%, `eval` 7%, `invoke_fi` 4%, allocator 3%; string-keyed canvas lookups (`MaterialDb::find/size`,
`Library::package`, `CanvasContext::font`, SipHash) ~1–2% in total. No cheap win left in the host
side; only a faster VM or fewer script statements would move it.

## 8. The windowed game on the PC (main-thread test bed) and what it found

`tools/pc-windowed-ab.sh` (+ `tools/docker-host/`): the x86-64 windowed build runs in Docker under Xvfb
with Mesa software GL. The GPU is slow software rendering, so only the main thread is meaningful; the
scene is the board's (suburbs-3 spawn, 286 draws / 106k tris). Main thread per frame on the PC:
game 2.2 ms (script 0.65, anim 0.7, physics 0.35, ai 0.4), systems: ui_frame 0.68, post_update 0.44,
pre_update 0.23, dyn_meshes 0.23, pose_rigs 0.08: ~4.0 ms, ~6x less than on the A55 (26 ms) with the
same shape. `perf` works in a `--privileged` container (frame pointers kept). On-CPU profile of the main
thread: `game.tick` 50% (`tick_anims` 34% including the frame hooks: ai 9.7%, physics 8.5%,
`update_attachments` 5.6%), `ui_frame` 15.7%, `dyn_meshes` 5.8%, `draw_frame` 3.9%, `pose_rigs` 2.1%;
by crate uscript 26%, p2collide 10.7%, bevy_ecs 6%, hashing 0.4%, getenv 0.3%, Bevy transform
(`mark_dirty_trees`) 1.8%. Bevy itself is a small part of the main thread on this scene.

Found and fixed:
- Terrain traces walked every grid cell of the box around the sweep (`Heightfield::for_tris` on the
  sweep's AABB). The AI's occlusion checks (camera to every visible pawn, windowed only, so invisible to
  `tick_bench`) are long diagonal lines: `for_tris_along` visits only the band of cells along the sweep, in
  the same order (randomized test against the old walk). `ai` hook 0.38–0.43 -> 0.20–0.21 ms,
  main thread 4.0–4.1 -> 3.86–3.88 ms (-5%), game state hash unchanged.
- Parallel per-actor animation work (`P2GAME_ANIM_THREADS=n`, hash-identical): slower on the PC
  (anim 0.70 -> 0.86 ms with 3 workers; hand-over cost), so off by default; a config in the board A/B.

## 9. PGO (profile-guided optimization) for the interpreter

`tools/docker-host/pgo-x86.sh`: builds `tick_bench` + `hud_bench` instrumented (`-Cprofile-generate`), trains on
suburbs-3 (600 + 300 frames) and estates, merges with `llvm-profdata` (rustup `llvm-tools-preview` inside the
project's own `.rustup-home`) and rebuilds with `-Cprofile-use`. x86-64 result (same machine, A/B):

| | plain | PGO |
|---|---|---|
| `hud_bench` instructions per UI frame (callgrind) | 750.1 M / 300 frames | 644.6 M (-14%) |
| `tick_bench` instructions per tick (callgrind) | 1154.9 M / 300 frames | 1187.1 M (+2.8%) |
| `tick_bench` wall ms/frame (3 runs) | 0.681 0.691 0.692 | 0.587 0.594 0.705 (-13% in 2 of 3) |
| game state hash | 769417601ac1d4f1 | 769417601ac1d4f1 |

Fewer instructions in the UI frame and better layout (more time saved than instructions) in the tick. The x86
profile also applies to the aarch64 build (`tools/docker-host/build-p2rust-pgo.sh`: no "no profile data" or hash
mismatch warnings for the hot crates), so the shipped build can use it without running anything on the board;
a profile collected on the board itself (instrumented aarch64 binary) would match even better. Board check:
`tools/board-pgo-ab.sh <dir>` (plain and PGO benches, A B B A) and the PGO dist game binary in `board-views-ab.sh`.

PGO trained also on the windowed game (`tools/docker-host/pgo-win-gen.sh`: instrumented x86 windowed build, run under
Xvfb through the four views for 90 s, merged with the bench profiles, `pgo-win-use.sh`). Main thread of the windowed
game on the PC (`tools/pc-windowed-ab.sh`, A P P A, same source):

| | plain (A1, A2) | PGO (P1, P2) |
|---|---|---|
| main-thread total | 3.91, 3.92 ms | 3.70, 3.37 ms (mean -10%) |
| post_update / pre_update | 0.45 / 0.23 | 0.36 / 0.17 |
| ui_frame / dyn_meshes | 0.70 / 0.24 | 0.63 / 0.20 |
| anim / ai | 0.72 / 0.20 | 0.65 / 0.16 |

The Bevy-side systems gain as much as the VM (-15..-20%), since their code and the frame collection are in the profile.
The aarch64 dist game for the board: `tools/docker-host/build-p2rust-pgo-game.sh`.

## 10. Per-frame compaction of the world's draw calls (`P2GLES_COMPACT`, default on)

At +180° the game draws 561 calls: ~100 dynamic and ~460 from the baked world (after `P2GAME_MIN_PX` removed about 180
tiny props, 864 -> 561). The world's calls are one per (material x map cell); `Renderer::render` now gathers the visible
chunks of one material into one index range per frame (copy into a streamed index buffer, `glDrawRangeElements` with the
union vertex range so the driver does not scan), so a material costs one call however many cells show it, and the culling
stays per cell. Standalone `p2gles` on the real map (draws / triangles; pixel-identical to the old path in all four views):

| view | per chunk (before) | compacted | merge budget 400 (old idea) |
|---|---|---|---|
| spawn | 240 / 97k | **105** / 97k | 250 / 107k |
| +90° | 645 / 177k | **211** / 177k | 463 / 181k |
| +180° | 632 / 153k | **285** / 153k | 511 / 161k |
| +270° | 81 / 32k | **45** / 32k | 101 / 38k |

No extra triangles (unlike merging at bake time, which also lost culling): the bake-time merge of section 6 was removed.
Cost: copying the visible indices each frame (~2 MB at 180k triangles). Board: `tools/board-views-ab.sh` (`base` vs `compact`).

## 11. Smaller main-thread wins (all measured on the PC, game state hash unchanged)

| change | measure | before -> after |
|---|---|---|
| `Value` 40 -> 32 bytes (boxed `DelegateTo`, size test) | callgrind, tick_bench / hud_bench | 1409.1 M -> 1387.7 M (-1.5%) / 749.4 M -> 731.6 M (-2.4%) |
| dynmesh tracker on a fixed-seed fast hash | windowed bench, `dyn_meshes` | 0.24 -> 0.20 ms (-15%) |
| line sweeps: plane + edge prefilter (`sweep_core`, bit-identical on 200k random cases incl. near-edge lines) | `trace_bench`, 40k sight-like lines on suburbs-3 | 8.1-8.3 -> 6.5-7.0 us per trace (-17%), same checksum |
| terrain traces: band of cells (section 8) | windowed bench, `ai` hook | 0.40 -> 0.20 ms |

Interpreter (same bench, callgrind; state hash unchanged, save round-trip output identical to before):
- variables with a hitting inline cache are read straight from their slot, no `Place` built (tick -2.4%, UI frame -7.4%);
- struct member names are `Rc<str>` (`FieldName`): reading a struct value copied every name `String` (4.3 M string
  allocations per 300 ticks, mostly colour structs in the HUD): UI frame a further -3.5%.
  Together: tick 1387.5 M -> 1352.3 M (-2.5%), UI frame 731.2 M -> 653.6 M (-10.6%).
- Tried and dropped: the same fast path for assignments and ++/-- (+2..4%: it bloats the hot `eval_value`).

Tried and dropped: splitting `Vm::place` into a small hot function and a cold one (+-0.3%, PGO already lays code out);
parallel per-actor animation on the PC (slower, kept behind `P2GAME_ANIM_THREADS`).

## 12. HUD / menu batches: state caching in `render_canvas`

Each canvas batch uploaded seven uniforms (three through temporary `Vec`s, all through string-keyed `HashMap` lookups) and
rebound three textures, whether or not they had changed; the GL thread's HUD phase was ~2 ms for 8 draws (section 4), and
menus have hundreds of batches. Locations are now resolved once per frame and uniforms, textures and blend state are set
only when they differ from the previous batch. Windowed game on the PC: the HUD is pixel-identical apart from the animated
heart icon (which differs between runs of the same binary as well). Board effect to be measured (`P2GAME_GLES_PHASES=1`, `hud`).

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
