#!/bin/bash
# Portable aarch64 release build: runs on any ARMv8 handheld/board with glibc >= 2.28
# (built in Debian buster, generic ARMv8 instructions, so Cortex-A35/A53/A55 all work).
# From the repo root:
#   docker run --rm -v $PWD:/w -w /w debian:buster bash tools/release/build-aarch64.sh
# Environment: P2_PROFILE (dist by default), CARGO_HOME/RUSTUP_HOME
# (default local/cargo-home-compat, local/rustup-home-compat). Output in dist-out/:
#   Postal2Rust-linux-aarch64.tar.gz   binary + README
#   postal2rust.zip                    PortMaster-style port (launcher + folder)
#   portmaster-postal2rust/            the port as a folder for a PortMaster-New pull request (ports/postal2rust)
set -euo pipefail
cd "$(dirname "$0")/../.."
ROOT=$PWD
export DEBIAN_FRONTEND=noninteractive
if [ ! -x /usr/bin/aarch64-linux-gnu-gcc ]; then
  # buster is archived
  printf '%s\n' 'deb http://archive.debian.org/debian buster main' 'deb http://archive.debian.org/debian buster-updates main' 'deb http://archive.debian.org/debian-security buster/updates main' > /etc/apt/sources.list
  dpkg --add-architecture arm64
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends ca-certificates curl gcc libc6-dev gcc-aarch64-linux-gnu \
    libc6-dev-arm64-cross pkg-config zip libasound2-dev:arm64 libudev-dev:arm64 libxkbcommon-dev:arm64 libwayland-dev:arm64 >/dev/null
fi
export CARGO_HOME=${CARGO_HOME:-$ROOT/local/cargo-home-compat} RUSTUP_HOME=${RUSTUP_HOME:-$ROOT/local/rustup-home-compat}
export PATH=$CARGO_HOME/bin:$PATH
[ -x "$CARGO_HOME/bin/cargo" ] || curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --no-modify-path
rustup -q target add aarch64-unknown-linux-gnu
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_PATH=/usr/lib/aarch64-linux-gnu/pkgconfig PKG_CONFIG_SYSROOT_DIR=/
export RUSTFLAGS="-C target-cpu=generic -C force-frame-pointers=yes"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$ROOT/local/target-compat}
P=${P2_PROFILE:-dist}
cargo build --locked --profile "$P" -p p2game --bin p2game --features arm-board --target aarch64-unknown-linux-gnu
BIN=$CARGO_TARGET_DIR/aarch64-unknown-linux-gnu/$P/p2game
# The newest glibc symbol the binary needs (must stay at or below the oldest firmware's glibc).
echo "needs $(aarch64-linux-gnu-objdump -T "$BIN" | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1)"

OUT=$ROOT/dist-out
rm -rf "$OUT"; mkdir -p "$OUT"
T=$OUT/Postal2Rust-linux-aarch64
mkdir -p "$T"
cp "$BIN" "$T/Postal2Rust"; aarch64-linux-gnu-strip "$T/Postal2Rust"
cp README.md "$T/README.md"
cp tools/release/run.sh "$T/run.sh"
tar -C "$OUT" -czf "$OUT/Postal2Rust-linux-aarch64.tar.gz" Postal2Rust-linux-aarch64

# PortMaster layout: "Postal 2 Rust.sh" + postal2rust/ (binary, licenses; game files go to postal2rust/gamedata).
PM=$OUT/pm
mkdir -p "$PM/postal2rust/licenses" "$PM/postal2rust/gamedata"
cp "$T/Postal2Rust" "$PM/postal2rust/postal2rust.aarch64"
cp tools/release/portmaster/"Postal 2 Rust.sh" "$PM/"
chmod 644 "$PM/Postal 2 Rust.sh"   # PortMaster convention; the launcher fixes the binary's exec bit itself
touch "$PM/postal2rust/gamedata/PLACE_POSTAL2_FILES_HERE"
cp tools/release/portmaster/LICENSE.postal2rust.txt "$PM/postal2rust/licenses/"
# The port as a folder for a PortMaster-New pull request (ports/postal2rust/ in that repo).
cp tools/release/portmaster/{port.json,gameinfo.xml,README.md,screenshot.png,cover.png} "$PM/"
mv "$PM" "$OUT/portmaster-postal2rust"
# The same as a zip to unpack into ports/ (or drop into PortMaster/autoinstall).
Z=$OUT/zip; mkdir -p "$Z"
cp -r "$OUT/portmaster-postal2rust/postal2rust" "$OUT/portmaster-postal2rust/Postal 2 Rust.sh" "$Z/"
cp tools/release/portmaster/cover.png "$Z/postal2rust/cover.png"
(cd "$Z" && zip -qr "$OUT/postal2rust.zip" "Postal 2 Rust.sh" postal2rust)
rm -rf "$Z"
chown -R "$(stat -c %u:%g "$ROOT")" "$OUT" "$CARGO_TARGET_DIR" "$CARGO_HOME" "$RUSTUP_HOME" 2>/dev/null || true
ls -la "$OUT"
