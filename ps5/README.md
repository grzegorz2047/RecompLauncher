# RecompLauncher for PlayStation 5 (`PPSA83603`)

Standalone PlayStation 5 port of [RecompLauncher](https://github.com/grzegorz2047/RecompLauncher) built on the same `prospero-win` standalone architecture as [TrinityXSX](https://github.com/grzegorz2047/TrinityXSX) and packaged for **ProsperoStore** (`PPSA83603.zip`) and standalone UFS2 (`.ffpkg`).

## Highlights

- **Single-process Win64 DualSense TV UI (`recomp-launcher-ps5.exe`)** — pure Win32/GDI + `XInput` (no WebView2/Chromium), smooth 1080p interface with cover art and EN/PL/PT/ES localization.
- **Live `recomplauncher.com` Catalog & Installer** — browse Windows x64/x86 static recompilations, filter by origin (`N64`, `GC / Wii`, `Xbox`, `PS2`, `PS1 / PSP`, `Nintendo`, `PC`), conditional `ETag` offline cache, multi-forge release lookup, streaming HTTPS downloads, SHA-256 verification, and pure-Rust in-process extraction (`zip`, `7z`, `tar.gz`, `tar.xz`, `tar.zst`).
- **Easy Setup & `recomplauncher.json` Manifests** — pick original ROMs/ISOs/folders from `D:\` (`/mnt/ext1`), `E:\` (`/mnt/usb0`), `F:\` (`/data`), or upload over Wi-Fi; CRC32 verification against known good dumps; external `prepare` tool handoff; pre-update and manual ZIP save backups/restores.
- **Automatic PS5 Handoff (`prospero-win v0.3.0`)** — PE32/PE32+ graphics & gamepad auto-detection (Vulkan, DX12 via `vkd3d-proton`, DX11/DX9 via PS5-tuned DXVK, OpenGL via Mesa Zink, Wine Mono `11.3.0`), Touchpad Quick Menu (`Touchpad Right` or `L3+R3`), FrameGen, FPS HUD, live Gamepad/Mouse+KB toggle, LAN PC keyboard/mouse input, and automatic return to RecompLauncher on game exit.
- **Built-in LAN Web Companion (port `8362`)** — scan the QR code on a phone or PC to search the catalog, trigger installs, stream-upload multi-GB ROMs/ISOs straight into Easy Setup slots, edit scan folders, and download `recomplauncher-ps5-logs.zip`.

## Installation on PS5

1. **ProsperoStore (recommended):** Install **RecompLauncher (`PPSA83603`)** directly from ProsperoStore.
2. **Standalone `.ffpkg`:** Unzip `PPSA83603-ps5-vX.Y.Z.ffpkg.zip` on your PC and copy `PPSA83603.ffpkg` to `/mnt/ext1/`.
3. Run your jailbreak (`etaHEN` + `kstuff` + `elfldr` on port `9021`) — do **not** run a separate Lapy daemon, as RecompLauncher bundles its own `lapy.elf` for `PPSA83603`.
4. Launch **RecompLauncher** from the PS5 Home Screen.

## Storage Layout

- App data & Wine prefix: `/data/homebrew/PPSA83603/`
- Default install folder: `C:\RecompLauncher\games\` (switchable in Settings to `D:\recomps`, `E:\recomps`, or `F:\recomps`)
- Save backups: `C:\RecompLauncher\saves-backups\`
- Diagnostic logs: `/data/homebrew/PPSA83603/startup.log`, `logs/`, and `RECOMPLAUNCHER-PROBLEM.txt` (or download `recomplauncher-ps5-logs.zip` from the Web Companion).

## Licenses

- RecompLauncher PS5 launcher (`ps5/launcher/`): **GPL-3.0-or-later**
- Standalone PS5 native launcher & packaging (`ps5/standalone/`): **MIT**
- Bundled upstream runtimes (`prospero-win`, `Wine`, `Wine Mono`, `vkd3d-proton`, `PS5-Lapy-JB-Daemon`): see `SOURCES.txt` and `licenses/` inside the package.
