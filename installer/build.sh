#!/usr/bin/env sh
# Cross-builds RDM for Windows on Linux and packs the installer.
# Needs: rustup target x86_64-pc-windows-gnu, mingw-w64, nsis (makensis).
set -eu
cd "$(dirname "$0")/.."
TARGET=x86_64-pc-windows-gnu
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)

node extension/build.js
cargo build --release --target "$TARGET" -p rdm-app -p rdm-host -p rdm-cli
makensis -V2 -DVERSION="$VERSION" "-DBIN=../target/$TARGET/release" installer/rdm.nsi

OUT="target/RDM-Setup-$VERSION.exe"
SIZE=$(wc -c < "$OUT")
echo "$OUT: $SIZE bytes"
[ "$SIZE" -lt 5242880 ] || { echo "installer is over 5 MB" >&2; exit 1; }
