# Board pilot walk and perf helpers (2026-12-02)

These run ON THE BOARD (copy to `/home/zaman/games/postal2rust/`, `chmod +x`, then `sync`: the board resets hard now and then and an
unsynced file comes back zero-filled).

- `pilot.sh <binary> <log> [ENV=value ...]`: one deterministic walk (`P2GAME_PILOT="roam 14 3"`, suburbs-3, 105 s, windowed because it is
  scripted) and a one-line summary (`windows N avg p50 .. avg p95 .. hitches N`). A/B/B/A two binaries or an env switch by calling it in a loop.
- `perf-main-thread.sh`: the walk plus `perf record -F 499 --call-graph fp` of the main thread after 40 s, then `perf script` to
  `/tmp/p2.script.gz` (scp it to the PC).
- `cold-launch-ab.sh <out> capped|uncapped ...`: runs on the PC; cold-cache launches (drop_caches) that survive board resets.

`../perf-analysis/*.py` read the `perf script -F tid,time,event,ip,sym | gzip` output: `leafs.py` (self time by crate and top leaves),
`callers.py <leaf> [depth]`, `incl.py <sym...>` (inclusive/self %), `blocks.py` (off-CPU blocks from `context-switches/period=1/`
samples), `runs.py` (long on-CPU runs).
