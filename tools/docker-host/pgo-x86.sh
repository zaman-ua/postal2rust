#!/bin/bash
# PGO experiment (x86-64 headless benches). Run: docker run --rm -v $PWD:/w -v <POSTAL2Editor>:/g debian:trixie /w/pgo-x86.sh
set -e
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq && apt-get install -y -qq --no-install-recommends ca-certificates curl gcc libc6-dev pkg-config >/dev/null
export CARGO_HOME=/w/.cargo-home RUSTUP_HOME=/w/.rustup-home PATH=/w/.cargo-home/bin:$PATH
rustup component add llvm-tools-preview 2>&1 | tail -1
cd /w/postal2rust
PD=/w/pgo-data; rm -rf $PD; mkdir -p $PD
export POSTAL2_DIR=/g P2_BENCH_WARMUP=300 P2_BENCH_URL='?Game=GameTypes.GameSinglePlayer?SetDay=1'
echo "== instrumented build"
CARGO_TARGET_DIR=/w/pgo-target-gen RUSTFLAGS="-Cprofile-generate=$PD" cargo build -q --release -p p2game --no-default-features --example tick_bench --example hud_bench 2>&1 | grep -E "^error" -A6 || true
echo "== training"
/w/pgo-target-gen/release/examples/tick_bench suburbs-3 600 | grep -E "^tick|state hash"
/w/pgo-target-gen/release/examples/hud_bench suburbs-3 300 | grep "ui frame"
P2_BENCH_URL='?Game=GameTypes.GameSinglePlayer?SetDay=1' /w/pgo-target-gen/release/examples/tick_bench estates 300 | grep -E "^tick|state hash" || true
LP=$(find $RUSTUP_HOME -name llvm-profdata | head -1); echo "profdata: $LP"
$LP merge -o $PD/merged.profdata $PD/*.profraw
ls -la $PD/merged.profdata
echo "== optimized build"
CARGO_TARGET_DIR=/w/pgo-target-use RUSTFLAGS="-Cprofile-use=$PD/merged.profdata -Cllvm-args=-pgo-warn-missing-function" cargo build -q --release -p p2game --no-default-features --example tick_bench --example hud_bench 2>&1 | grep -E "^error|warning: .*profile" -A3 | head -20 || true
echo PGO_OK
