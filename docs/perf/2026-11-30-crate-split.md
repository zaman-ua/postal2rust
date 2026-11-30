# 2026-11-30 — p2anim core/viewer split + p2scene extraction (stage 1 parity check)

Base: `logic-perf` @ 04a835b (A) vs the same tree with the stage 1 crate split (B).
Change is a refactor only; this run checks for regressions, it is not a performance claim.

## Platform

- Board: X96 Air P3 (S905X3, 4x Cortex-A55 `0xd05`, Mali-G31), Debian trixie, kernel 6.18.59-meson64
- Mesa `libgl1-mesa-dri 26.1.6-1~bpo13+1` (Panfrost), GLES renderer (`P2GAME_GLES=1`)
- Governor `performance`, max 1.908 GHz, SoC ~56 °C at start
- Build: `docker run --rm -v $PWD:/w debian:trixie /w/build-p2rust-fp.sh` (release, `--features arm-board`,
  `-C target-cpu=cortex-a55 -C force-frame-pointers=yes`)

## Command

```
BENCH_ENV="P2GAME_GLES=1 P2GAME_RES=800x480 P2GAME_HOLD=" BIN=<binary> ../bench-p2rust.sh split-<tag> 30 suburbs-3
```

Fixed camera (`--profile-secs 30`, no input), 800x480 fullscreen, muted, `P2_TEX_SKIP_MIPS=1`. Order A1 B1 B2 A2.
Numbers are the last 4 `frame` lines (5 s averages each).

## Results (ms/frame)

| run | frame (4 windows)       | game  | systems | render+other | draws | tris   |
|-----|-------------------------|-------|---------|--------------|-------|--------|
| A1  | 29.6 30.3 29.3 29.4     | 15.40 | 13.04   | 1.0          | 289   | 103717 |
| B1  | 30.0 30.0 29.4 29.1     | 15.00 | 13.06   | 1.0          | 289   | 103717 |
| B2  | 29.6 30.0 29.9 29.6     | 15.29 | 13.24   | 1.1          | 289   | 103717 |
| A2  | 29.1 29.7 29.1 30.1     | 15.69 | 13.32   | 1.1          | 289   | 103717 |

Median A 29.55 ms, B 29.75 ms: within run-to-run noise. Peak RSS 1.417 GB both, no swap.
Same set of error lines in the log for A and B.

Breakdown of the last B1 window: game 15.00 [script 3.79, anim 4.67, physics 3.21, ai 1.57,
fx_glue 0.70, audio 0.65, ragdoll 0.36], systems 13.06 [ui_frame 4.85, post_update 2.79,
dyn_meshes 1.74, pre_update 1.25, draw_frame 1.00, pose_rigs 0.77, sync 0.36, spawn_rigs 0.30].

Takeaway for the plan: on this scene the GL side is ~1 ms; Bevy-side systems (`ui_frame`,
`post_update`, `dyn_meshes`, `pre_update`) take ~10 ms of the ~13 ms "systems" bucket, which is
where stages 3–6 can win.

## Follow-up: p2canvas / p2fx core split (C)

Same command, binary with p2canvas and p2fx Bevy adapters behind `bevy` features.

| run | frame (4 windows)       | game  | systems | render+other | draws | tris   |
|-----|-------------------------|-------|---------|--------------|-------|--------|
| C1  | 29.5 29.2 29.9 29.5     | 15.49 | 13.01   | 1.0          | 289   | 103717 |
| C2  | 29.7 29.6 29.7 29.7     | 15.43 | 13.24   | 1.1          | 289   | 103717 |

Within the A range above; same error lines, no panics. The fixed camera exercises few effects,
so this is a smoke check of the refactor, not FX coverage.

## Follow-up: GLES bridge moved to p2gles::bridge (D)

| run | frame (4 windows)       | game  | systems | render+other | draws | tris   |
|-----|-------------------------|-------|---------|--------------|-------|--------|
| D1  | 29.9 29.6 29.3 28.8     | 14.98 | 12.83   | 1.0          | 289   | 103717 |
| A3  | 29.2 29.4 29.2 29.7     | 15.37 | 13.23   | 1.1          | 289   | 103717 |
| D2  | 28.7 29.8 30.5 30.6     | 15.97 | 13.47   | 1.1          | 289   | 103717 |

Parity; render thread still used (`gles: rendering on its own thread`).

## Where the main thread goes (perf, C binary, same scene)

`perf record -F 499 -g --call-graph fp -t <main tid> -- sleep 20` after 70 s warm-up, 5500
samples. Self time grouped by crate (generic code is counted under the first crate name in the
symbol, so Bevy query iteration inside p2game systems lands under bevy_ecs):

| crate | % main thread |
|---|---|
| uscript | 39.1 |
| p2game | 13.6 |
| bevy_* (ecs 8.9, asset 1.0, transform 0.4, camera 0.4, mesh 0.3, ...) | 12.4 |
| p2anim | 8.2 |
| p2physics | 6.8 |
| mimalloc | 4.2 |
| p2collide / upkg / p2fx | 2.7 / 2.6 / 2.4 |

The GL thread draws a frame in ~14 ms and the main thread never waits for it
(`main thread waited 0.00 ms`), so the frame (~29.5 ms) is bound by the main thread. Bevy's own
code is ~12% of it, about 3.5 ms; the Bevy-shaped glue in p2game (dynmesh, collect, sync) adds a
little more. Removing Bevy should be expected to give a few ms per frame, not a step change; the
VM is the larger target. Small side finding: `getenv` shows up at 0.27% (env lookups per frame).

## Stage 3 start: HUD straight from the canvas queue (N) vs through Bevy meshes (O)

Same binary; O = `P2GAME_GLES_HUD_BEVY=1`. Order O1 N1 N2 O2, then N3 O3 N4 O4.

| mode | frame windows (ms) | median |
|---|---|---|
| N (direct) | 30.1 30.2 30.2 29.2 · 29.8 30.2 30.3 30.3 · 28.8 29.8 29.7 29.4 · 29.3 29.6 29.6 29.5 | 29.7 |
| O (Bevy meshes) | 29.9 29.1 29.7 29.6 · 28.7 29.5 29.0 29.3 · 29.3 29.2 29.1 29.4 · 28.8 28.8 29.5 29.5 | 29.3 |

Components the change touches are slightly lower with N (`wall:post_update` 2.59–2.69 vs
2.71–2.72 ms, ECS collect 0.92–0.93 vs 0.95–0.99 ms); the frame difference sits in `game`
(VM, untouched by this change) and inside run-to-run spread. Verdict: neutral for speed, the
point is that the HUD no longer needs Bevy assets. Screenshots (suburbs-3, 800x480) of direct,
Bevy-mesh and the pre-change binary match in the HUD area; differences elsewhere are 9–600
pixels of moving actors.
