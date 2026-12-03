#!/bin/bash
# PGO with a profile collected on the board. docker run --rm -e MODE=gen|use [-e PROF=/w/x.profdata] -v $PWD:/w p2-arm-builder /w/build-p2rust-bpgo.sh
#   gen: instrumented dist game (writes LLVM_PROFILE_FILE at a clean exit, e.g. --profile-secs)
#   use: dist game optimised with $PROF
set -e
export CARGO_HOME=/w/.cargo-home RUSTUP_HOME=/w/.rustup-home PATH=/w/.cargo-home/bin:$PATH
cd /w/postal2rust
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_PATH=/usr/lib/aarch64-linux-gnu/pkgconfig PKG_CONFIG_SYSROOT_DIR=/
F="-C target-cpu=cortex-a55 -C force-frame-pointers=yes"
case "$MODE" in
  gen) F="$F -Cprofile-generate=/tmp/p2pgo";;
  use) F="$F -Cprofile-use=${PROF:?} -Cllvm-args=-pgo-warn-missing-function";;
  *) echo "MODE=gen|use"; exit 1;;
esac
export CARGO_TARGET_DIR=/w/p2rust-target-bpgo-$MODE RUSTFLAGS="$F"
cargo build --profile dist -p p2game --bin p2game --features arm-board --target aarch64-unknown-linux-gnu > /w/bpgo-$MODE.log 2>&1 || { grep -E -A6 "^error" /w/bpgo-$MODE.log | head -60; exit 1; }
ls -la $CARGO_TARGET_DIR/aarch64-unknown-linux-gnu/dist/p2game
echo "missing-profile warnings: $(grep -c 'no profile data' /w/bpgo-$MODE.log)"
echo BUILD_OK
