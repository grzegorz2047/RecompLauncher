#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Fetch pinned vkd3d-proton (and its dxil-spirv submodule) for the PS5 DX12 runtime.
set -euo pipefail

ps5_root=$(cd "$(dirname "$0")/.." && pwd)
# shellcheck source=../pins.env
. "$ps5_root/pins.env"

dest="${1:-vkd3d-proton}"
mkdir -p "$dest"

if [ ! -d "$dest/.git" ]; then
  git init -q "$dest"
  git -C "$dest" remote add origin "$VKD3D_REPO"
fi
if ! git -C "$dest" cat-file -e "$VKD3D_REV^{commit}" 2>/dev/null; then
  echo "==> Fetching vkd3d-proton @ ${VKD3D_REV:0:12}"
  git -C "$dest" fetch -q --depth 1 origin "$VKD3D_REV"
fi
git -C "$dest" checkout -q --force "$VKD3D_REV"
git -C "$dest" clean -q -fdx
git -C "$dest" submodule update --init --recursive --depth 1

if [ -d "$dest/subprojects/dxil-spirv/.git" ] || [ -f "$dest/subprojects/dxil-spirv/.git" ]; then
  cur=$(git -C "$dest/subprojects/dxil-spirv" rev-parse HEAD)
  if [ "$cur" != "$DXIL_SPIRV_REV" ]; then
    echo "==> Fetching dxil-spirv @ ${DXIL_SPIRV_REV:0:12}"
    git -C "$dest/subprojects/dxil-spirv" fetch -q --depth 1 origin "$DXIL_SPIRV_REV"
    git -C "$dest/subprojects/dxil-spirv" checkout -q --force "$DXIL_SPIRV_REV"
  fi
fi
echo "==> vkd3d-proton ready at $dest ($(git -C "$dest" rev-parse --short HEAD))"
