#!/usr/bin/env bash
# Cross-compile the Windows x86_64 executable from Linux.
# Requirements: rustup, x86_64-pc-windows-gnu target, and mingw-w64 gcc.
set -euo pipefail
cd "$(dirname "$0")/.."

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found. Install Rust from https://rustup.rs" >&2
  exit 1
fi

if ! rustup target list --installed 2>/dev/null | grep -qx 'x86_64-pc-windows-gnu'; then
  echo "Adding Rust target x86_64-pc-windows-gnu..."
  rustup target add x86_64-pc-windows-gnu
fi

if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
  echo "x86_64-w64-mingw32-gcc not found." >&2
  echo "On Debian/Ubuntu: sudo apt install gcc-mingw-w64-x86-64" >&2
  exit 1
fi

cargo build --release --target x86_64-pc-windows-gnu
mkdir -p dist
cp target/x86_64-pc-windows-gnu/release/datamosh.exe dist/datamosh-windows-x86_64.exe
echo "Built dist/datamosh-windows-x86_64.exe"
