#!/usr/bin/env bash
set -e
echo "[1/1] Membangun Biner Rilis Rust (cargo build --release --locked)..."
cargo build --release --locked
echo "[SUKSES] File biner mandiri dibuat di target/release/AutoDocxGenerator.exe"
