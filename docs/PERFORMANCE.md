# Performance

What made the game playable on a 4x Cortex-A55 / Mali-G31 TV box, the switches that control it,
and how to measure it. Earlier step-by-step measurement logs live in the git history
(`git log -- docs/perf`).

## Platform and results

X96 Air P3: Amlogic S905X3 (4x Cortex-A55 1.9 GHz), Mali-G31 MC1 (Mesa Panfrost), 4 GB,
Debian trixie, X11, 800x480. Real play from a save, scripted walk and fight (`P2GAME_PILOT`),
frame time median / 95th percentile.

| Build | Walk | Fight |
|---|---|---|
| Upstream Bevy port, suburbs-3 | ~285 ms (3.5 fps) | |
| Original game (i386) through box64 | 17-19 fps | |
| Own GLES renderer, Bevy for the rest | 24.4 / 30.1 ms | 25.8 ms |
| **No Bevy (current)** | **22.4 / 28.6 ms** | **23.5 ms** |

Removing Bevy also saved about 200 MB of memory. Heavy views over the city run at about 40 fps,
light ones at 50-60.

Where a frame goes: the GPU is mostly idle (~14% busy in play); the limit is the main thread
(scripts, physics, animation, AI) and, in wide views, the number of draw calls on the GL thread
(about 0.065 ms per call on this driver, almost independent of pixels and triangles).

## What was done

### Rendering (`p2gles`)
- Own OpenGL ES 3.0 renderer on its own thread: the game prepares frame N+1 while frame N is
  being drawn (`P2GAME_GLES_THREAD=0` draws on the main thread).
- The static world is baked into 48 m chunks; visible chunks are merged into one index buffer
  per material each frame (`P2GLES_COMPACT`).
- Culling: view frustum, fog distance, software occlusion of what is behind walls
  (`p2gles/src/occlude.rs`, `P2GLES_OCCLUDE=0` turns it off, `P2GLES_OCCLUDE_VERIFY=1` checks it).
  The view over the city from a late save: 415 -> 243 draw calls.
- Adaptive detail (`p2gles::adapt`): when the GL thread runs late, small far objects and
  triangles (`P2GLES_TRI_PX`, `P2GAME_MIN_PX`) and character detail (`P2GAME_LOD_SCALE`) go first.
- Textures: DXT stays compressed on the GPU for the world, skins, items and the HUD; missing mip
  levels are built on the CPU (`glGenerateMipmap` stalls 7-13 ms per texture on Mali;
  `P2GLES_GPU_MIPS=1` brings it back); anisotropic filtering x4 (`P2GLES_ANISO=0`).
  World textures load with the top mip dropped (`P2_TEX_SKIP_MIPS`); full size costs +1.4 ms
  median and +7 ms at the 95th percentile.
- GL state caching for the canvas (HUD, menus) and particles.
- Optional 4x MSAA (`P2GLES_MSAA=4`), about +1-2.5 ms a frame.

### Scripts (`uscript`)
- Cached property slots, `Rc<str>` names, a 32-byte `Value`; struct copies shared until the first
  write; locals zeroed from a per-function template.
- Name indexes in packages instead of linear scans (imports, exports, functions): loading a save
  2.9 -> 2.3 s, the first kill of a session -59% instructions.
- `Spawn`: the auto-state lookup is cached per class (bullet effect 0.160 -> 0.046 ms).
- `VisibleActors` / `VisibleCollidingActors` filter by class before tracing sight lines
  (`ZombiePerimeterCheck` 0.33 -> 0.02 ms).
- Calm NPCs far from the player run their scripts every 3rd frame (`P2GAME_FAR_TICK`, 1 = every
  frame as in the original) and update attachments less often when unseen
  (`P2GAME_ATTACH_SLICE`, `P2GAME_ATTACH_STALE`). These change behaviour slightly, hence switches.

### Physics and collision (`p2collide`, `p2physics`)
- BVH built by SAH, nearest-first traversal, precomputed SAT axes, early exit once the nearest
  contact is found, box pre-test for segment queries. Ties are broken by triangle index, so
  results do not depend on traversal order. `FindPathTo(point)` 1.29 -> 0.69 ms.
- Destroyed-actor cleanup with a generation-checked reference cache (1.3 -> 0.07 ms a pass).
- Ragdoll step -38%, at most 8 substeps; spawning a severed limb 4.5 -> 0.25 ms.

### Loading and audio
- Collision and render data of a level are built on worker threads while a save loads
  (7.9 -> 4.9 s).
- Music is decoded as a stream in the audio thread instead of whole songs in memory
  (about 60 MB per song; `P2GAME_MUSIC_WHOLE=1` restores the old path).

### Build
- `dist` profile (fat LTO, one codegen unit), `-C target-cpu=cortex-a55`.
- Profile-guided optimisation with a profile recorded on the board gives another 5-7%
  ([`tools/board-pgo`](../tools/board-pgo/README.md)); record it again after notable changes.

### Tried, no gain
- GPU governor `performance` instead of `simple_ondemand`: no difference in A/B runs.
- Resolution 1024x768 vs 800x480: same frame time (not fill-rate bound).
- mimalloc large OS pages (THP already covers it); visiting only non-static actors in the render
  pull; cylinder lookup tables in collision.

## Measuring

All numbers above come from A/B/A/B runs with the same save and the same scripted input;
single runs vary by about ±3%.

- **Scripted play on the board**: `P2GAME_PILOT="roam 14 3"` walks a fixed route;
  `face <pawn>; mdown; wait 10; mup` starts a fight. `P2GAME_AUTOLOAD=N` loads save slot N at frame 40.
  Scripts in [`tools/board-pilot`](../tools/board-pilot). Always run tests with a copy of the
  user folder (`P2_USER_DIR=/tmp/...`): arriving on a map writes an autosave.
- **In-game diagnostics** (in `postal2rust.log`): `hitch:` lines for frames over `P2GAME_HITCH_MS`
  (default 80) with a per-phase breakdown; `gles: slow texture/mesh upload` over
  `P2GLES_SLOW_UPLOAD_MS`; `script spike:` over `P2GAME_SPIKE_SCRIPT_MS`;
  `P2GAME_SCRIPT_PROFILE=1` lists the most expensive scripts every 5 s (slows the game).
- **Camera**: `P2GAME_CAM_LOG=N` prints the camera pose every N frames,
  `P2GAME_CAM_AT="frame:x,y,z,yaw,pitch;..."` pins it. The view direction decides the
  bottleneck, so measure several views.
- **On the PC** (`crates/p2game/examples`): `tick_bench` (game tick; `P2_BENCH_LOAD=N` loads a
  save; 300 warm-up frames on suburbs-3 give state hash `769417601ac1d4f1`, which must not change
  for pure optimisations), `hud_bench`, `fire_bench`, `kill_bench`, `spawn_bench`, `path_bench`,
  `ragdoll_bench`, `cleanup_bench --verify`. Instruction counts with callgrind are steadier than
  wall time.
- **Profiles on the board**: `perf record -F 199 --call-graph fp -t <main thread>`; the build keeps
  frame pointers and symbols for this. Folding scripts: [`tools/perf-analysis`](../tools/perf-analysis).
