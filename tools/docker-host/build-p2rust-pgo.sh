#!/bin/bash
# aarch64: benches with and without PGO (release) and the game with PGO (dist). Profile: /w/pgo-data/merged.profdata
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
BASE="-C target-cpu=cortex-a55 -C force-frame-pointers=yes"
T=aarch64-unknown-linux-gnu
echo "== benches without PGO"
CARGO_TARGET_DIR=/w/p2rust-target-fp RUSTFLAGS="$BASE" cargo build --release -p p2game --no-default-features --example tick_bench --example hud_bench --target $T 2>&1 | grep -E "^error" -A6 || true
echo "== benches with PGO"
CARGO_TARGET_DIR=/w/p2rust-target-pgo RUSTFLAGS="$BASE -Cprofile-use=/w/pgo-data/merged.profdata" cargo build --release -p p2game --no-default-features --example tick_bench --example hud_bench --target $T 2>&1 | tee /w/pgo-arm-bench.log | grep -E "^error" -A6 || true
echo "== game with PGO (dist)"
CARGO_TARGET_DIR=/w/p2rust-target-pgo RUSTFLAGS="$BASE -Cprofile-use=/w/pgo-data/merged.profdata" cargo build --profile dist -p p2game --bin p2game --target $T 2>&1 | tee /w/pgo-arm-game.log | grep -E "^error" -A6 || true
for f in p2rust-target-fp/$T/release/examples/tick_bench p2rust-target-pgo/$T/release/examples/tick_bench p2rust-target-pgo/$T/release/examples/hud_bench p2rust-target-pgo/$T/dist/p2game; do ls -la /w/$f; done
echo "profile warnings (bench build): $(grep -c 'no profile data' /w/pgo-arm-bench.log) no-data, $(grep -ci 'mismatch\|hash' /w/pgo-arm-bench.log) mismatch-ish"
grep -E "uscript|p2game|p2anim|p2physics|p2collide" /w/pgo-arm-bench.log | grep -c "no profile data" || true
echo PGO_ARM_OK
