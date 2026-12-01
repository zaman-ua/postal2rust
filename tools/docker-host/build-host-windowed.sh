#!/bin/bash
# Windowed (Bevy + GLES) x86-64 build of p2game for PC tests under Xvfb (see run-host-windowed.sh).
# Run: docker run --rm -v $PWD:/w debian:trixie /w/build-host-windowed.sh
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends ca-certificates curl gcc libc6-dev pkg-config git libasound2-dev libudev-dev libxkbcommon-dev libwayland-dev libx11-dev >/dev/null
export CARGO_HOME=/w/.cargo-home RUSTUP_HOME=/w/.rustup-home PATH=/w/.cargo-home/bin:$PATH
cd /w/postal2rust
export CARGO_TARGET_DIR=/w/host-target-win RUSTFLAGS="-C force-frame-pointers=yes"
P=${P2_PROFILE:-release}
cargo build --profile $P -p p2game --bin p2game 2>&1 | grep -E -A8 "^error" | head -60; true
ls -la $CARGO_TARGET_DIR/$P/p2game
chown -R $(stat -c %u:%g /w/postal2rust) $CARGO_TARGET_DIR 2>/dev/null || true
echo BUILD_OK
