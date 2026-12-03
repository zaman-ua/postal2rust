## Notes

POSTAL 2 on [Postal2Rust](https://github.com/zaman-ua/postal2rust), a native engine that loads the maps, meshes, textures and sounds of an installed copy of POSTAL 2 and runs the game's own compiled UnrealScript. No game files are included: buy the game (Steam or GOG) and copy the contents of its folder (System, Maps, Textures, Sounds, Music, StaticMeshes, Animations, ...) into `ports/postal2rust/data`.

Thanks to **Running With Scissors** for POSTAL 2, to **lukaisimcard** for the original [postal2rust](https://github.com/lukaisimcard/postal2rust) engine, and to the PortMaster team.

Work in progress: the whole game can be played, but expect differences from the original. About 40 fps at 640x480 on an RG353V (RK3566). Needs 2 GB of RAM.

## Controls

| Button | Action |
|--|--|
| Left stick | Move |
| Right stick | Look |
| R2 / L2 | Fire / alt-fire |
| A | Jump, confirm in menus |
| B | Unzip / back in menus |
| X | Use item |
| Y | Hands |
| L1 / R1 | Previous / next weapon |
| D-pad | Throw, inventory; select in menus |
| Start | Menu |
| Select | Map |
| L3 / R3 | Crouch / kick |
| Start + Select | Quit |

## Compile

```
docker run --rm -v $PWD:/w -w /w debian:buster bash tools/release/build-aarch64.sh
```
