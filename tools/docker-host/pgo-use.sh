#!/bin/bash
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq && apt-get install -y -qq --no-install-recommends ca-certificates curl gcc libc6-dev pkg-config >/dev/null
export CARGO_HOME=/w/.cargo-home RUSTUP_HOME=/w/.rustup-home PATH=/w/.cargo-home/bin:$PATH
cd /w/postal2rust
CARGO_TARGET_DIR=/w/pgo-target-use RUSTFLAGS="-Cprofile-use=/w/pgo-data/merged.profdata" cargo build --release -p p2game --no-default-features --example tick_bench --example hud_bench 2>&1 | grep -vE "^warning: .*(no profile data|profile data)" | tail -25
ls -la /w/pgo-target-use/release/examples/ | grep -E "tick_bench|hud_bench"
echo PGO_OK
