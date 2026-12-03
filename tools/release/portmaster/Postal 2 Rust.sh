#!/bin/bash
# PortMaster launcher for Postal2Rust (POSTAL 2 on a Rust engine). Needs your own copy of the game in
# ports/postal2rust/data (the folder with System/, Maps/, Textures/, Sounds/, StaticMeshes/ ...).

XDG_DATA_HOME=${XDG_DATA_HOME:-$HOME/.local/share}
if [ -d "/opt/system/Tools/PortMaster/" ]; then
  controlfolder="/opt/system/Tools/PortMaster"
elif [ -d "/opt/tools/PortMaster/" ]; then
  controlfolder="/opt/tools/PortMaster"
elif [ -d "$XDG_DATA_HOME/PortMaster/" ]; then
  controlfolder="$XDG_DATA_HOME/PortMaster"
else
  controlfolder="/roms/ports/PortMaster"
fi
source $controlfolder/control.txt
[ -f "${controlfolder}/mod_${CFW_NAME}.txt" ] && source "${controlfolder}/mod_${CFW_NAME}.txt"
get_controls

GAMEDIR="/$directory/ports/postal2rust"
cd "$GAMEDIR"
> "$GAMEDIR/log.txt" && exec > >(tee "$GAMEDIR/log.txt") 2>&1

if [ ! -d "$GAMEDIR/data/System" ] && [ ! -d "$GAMEDIR/data/system" ]; then
  pm_message "Copy your POSTAL 2 game folder into ports/postal2rust/data (System, Maps, Textures ...)."
  sleep 5
  pm_finish
  exit 1
fi

# Saves and settings stay in the port folder.
export P2_USER_DIR=${P2_USER_DIR:-$GAMEDIR/user}
mkdir -p "$P2_USER_DIR"
export SDL_GAMECONTROLLERCONFIG="$sdl_controllerconfig"
export P2GAME_SDL=1                  # full screen through SDL2 on KMS/DRM
export P2GAME_LOCK_RES=${P2GAME_LOCK_RES:-640x480}
export P2_TEX_SKIP_MIPS=1            # quarter-size textures: fits in 1-2 GB of RAM
export P2GAME_FAR_TICK=${P2GAME_FAR_TICK:-3}
export P2FX_TRACER_WIDTH=${P2FX_TRACER_WIDTH:-2} P2FX_TRACER_GLOW=${P2FX_TRACER_GLOW:-2} P2FX_TRACER_LIFE=${P2FX_TRACER_LIFE:-1.2}   # easier to see on a small screen
# The game reads the pad itself (evdev); Start+Select quits. gptokeyb only provides the hotkey kill.
$GPTOKEYB "postal2rust.${DEVICE_ARCH}" &
pm_platform_helper "$GAMEDIR/postal2rust.${DEVICE_ARCH}"
./postal2rust.${DEVICE_ARCH} --game "$GAMEDIR/data" "$@"

pm_finish
