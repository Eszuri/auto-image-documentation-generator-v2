@echo off
echo [1/1] Membangun Biner Rilis Rust (cargo build --release)...
cargo build --release
if %errorlevel% neq 0 (
    echo [ERROR] Gagal melakukan cargo build --release!
    exit /b %errorlevel%
)
echo [SUKSES] File biner mandiri dibuat di target\release\AutoDocxGenerator.exe
