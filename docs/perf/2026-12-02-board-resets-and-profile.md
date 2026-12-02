# 2026-12-02: board resets at game start, main-thread profile of a pilot walk

Platform: X96 Air P3, `dist` build of `logic-perf` (HEAD 5204f12 + earlier), 800x480, direct LAN `10.77.0.2`.
Pilot walk: `P2GAME_PILOT="roam 14 3"` on suburbs-3 (windowed because scripted), logs `hitch:` lines.

## What the board does

- The board resets hard (no shutdown sequence in the journal, `EXT4-fs: recovery complete` on the next boot, recently written
  files come back zero-filled: always `sync` after `scp`, and the root fs mounts with `commit=180`).
- Observed 2026-12-01 evening and 2026-12-02 morning: the reset comes ~35 s after the game process starts, i.e. when the load
  ends and rendering begins, with a cold page cache (right after a boot / after copying a new binary). Warm-cache launches
  (hours of play, the 4 launches at 07:12-07:19) were fine. Temperature at the last sample before a reset: 68 C (trips at 85/95/110),
  CPU 1.9 GHz, GPU 125 -> 800 MHz transitions, free memory ~1 GB, no kernel message. The previous binary resets the same way, so it
  is not a build regression.
- **Not reproducible afterwards**: 6 cold-cache launches in a row (3 with the CPU/GPU capped to 1.2 GHz / 400 MHz for the first 60 s,
  3 without; `drop_caches` before each) all survived, and the board ran 40+ min without a reset (8 launches). Four resets happened
  within 15 min of each other (07:27-07:41) and none before or after, so a load-time cap is not needed; the cause is unknown
  (user suspects the power supply; SDIO Wi-Fi `rtw88_8822cs` read errors appear in every boot log).

## Main thread of the pilot walk (perf, 21860 samples, leaf self time by crate)

uscript 26.7%, p2game 20.7%, p2collide 8.8%, p2anim 8.1%, bevy_ecs 7.6% (mostly our systems inlined in Bevy's system wrappers),
core 5.2%, p2physics 4.4%, malloc 2%. Top leaves: `World::trace` 4.2%, `tick_live_actor` 3.6%, VM eval/exec ~9%, `PhysHost::frame` 2.5%,
`AnimInstance::animate` 2.3%, `AnalogTrack::sample` 2.3%, `draw_frame` 2.1%, `sweep_core` 2.9% + `radius_along` 1.4%,
`render_hidden` 1.9%, `dynmesh::update` 1.5%, `cleanup_destroyed` 1.2% (after the cache fix), `ClassInfo::slot` 1.2%.
Blocked time 13%: futex waits for the GL thread 3.2 s of 45 s, involuntary preemption 2.2 s, no block > 43 ms.
Bevy plumbing is small; the frame is dominated by our own code and the VM, and the profile is flat (no single item above 5%).

## Slow frames

`hitch:` now lists the systems of the frame. With the CPU/GPU capped (first 45-70 s) the hitches are `wall:draw_frame` 40-200 ms
(the main thread waiting for the GL thread at 400 MHz GPU). After the cap is lifted the hitches are 80-120 ms with game phases
17-38 ms and no system above 5 ms; perf shows no off-CPU block that long, so these are frames that are simply long on CPU
(long on-CPU runs of 60-94 ms without a context switch) or preemption by other tasks.

## GPU governor

A/B/B/A on the pilot: `simple_ondemand` p50 31.3/32.4 ms, p95 40.9/45.2, hitches 6/10; `performance` p50 30.8/31.0, p95 40.2/42.2, hitches 10/11.
No difference: do not make it permanent.

## Attachment slicing A/B (board, pilot walk, on/off/on/off)

`P2GAME_ATTACH_SLICE` default 3 vs 1: frame p50 31.4/32.3 vs 31.8/32.6 ms, p95 43.7/45.4 vs 43.1/44.2, hitches 7/9 vs 8/9;
game phase `anim` 4.10/4.11 vs 4.95/5.10 ms. The gain is real but small in this quiet scene (few NPCs); the PC bench on the
user's save (many NPCs) shows -11% instructions per tick.

## Slow frames: what they really are (2026-12-02, after fixing the `hitch:` log)

- The old `hitch:` trigger (Bevy `time.delta`) is half a frame out of phase with the phase counters, so most "slow frames" in steady
  play were reported one frame late with normal phases. `hitch:` now triggers on the wall clock between checks and prints the thread's
  CPU time: steady-play frames longer than 80 ms are script spikes (frame 1299: wall 64 ms, game 48 ms, script 28 ms), not stalls.
- The real 100-200 ms stalls are in the first ~15 s after the load: `wall:draw_frame` 60-160 ms with thread CPU only ~40 ms, i.e. the
  main thread waiting for the GL thread, which uploads each texture on its first draw (`gles: slow texture upload` lines, new in the
  log): 512x512 RGBA8 with 10 mips 9-12 ms, 256x256 5-7 ms, 1024x1024 28-80 ms (UI atlases at load); a turn that reveals several new
  skins uploads 5-10 of them in one frame. After the first interactive frame a 105 s walk still has ~60-80 such uploads.
- Tried: send the textures/mesh of undrawn meshes within 120 m ahead of time (one new image per frame, every 8th frame per mesh):
  hitches 10/6 vs 15/4, GL-wait hitches 4/3 vs 5/3, p50 31.6/30.7 vs 30.5/29.3 ms, slow uploads 79/76 vs 63/59: no gain (uploads are
  needed anyway, the early ones come all at once at the first view), reverted. Idea not tried: warm frames that bypass culling right
  after the scene is built (costs load time), or compressed/halved skins.

## Script spikes found with `P2GAME_SPIKE_SCRIPT_MS=20` (board, pilot walk, new game)

The detector prints, for each frame whose script phase exceeds N ms, the functions and natives that cost the most:

| frame | script ms | what |
|---|---|---|
| 12 (load) | 180-194 | level-start NPC init: `InitFall.DecideNextState` x50, `GotoStateSave` x92 |
| 24 | **471-495** | `FPSGameInfo.PlayMusicAttenuateExt` -> native `PlayMusicAttenuate`: decoding a 5 MB Ogg on the game thread (fixed: the map's songs are decoded on a worker while the level loads; the first PlayMusic waits for it) |
| 245-503, every ~30 frames | 20-58 | `LambController.SetActorTarget` -> `FindPathToward` x2-3, 10-20 ms per call; 73% of a call is `reachable` -> `walk_along` -> `nav_sweep` -> `World::trace` |
| 159, 189 | 21 | `BystanderController.ZombiePerimeterCheck` 10 ms (`foreach VisibleCollidingActors(P2Pawn, 2000)`, one line-of-sight trace per pawn) |
| 67 | 21-25 | player footsteps: `UpdateSurfaceType`, `PlayFootstep`, `DrawFootprint`, first `PlaySound` of a surface |

PC `path_bench` (save 21, 200 calls): `FindPathToward` p50 0.645 / p95 5.9 / max 29 ms, `FindRandomDest` p50 0.457. After the changes
(no per-node property name lookups or allocations in the search, shape features built once, a cheap upper bound before the exact
`radius_along` in the SAT prefilter, per-frame memo of walk tests): p50 0.215 / p95 1.1 / max 10.9 and 0.143 ms. State hash unchanged.
