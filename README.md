# DLW — Desktop Live Wallpaper (Rust + GPUI)

Alternatif **Lively Wallpaper** ringan dan native untuk Windows, dibangun dengan **Rust** + **GPUI** (Zed's GPU-accelerated UI framework), tanpa FFmpeg dan tanpa WebView2.

![DLW Library](assets/screenshots/library.jpg)

## Performa Ringan (4K 2160p Live Wallpaper)

![DLW Task Manager Performance](assets/screenshots/taskmanager.png)

## Cuplikan Tampilan

| Effects & Display | Preferences |
| --- | --- |
| ![Effects & Display](assets/screenshots/effects.png) | ![Preferences](assets/screenshots/preferences.png) |

![4K Desktop Preview](assets/screenshots/desktop_preview.jpg)

## Fitur Utama

- **Desktop Integration (`Progman` / `WorkerW`)**: Render wallpaper langsung di belakang ikon desktop Windows (mendukung Windows 10 & Windows 11 termasuk 24H2+).
- **Zero-Copy GPU Video & Image/Animation Engine (`DlwEngine` & `ImageBackend`)**:
  - Video: Decode langsung di GPU via **Direct3D 11 + DXVA Windows Media Foundation** (`.mp4`, `.mkv`, `.webm`, `.mov`, `.avi`, `.m4v` termasuk H.264, HEVC, dan AV1 melalui ekstensi codec Windows).
  - Static Image & Animasi: Dukungan native `.png`, `.jpg`, `.jpeg`, `.bmp`, **Animated `.gif`**, dan **Animated `.webp`** dengan efek **Ken Burns (Zoom & Pan)** halus di GPU.
- **Apply Anywhere (Pasang di Mana Saja)**: Selain Desktop Live Wallpaper (multi-monitor), wallpaper aktif (video maupun gambar) bisa langsung dipasang ke **Windows Lock Screen**, **Native Static Windows Desktop**, atau dijalankan sebagai **Fullscreen Screensaver**.
- **Software Fallback & Opsional `mpv.exe`**:
  - Fallback software H.264 opsional via dynamic loading binary resmi Cisco `openh264-*.dll` (tanpa static-link codec H.264 di dalam `DLW.exe`).
  - Dukungan opsional **`mpv.exe`** eksternal (`--wid` + Named Pipe IPC) jika pengguna memasang `mpv` sendiri.
- **Color Grading, Shader Effects & Scaling Real-Time**: Shader HLSL D3D11 untuk pengaturan brightness, contrast, saturation, Gaussian blur, hue shift, vignette, **Mouse Parallax 3D**, **Audio-Reactive Mode (WASAPI Loopback)**, playback speed, dan scaling (`Fill`, `Fit`, `Stretch`).
- **System Tray, Single-Instance & Global Hotkeys**: Berjalan di background dengan proteksi single-instance, auto-pause saat fullscreen/maximized/baterai/lock screen/RDP/app rules, dukungan multi-monitor & playlist, serta shortcut global (`Ctrl+Alt+P` Pause/Resume, `Ctrl+Alt+N` Next Wallpaper, `Ctrl+Alt+M` Mute/Unmute).

## Instalasi (Windows)

- **Installer (Disarankan):** Unduh dan jalankan `DLW-Setup-v0.2.1-windows-x64.exe` dari halaman Releases (mendukung pilihan folder install, shortcut Desktop & Start Menu, auto-start Windows, serta uninstall resmi lewat **Windows Settings → Installed Apps**).
- **Zip (Dengan Wizard Install/Uninstall):** Ekstrak `DLW-v0.2.1-windows-x64.zip` lalu jalankan `DLW-Setup.exe` (atau `DLW.exe` untuk portable).

## Prasyarat Build (Windows)

1. **Rust Toolchain** (`stable-x86_64-pc-windows-msvc`) + Visual Studio C++ Build Tools (atau `cargo-xwin` + LLVM).
2. **Opsional — `mpv.exe`**:
   - Install mandiri via `winget install shinchiro.mpv` atau pilih lokasi `mpv.exe` di tab **Settings**.

## Cara Build & Menjalankan

Dev build:
```powershell
cargo build
```

Optimized release-grade build (`fast` profile — `opt-level = 3` + thin LTO + stripped + embedded DXBC shaders). Jika build dari fresh clone tanpa Windows SDK `fxc.exe`, kompilasi shim shader sekali terlebih dahulu:
```powershell
clang -O2 tools\fxc_shim.c -o tools\fxc-shim.exe
```

Lalu build menggunakan `cargo-xwin`:
```powershell
cargo xwin build --target x86_64-pc-windows-msvc --profile fast
```

Atau dengan MSVC toolchain standar:
```powershell
cargo build --profile fast
```

## Struktur Project

```text
src/
├── main.rs                  # Entry point, tray handler, fullscreen monitor, GPUI runner
├── model.rs                 # Data model wallpaper, config, playback state
├── storage.rs               # Persistence config.json
├── telemetry.rs             # Monitor CPU & RAM lokal via Win32 API
├── thumbnail.rs             # Ekstraksi thumbnail video lokal
├── windows_desktop.rs       # Win32 Progman/WorkerW host window & fullscreen detector
├── tray.rs                  # Windows System Tray icon & menu loop
├── engine/
│   ├── mod.rs               # Unified WallpaperEngine coordinator
│   ├── dlw_engine.rs        # Direct3D 11 + Media Foundation zero-copy GPU engine
│   ├── d3d_shader.rs        # D3D11 HLSL color-grading & scaling pass
│   ├── sw_fallback.rs       # Fallback H.264 opsional (dynamic Cisco OpenH264 DLL + D3D11)
│   └── mpv_backend.rs       # Opsional mpv.exe --wid + Named Pipe JSON IPC backend
└── ui/
    ├── mod.rs               # GPUI desktop manager UI
    └── icons.rs             # Inline SVG icons
```

## Lisensi & Catatan

MIT — lihat [LICENSE](LICENSE) dan [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).

> **Disclaimer:** DLW adalah proyek open-source independen dan tidak berafiliasi dengan Lively Wallpaper, mpv, atau Cisco.
