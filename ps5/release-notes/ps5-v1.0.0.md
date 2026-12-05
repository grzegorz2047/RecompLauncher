# RecompLauncher PS5 `ps5-v1.0.0` (`PPSA83603`)

First standalone PlayStation 5 release of **RecompLauncher** packaged for **ProsperoStore** (`PPSA83603.zip`) and UFS2 (`.ffpkg`).

## Highlights
- Single-process Win64 DualSense 1080p TV UI (`recomp-launcher-ps5.exe`, zero WebView2).
- Live `recomplauncher.com` catalog with offline ETag cache, origin filters, search, multi-forge release lookup, streaming HTTPS downloads, SHA-256 verification, and pure-Rust extraction (`zip`, `7z`, `tar.gz`, `tar.xz`, `tar.zst`).
- Easy Setup (`recomplauncher.json`), PS5 drive browser (`D:\`, `E:\`, `F:\`, `C:\`), CRC32 ROM verification, external `prepare` tool handoff, and ZIP save backup/restore.
- Full `prospero-win v0.3.0` PS5 runtime with bundled `lapy.elf` (`PPSA83603`), `vkd3d-proton` DX12, PS5-tuned DXVK, Mesa Zink, Wine Mono `11.3.0`, Touchpad Quick Menu (`Right Touchpad` / `L3+R3`), FrameGen, FPS HUD, Vulkan toasts, and LAN PC keyboard/mouse input.
- Built-in LAN Web Companion (port `8362`, PIN + QR code) for remote catalog search/install, streaming multi-GB ROM/ISO uploads, folder management, and 1-click diagnostic logs ZIP download.
