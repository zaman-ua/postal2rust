#!/bin/bash
# board PGO training run: two saves, a walk, a fight. Needs p2g-pgogen and p2g-wrap here.
cd /home/zaman/games/postal2rust
if ps -eo comm | grep -qE "^(Postal2Rust|p2g-)"; then echo "a game is already running"; exit 1; fi
mkdir -p /tmp/p2pgo; chmod 777 /tmp/p2pgo
./view.sh p2g-wrap pg1.log 200 P2_SECS=60 P2GAME_SPIKE_SCRIPT_MS= >/dev/null; echo "1: $(ls /tmp/p2pgo | wc -l) profiles"
./view.sh p2g-wrap pg2.log 200 P2_SECS=60 P2GAME_SPIKE_SCRIPT_MS= P2GAME_AUTOLOAD=21 >/dev/null; echo "2: $(ls /tmp/p2pgo | wc -l)"
./pilotq.sh p2g-wrap pg3.log P2_SECS=65 >/dev/null; echo "3: $(ls /tmp/p2pgo | wc -l)"
./fight.sh p2g-wrap pg4.log 260 P2_SECS=160 >/dev/null; echo "4: $(ls /tmp/p2pgo | wc -l)"
du -sh /tmp/p2pgo; grep -ac panicked pg1.log pg2.log pg3.log pg4.log; sync
