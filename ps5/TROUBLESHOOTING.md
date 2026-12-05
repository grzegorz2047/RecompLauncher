# RecompLauncher PS5 Troubleshooting (`PPSA83603`)

When startup fails and returns to the PS5 Home Screen, RecompLauncher shows a PS5 notification and writes `/data/homebrew/PPSA83603/RECOMPLAUNCHER-PROBLEM.txt` with the exact stage and error code.

## Common Issues

### 1. Lapy elevation failed (`stage=elevation-failed`)
- Ensure your jailbreak (`etaHEN` + `kstuff` + `elfldr`) is loaded after every reboot.
- Confirm `elfldr` is listening on port `9021` (`code=61` means nothing answered on `9021`).
- Do **not** launch another Lapy JB daemon manually — `PPSA83603` bundles its own `lapy.elf`.

### 2. Permission errors on first launch (`EPERM` / `EACCES` / `library-incomplete`)
- Connect via FTP and open `/data/homebrew/PPSA83603`.
- Rename `prefix` -> `prefix-old` and `profiles` -> `profiles-old` (your games and saves stay safe inside `prefix-old/drive_c/`).
- Set permissions on `/data/homebrew/PPSA83603` to `777` and relaunch RecompLauncher.

### 3. Game exits right after launch
- Open **Easy Setup & Details** (`Triangle`) on the game and make sure required original ROM/ISO files show **READY**.
- If the game uses OpenGL or software rendering, try switching **Graphics API** between `Auto`, `DXVK`, and `OpenGL (Mesa Zink)`.
- If the game expects mouse & keyboard, change **Controls** to `Mouse + WASD` or toggle Mouse+KB live from the Touchpad Quick Menu (`Right Touchpad` / `L3+R3`).
- In **Settings**, set **Diagnostic Trace (Next Launch)** to `Crash (+seh)` or `Full Trace`, reproduce once, then download `recomplauncher-ps5-logs.zip` from the **Web Companion** tab.

### 4. Collecting a bug report
Open the **Web Companion** tab on PS5, scan the QR code from your phone/PC, and click **Download Logs ZIP** (`recomplauncher-ps5-logs.zip`). Attach it together with your PS5 firmware version and the game name.
