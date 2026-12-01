#!/bin/bash
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends ca-certificates curl gcc libc6-dev pkg-config git libasound2-dev libudev-dev libxkbcommon-dev libwayland-dev libx11-dev >/dev/null
export CARGO_HOME=/w/.cargo-home RUSTUP_HOME=/w/.rustup-home PATH=/w/.cargo-home/bin:$PATH
cd /w/postal2rust
CARGO_TARGET_DIR=/w/host-target-win-pgo RUSTFLAGS="-Cprofile-use=/w/pgo-data-win-run/merged-all.profdata -C force-frame-pointers=yes" cargo build --release -p p2game --bin p2game 2>&1 | grep -E "^error" -A8 | head -30 || true
ls -la /w/host-target-win-pgo/release/p2game
echo USE_OK
