<div align="center">

# Postal 2 Rust · Handheld

**English** · [Русский](README.ru.md)

**POSTAL 2 on cheap ARM boards and handhelds, without Bevy.**<br>
Based on [lukaisimcard/postal2rust](https://github.com/lukaisimcard/postal2rust), with its own OpenGL ES renderer and a lot of speed work.

![Rust](https://img.shields.io/badge/Rust-2024-dea584?logo=rust&logoColor=white)
![OpenGL ES](https://img.shields.io/badge/OpenGL%20ES-3.0-5586a4)
![Platform](https://img.shields.io/badge/platform-Linux%20ARM64-4a4a4a)
![Bevy](https://img.shields.io/badge/Bevy-removed-c0392b)
![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-2f6f9f)

<img src="docs/media/hero.jpg" alt="First-person gameplay with the assault rifle on the board" width="100%">

[About](#about) ·
[Screenshots](#screenshots) ·
[Speed](#speed) ·
[Playing](#playing) ·
[Building](#building) ·
[What changed](#what-changed-from-upstream) ·
[Known issues](#known-issues)

</div>

---

## About

[postal2rust](https://github.com/lukaisimcard/postal2rust) by **lukaisimcard** is a clean-room engine that loads the maps, meshes, textures, sounds and compiled UnrealScript of an installed copy of **POSTAL 2** and runs them. The game logic is the game's own script bytecode on a custom UnrealScript VM. The original project is built on the [Bevy](https://bevyengine.org) engine and targets desktop PCs.

This project takes that engine to **weak ARM hardware**. On a TV box with a Mali-G31 the Bevy version ran at about 3.5 fps; here it runs at 30-60 fps.

- **Bevy is gone.** The game draws with its own OpenGL ES 3 renderer (`p2gles`) in a plain `winit` window. Bevy, wgpu and naga are not in the dependency tree at all (585 → 277 crates, a board binary under 10 MB).
- **The engine got cheaper** for a 4-core Cortex-A55: occlusion culling, merged world geometry, adaptive detail, a faster script interpreter, faster collision and pathfinding, compressed textures, streamed music, quieter far-away NPCs.
- **Handheld defaults:** fixed 800x480, fullscreen, settings tuned for small GPUs.

> [!NOTE]
> **Work in progress.** Like the upstream project this is an unofficial, unfinished port. The whole game can be played, but expect differences from the original and some bugs.

> [!IMPORTANT]
> This repository contains **no game assets** and **no original or decompiled game code**. Everything is read at runtime from a legitimately owned install, for example the Steam *POSTAL 2* (POSTAL2Complete) edition.

## Screenshots

This build at its native 800x480 (the top one on the board itself).

<table>
  <tr>
    <td width="50%"><img src="docs/media/trailer.jpg" alt="The Dude's trailer"></td>
    <td width="50%"><img src="docs/media/estates.jpg" alt="Estates"></td>
  </tr>
  <tr>
    <td align="center"><sub>Home</sub></td>
    <td align="center"><sub>Estates at dusk</sub></td>
  </tr>
  <tr>
    <td><img src="docs/media/paradise.jpg" alt="Lower Paradise"></td>
    <td><img src="docs/media/junkyard.jpg" alt="Junkyard"></td>
  </tr>
  <tr>
    <td align="center"><sub>Lower Paradise</sub></td>
    <td align="center"><sub>The junkyard</sub></td>
  </tr>
  <tr>
    <td><img src="docs/media/mall.jpg" alt="East Mall"></td>
    <td><img src="docs/media/police.jpg" alt="Police station"></td>
  </tr>
  <tr>
    <td align="center"><sub>East Mall</sub></td>
    <td align="center"><sub>The police station</sub></td>
  </tr>
</table>

## Speed

Measured on an **X96 Air P3** TV box: Amlogic S905X3 (4x Cortex-A55), Mali-G31 MC1, 4 GB RAM, Debian trixie, Mesa Panfrost, 800x480. Real play on a save game (a scripted walk and a fight), frame time median / 95th percentile.

| Build | Frame time | FPS |
|---|---|---|
| Upstream Bevy port, suburbs-3 | ~285 ms | ~3.5 |
| Original game (i386) through box64 | | 17-19 |
| This project before Bevy was removed (own renderer, Bevy for the rest) | 24.4 / 30.1 ms | ~41 |
| **This project, walk** | **22.4 / 28.6 ms** | **~45** |
| **This project, fight** | **23.5 ms** median | **~43** |

Heavy town views run at about 40 fps, lighter ones at 50-60.

## Playing

You need an **ARM64 Linux** device with **OpenGL ES 3.0** and your own copy of POSTAL 2 on the device. Under X11 (or XWayland on a Wayland desktop) the game opens a normal window; on a bare console (handheld distributions such as dArkOS, ArkOS, ROCKNIX) it draws full screen through SDL2 on KMS/DRM. Tested on the X96 Air P3 TV box (Mesa Panfrost, X11) and the Anbernic RG353V (dArkOS, Mali's own driver: 640x480, about 40 fps; run with `P2GAME_LOCK_RES=640x480`). Drivers without DXT texture support get the textures decoded at load time.

```sh
./p2game --game /path/to/POSTAL2Complete
./p2game --game /path/to/POSTAL2Complete --map suburbs-1   # start on a map
```

Saves and settings go to `~/.local/share/postal2rust` (`P2_USER_DIR` moves them).

Useful switches (environment variables):

| Variable | Effect |
|---|---|
| `P2GAME_FAR_TICK=3` | Calm NPCs far from the player run their scripts every 3rd frame (1 = every frame, as the original) |
| `P2_TEX_SKIP_MIPS=1` | Quarter-size world textures (saves memory) |
| `P2GLES_MSAA=4` | 4x anti-aliasing, about +2 ms per frame on a Mali-G31 |
| `P2GLES_OCCLUDE=0` | Turn off occlusion culling |
| `P2FX_TRACERS=original` | Bullet tracers exactly as in the original (thin and faint); `P2FX_TRACER_WIDTH` / `_GLOW` / `_LIFE` tune them |
| `P2GAME_LOCK_RES=0` | Allow resolutions other than 800x480 |

Controls are the game's own: your `User.ini` bindings are read, so keyboard and mouse work as in POSTAL 2 (see the [upstream list](https://github.com/lukaisimcard/postal2rust#controls)).

**Gamepad** (any pad Linux sees as `/dev/input/event*`, e.g. Xbox through the `xpad` driver) uses the game's own Xbox layout: left stick to move, right stick to look, RT fire, LT alt-fire, A jump, B unzip (piss) / back, X use item, Y hands, LB/RB previous/next weapon, d-pad throw / inventory, Start menu, Back map, L3 crouch, R3 kick. `P2GAME_PAD_SPEED` sets the look speed (default 11), `P2GAME_PAD=0` turns pads off.

## Building

Cross-compile from x86_64 Debian trixie:

```sh
sudo dpkg --add-architecture arm64 && sudo apt update
sudo apt install gcc-aarch64-linux-gnu libasound2-dev:arm64 pkg-config
rustup target add aarch64-unknown-linux-gnu

export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc
export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_PATH=/usr/lib/aarch64-linux-gnu/pkgconfig PKG_CONFIG_SYSROOT_DIR=/
export RUSTFLAGS="-C target-cpu=cortex-a55"
cargo build --profile dist -p p2game --features arm-board --target aarch64-unknown-linux-gnu
```

**Portable build** (what releases ship): `docker run --rm -v $PWD:/w -w /w debian:buster bash tools/release/build-aarch64.sh`. It builds in Debian buster for any ARMv8 CPU, so the binary needs only glibc 2.28 and runs on older handheld firmware too (ArkOS, Cortex-A35). On the X96 board it is as fast as the Cortex-A55 build. Output in `dist-out/`: `Postal2Rust-linux-aarch64.tar.gz` (binary, `run.sh`) and `postal2rust.zip` (a PortMaster-style port). On GitHub the same script runs from [`release.yml`](.github/workflows/release.yml): push a `v*` tag, or run the workflow by hand in the Actions tab.

The game is `target/aarch64-unknown-linux-gnu/dist/p2game`. `dist` is fat LTO (slow to build, fastest to run); `--release` builds in a few minutes. Profile-guided optimisation with a profile recorded on the device adds another 5-7%: [`tools/board-pgo`](tools/board-pgo).

| Feature | Meaning |
|---|---|
| `window` (default) | The game window: winit + glutin + p2gles |
| `handheld` | Fixed 800x480 panel |
| `arm-board` | `window` + `handheld` |
| `--no-default-features` | Headless only: tests, benches, `--headless`, `--smoke` |

Development checks run on a PC: `cargo test`, `p2game --smoke` (menu, new game, intro, walk, fire, level change; headless or `--windowed`) and the benches in [`crates/p2game/examples`](crates/p2game/examples).

## What changed from upstream

**Rendering**
- `p2gles`, an OpenGL ES 3.0 renderer written for this hardware. The static world is merged into a few hundred draws in 48 m cells, culled by frustum, fog and a software occlusion pass (a town view went from 415 to 243 draws). GL runs on its own thread.
- Adaptive detail: when the GPU falls behind, small far-away objects and character detail go first.
- DXT textures stay compressed on the GPU (world, skins, props, HUD); missing mip levels are built on the CPU; anisotropic filtering 4x.
- Bullet tracers are wider and brighter than the original's barely visible streak, and the player's own start at the gun.

**Engine and scripts**
- UnrealScript interpreter: cached property slots, structs shared until written, name indexes instead of package scans, cached state lookups (`Spawn` 3-5x faster).
- Collision: SAH BVH, early-out SAT, near-first traversal; pathfinding to points twice as fast.
- Calm NPCs the player cannot see update their attachments and scripts less often (behind switches).
- Music is streamed instead of decoded whole (60 MB less per song); loading a save builds collision and the level scene on worker threads.

**Removed with Bevy:** the developer overlay (F3), developer menu (F10), scene editor (F11), `--tour`, real-input replay, the free camera and the standalone Bevy viewers. Windows and macOS builds are not maintained here; on a PC use [upstream](https://github.com/lukaisimcard/postal2rust).

## Known issues

- Everything in the [upstream list](https://github.com/lukaisimcard/postal2rust#known-issues) applies.

## Architecture

| Crate | Purpose |
|---|---|
| `p2game` | The game: install detection, boot, the VM host, AI movement, weapons, HUD, menus, save/load, and the window (`src/native`) |
| `p2gles` | OpenGL ES 3 renderer: world, characters, particles, HUD, occlusion and adaptive detail |
| `p2scene` | Level data for the renderer: BSP, lightmaps, static meshes, terrain, zones |
| `upkg` | Unreal Engine 2 package reader |
| `uscript` | UnrealScript bytecode interpreter |
| `p2physics` / `p2collide` | UE2 actor physics and swept collision |
| `p2anim` | Skeletal animation runtime and model data |
| `p2fx` | Particle emitters and decals |
| `p2sound` / `p2audio` | Positional audio and music |
| `p2canvas` / `p2input` | UE2 Canvas (HUD, menus, fonts) and input bindings |
| `p2matinee` / `p2movie` / `p2save` | Cutscenes, RoQ movies, save games |
| `p2nav` | Path network |

## Credits and legal

The engine is the work of **lukaisimcard** and the contributors of [postal2rust](https://github.com/lukaisimcard/postal2rust); this project adds the handheld port on top. POSTAL 2 is © Running With Scissors. Neither project is affiliated with or endorsed by Running With Scissors. Screenshots show this engine running assets from a legally owned copy of the game.

Licensed under MIT OR Apache-2.0, like the upstream project.
