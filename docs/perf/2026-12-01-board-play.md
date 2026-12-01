# Board, real play and fixes of 2026-12-01 (evening)

Platform: X96 Air P3 (S905X3, Mali-G31), 800x480 fullscreen, `dist` builds of branch `logic-perf`. Direct LAN `10.77.0.2`.
Save slot 21/18 of the user (suburbs-3, 5700 live actors, 492 dynamic actors). Logs: `postal2rust.log` (`frametimes:`, `frame ...`,
`hitch:`), perf profile of the main thread, `P2GAME_SCRIPT_PROFILE=1` windows.

## Frame cost seen in play (user sessions, before the later fixes)

| | value |
|---|---|
| frame p50 / p95 | 43-48 ms / 85-93 ms (16-23 fps) |
| game phases | 22-31 ms (script 10-16, physics 4-7, anim 4-5, AI 3, ragdoll 0.2-18 in fights) |
| systems | ~13 ms (`wall:*`, `ui_frame` 4.6) |
| GL | 25-39 ms at 400-600 draws; GPU busy only ~14% at 800 MHz |
| hitches (>80 ms) per session | 59-91, 47 of 63 with the game phases < 40% of the frame |

## Main-thread perf profile (15902 samples, ~80 s of play)

game tick 50.5%, `Frontend::frame` 18% (16% script events: HUD/selector), `World::trace` 8.6% inclusive, `update_attachments` 7.4%,
`cleanup_destroyed` 3.6% (fixed), `draw_frame` 4.8%, `dynmesh::update` 4.7%, `render_hidden` 1.9%, `_mi_page_malloc_zero` 2.1%.

## Fixes and their measurements (PC, same-state comparisons)

| change | measurement |
|---|---|
| `cleanup_destroyed` per-actor reference cache (slot generation) | 1303 us -> 72 us per pass (5712 actors); `tick_bench` hash 769417601ac1d4f1 unchanged; `cleanup_bench --verify` equal to the reference over 60 rounds |
| ragdoll: later contact passes query only touching spheres, <= 8 substeps | 0.87 -> 0.54 ms per doll step (518 -> 294 level queries); pose within ~12 uu after 3 s |
| mouse wheel fractions accumulate | hi-res wheel no longer runs the weapon selector end to end (needs the user's confirmation on the board) |
| 800x480 lock on `arm-board` | settings menu offers one mode; log `video: 800x480 Fullscreen` |

## Board pilot run after the fixes (suburbs-3, `P2GAME_PILOT="roam 14 3"`, windowed because scripted)

p50 30.4 ms (32 fps), p95 41 ms, 11 hitches in ~2 min; game 16-17 ms (script 4-5, anim 5, physics 4, AI 1.5). Not comparable to the user's
save: no fights, fewer NPCs.

## Experiments that did not help (kept out)

- Cylinder tables in `p2collide::Shape::radius_along`: 530.5 M -> 530.0 M instructions (compiler already folded it).
- Resolution 1024x768 vs 800x480 on the board bench: same 25/29/30 ms; `mangohud` costs 1.5-2 ms.
- GPU `performance` governor: partial effect on outside-game time (85 -> 52 ms per hitch), not conclusive.
