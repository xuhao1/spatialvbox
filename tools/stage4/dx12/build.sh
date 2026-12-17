#!/usr/bin/env bash
# Cross-compiles tools/stage4/dx12/d3d12-triangle.cpp for x86_64 Windows with llvm-mingw (the
# toolchain tools/stage3/build-guest-agent.sh already fetches for the Windows GuestAgent).
# Also builds xinput-test.c (the controller as a Windows game sees it).
# Output: tools/stage4/.cache/dx12/{d3d12-triangle,xinput-test}.exe (+ SHA256SUMS). No Microsoft SDK needed.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
MINGW="$(ls -d "$ROOT"/tools/stage3/.cache/llvm-mingw-*/ 2>/dev/null | head -1)"
[[ -n "$MINGW" ]] || { echo "llvm-mingw missing: run tools/stage3/build-guest-agent.sh windows once (it downloads it)" >&2; exit 1; }
OUT="$ROOT/tools/stage4/.cache/dx12"
mkdir -p "$OUT"
"$MINGW/bin/x86_64-w64-mingw32-clang++" -O2 -Wall -static -o "$OUT/d3d12-triangle.exe" "$ROOT/tools/stage4/dx12/d3d12-triangle.cpp" \
  -ld3d12 -ldxgi -ld3dcompiler -ldxguid -luser32
"$MINGW/bin/x86_64-w64-mingw32-clang" -O2 -Wall -static -o "$OUT/xinput-test.exe" "$ROOT/tools/stage4/dx12/xinput-test.c" -lxinput1_4
(cd "$OUT" && shasum -a 256 d3d12-triangle.exe xinput-test.exe > SHA256SUMS && cat SHA256SUMS && file d3d12-triangle.exe)
