#!/bin/bash
# Instrumented windowed x86-64 build (profile-generate) for training under Xvfb.
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends ca-certificates curl gcc libc6-dev pkg-config git libasound2-dev libudev-dev libxkbcommon-dev libwayland-dev libx11-dev >/dev/null
export CARGO_HOME=/w/.cargo-home RUSTUP_HOME=/w/.rustup-home PATH=/w/.cargo-home/bin:$PATH
cd /w/postal2rust
rm -rf /w/pgo-data-win; mkdir -p /w/pgo-data-win
CARGO_TARGET_DIR=/w/pgo-target-win-gen RUSTFLAGS="-Cprofile-generate=/w/pgo-data-win -C force-frame-pointers=yes" cargo build --release -p p2game --bin p2game 2>&1 | grep -E "^error" -A8 | head -30 || true
ls -la /w/pgo-target-win-gen/release/p2game
echo GEN_OK
