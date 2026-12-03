#!/bin/bash
# Postal2Rust launcher. Put your POSTAL 2 install (the folder with System/, Maps/, Textures/ ...)
# next to this script as ./data, or pass its path: P2_DATA=/path/to/POSTAL2 ./run.sh
cd "$(dirname "$0")"
DATA=${P2_DATA:-./data}
export P2GAME_FULLSCREEN=${P2GAME_FULLSCREEN:-1}
export P2_TEX_SKIP_MIPS=${P2_TEX_SKIP_MIPS:-1}   # quarter-size textures: less RAM, little visible loss on small screens
export P2GAME_FAR_TICK=${P2GAME_FAR_TICK:-3}     # far NPCs think every 3rd frame (1 = every frame)
exec ./Postal2Rust --game "$DATA" "$@" < /dev/null > postal2rust.log 2>&1
