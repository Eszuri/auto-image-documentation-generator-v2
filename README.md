# 🦀 Dokumentasi Gambar Generator (100% Pure Rust Edition)

Aplikasi desktop native Windows yang ditulis **100% dalam bahasa Rust murni** (`eframe`/`egui` + OpenGL `glow`) — **tanpa ketergantungan `.NET Runtime`, tanpa `WebView2`, dan tanpa Tauri/HTML/JS** — untuk menyusun dan mengekspor banyak gambar ke dokumen Microsoft Word (`.docx`) secara otomatis dan presisi.

---

## 🌟 Keunggulan Edisi Pure Rust

- **Biner Mandiri Tunggal (`AutoDocxGenerator.exe`)**: Tidak memerlukan instalasi runtime tambahan di PC target.
- **Engine OpenXML Streaming Hemat RAM**: Menulis paket `.docx` secara langsung ke arsip ZIP (`Stored` stream copy untuk JPEG/PNG/GIF, serta transcoding otomatis `.webp` $\rightarrow$ PNG agar kompatibel di semua versi Microsoft Word).
- **Presisi Ukuran Fisik Mutlak (`EMU`)**: Ukuran gambar tercetak di halaman Word tepat sesuai pengaturan `cm` atau `inci` terlepas dari perbedaan metadata DPI kamera/scanner (72 DPI, 96 DPI, maupun 300 DPI).
- **Dekode Thumbnail Multi-Core**: Membaca resolusi asli secara instan (< 1 ms) via *header probing* (`imagesize`) dan mendekode *thumbnail* secara paralel di latar belakang menggunakan `rayon` tanpa membekukan UI.
- **Windows Explorer Context Menu & Batch IPC**: Klik-kanan satu atau puluhan gambar di Explorer $\rightarrow$ **"📄 Buat Dokumentasi DOCX"**. Menggabungkan seluruh file pilihan lewat *Named Mutex* + *Named Pipe* menjadi satu dokumen `.docx` di latar belakang lengkap dengan balon notifikasi System Tray.
- **Grid Interaktif Modern (Dark Slate)**:
  - Pengurutan instan berdasarkan waktu file (**Terlama → Terbaru** & **Terbaru → Terlama**).
  - Zoom kolom dinamis `1..6` gambar per baris (`Ctrl + Scroll` atau `Ctrl + 1..6`).
  - Seleksi multi-gambar (`Ctrl + Klik` / `Shift + Klik`) & *smart click-outside unselect*.
  - *Live Batch Grab & Drop* dengan pergeseran kartu *real-time* dan *edge auto-scroll*.
  - Modal pratinjau resolusi penuh (`🔍`, navigasi `←` / `→` / `Esc`) & riwayat *Undo/Redo* (`Ctrl + Z` / `Ctrl + Y`).

---

## ⌨️ Pintasan Keyboard

| Pintasan | Fungsi |
| :--- | :--- |
| `Ctrl + O` | Tambah File Gambar |
| `Ctrl + F` | Tambah Folder Gambar |
| `Ctrl + S` | Buat Dokumen Word (`.docx`) |
| `Ctrl + B` | Pilih Lokasi Simpan (`.docx`) |
| `Ctrl + Z` / `Ctrl + Y` | Batal (Undo) / Ulangi (Redo) |
| `Delete` / `Ctrl + Delete` | Hapus Gambar Terpilih / Kosongkan Semua |
| `Alt + ↑ / ↓` | Pindahkan Gambar Naik / Turun |
| `Ctrl + Scroll` / `Ctrl + 1..6` | Atur Zoom Grid (1 s/d 6 Gambar per Baris) |
| `F1` / `Esc` | Buka Bantuan Pintasan / Tutup Modal |

---

## 🛠️ Cara Build & Installer

Pastikan [Rust Toolchain](https://rustup.rs/) telah terpasang:

```bat
:: Build biner rilis mandiri (target\release\AutoDocxGenerator.exe)
.\build.bat
```

Paket installer resmi (`DokumentasiGambarGenerator-v1.0.1-Setup.exe`) dibangun secara otomatis melalui **GitHub Actions** (`.github/workflows/build-and-release.yml` + `installer.iss`) setiap kali ada *release* atau *tag*.

---

## 💻 Argumen Baris Perintah (CLI)

- `AutoDocxGenerator.exe` — Membuka antarmuka grafis utama (GUI).
- `AutoDocxGenerator.exe --silent "path\img1.jpg" "path\img2.webp"` — Memproses gambar secara senyap di latar belakang ke folder asal gambar.
- `AutoDocxGenerator.exe --register-context-menu` — Mendaftarkan menu klik-kanan Windows Explorer (`HKCU`, tanpa butuh Administrator).
- `AutoDocxGenerator.exe --unregister-context-menu` — Menghapus menu klik-kanan Windows Explorer.
