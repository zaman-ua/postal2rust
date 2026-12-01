#!/bin/bash
# aarch64 game (dist) with PGO from /w/pgo-data-win-run/merged-all.profdata (benches + windowed training).
set -e
export DEBIAN_FRONTEND=noninteractive
dpkg --add-architecture arm64
apt-get update -qq
apt-get install -y -qq --no-install-recommends ca-certificates curl gcc libc6-dev gcc-aarch64-linux-gnu libc6-dev-arm64-cross pkg-config git \
  libasound2-dev:arm64 libudev-dev:arm64 libxkbcommon-dev:arm64 libwayland-dev:arm64 >/dev/null
export CARGO_HOME=/w/.cargo-home RUSTUP_HOME=/w/.rustup-home PATH=/w/.cargo-home/bin:$PATH
cd /w/postal2rust
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_PATH=/usr/lib/aarch64-linux-gnu/pkgconfig PKG_CONFIG_SYSROOT_DIR=/
CARGO_TARGET_DIR=/w/p2rust-target-pgo2 RUSTFLAGS="-C target-cpu=cortex-a55 -C force-frame-pointers=yes -Cprofile-use=/w/pgo-data-win-run/merged-all.profdata" cargo build --profile dist -p p2game --bin p2game --target aarch64-unknown-linux-gnu 2>&1 | tee /w/pgo-arm-game2.log | grep -E "^error" -A6 || true
ls -la /w/p2rust-target-pgo2/aarch64-unknown-linux-gnu/dist/p2game
echo "no-profile warnings: $(grep -c 'no profile data' /w/pgo-arm-game2.log)"
echo PGO_GAME_OK
