@echo off
echo [1/1] Membangun Biner Rilis Rust (cargo build --release --locked)...
cargo build --release --locked
if %errorlevel% neq 0 (
    echo [ERROR] Gagal melakukan cargo build --release --locked!
    exit /b %errorlevel%
)
echo [SUKSES] File biner mandiri dibuat di target\release\AutoDocxGenerator.exe
