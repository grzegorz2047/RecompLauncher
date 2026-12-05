# Releasing RecompLauncher PS5 (`PPSA83603`) & ProsperoStore Submission

PS5 releases follow a **draft-first** workflow (`.github/workflows/ps5-release.yml`) so tags are never created on untested builds and never collide with upstream desktop/Android tags (`vX.Y.Z`).

## Steps to cut a PS5 release (`ps5-vX.Y.Z`)

1. Bump the version consistently:
   - `ps5/launcher/Cargo.toml` -> `version = "X.Y.Z"`
   - `sce_sys/param.json` -> `"contentVersion": "XX.YYY.ZZZ"` (verify with `python3 -I ps5/tools/release_guard.py content-version --version X.Y.Z`)
   - Create release notes at `ps5/release-notes/ps5-vX.Y.Z.md`
2. Verify metadata locally:
   ```bash
   python3 -I ps5/tools/release_guard.py check-repo --version X.Y.Z --root .
   ```
3. Push a release branch `release/ps5-X.Y.Z`:
   ```bash
   git checkout -b release/ps5-X.Y.Z
   git push -u origin release/ps5-X.Y.Z
   ```
4. Wait for **PS5 Release (draft)** workflow to complete. It builds and stages:
   - `PPSA83603.zip` (ProsperoStore package)
   - `PPSA83603-ps5-vX.Y.Z.ffpkg.zip` (UFS2 standalone image)
   - `recomp-launcher-ps5-vX.Y.Z.exe`
   - `SHA256SUMS.txt`
5. Download and test `PPSA83603.zip` / `.ffpkg` on a PS5.
6. Publish the Draft Release on GitHub (this creates tag `ps5-vX.Y.Z` at the tested commit).
7. Copy the generated `PPSA83603.json` from the workflow Job Summary (with the final `PPSA83603.zip` SHA-256) into `ps5-homebrew-catalog/apps/PPSA83603.json` and open a PR to publish on **ProsperoStore**.
