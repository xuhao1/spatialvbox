#!/usr/bin/env bash
# Cross-builds the small guest-side C artefacts of Stage 4 in the Stage 4 container (Ubuntu 24.04
# arm64 with x86_64 and i686 cross compilers), so the three ABIs come from one toolchain:
#
#   x86-hello.{x86_64,i386}                     real x86 test programs for the FEX-Emu check
#   libsvbox-gamepad.{aarch64,x86_64,i386}.so   the rootless virtual gamepad shim
#   svbox-pad-test.{aarch64,x86_64,i386}        its test consumer (raw evdev and SDL2)
#   libsvbox-proot-compat.so                    execveat / execmod fixes for FEX and Wine under PRoot
#
# Output: tools/stage4/.cache/guest-tools/ (+ SHA256SUMS). Usage: tools/stage4/build-guest-tools.sh
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="$ROOT/tools/stage4/.cache/guest-tools"
IMAGE="svbox-guest-build-stage4:24.04"
mkdir -p "$OUT"
docker image inspect "$IMAGE" >/dev/null 2>&1 || docker build --platform linux/arm64 -t "$IMAGE" "$ROOT/tools/stage4/docker"
docker run --rm --platform linux/arm64 -v "$ROOT/tools/stage4/guest":/src:ro -v "$OUT":/out "$IMAGE" bash -euc '
  cd /src
  x86_64-linux-gnu-gcc -O2 -o /out/x86-hello.x86_64 x86-hello.c -lm -lpthread
  i686-linux-gnu-gcc   -O2 -o /out/x86-hello.i386   x86-hello.c -lm -lpthread
  # The rootless gamepad bridge: the preload shim and its test consumer, for every ABI.
  FLAGS="-O2 -std=gnu17 -fPIC -shared -Wall -Wextra -Wno-strict-prototypes -fvisibility=hidden"
  gcc                  $FLAGS -o /out/libsvbox-gamepad.aarch64.so svbox-gamepad-shim.c -ldl -lpthread
  x86_64-linux-gnu-gcc $FLAGS -o /out/libsvbox-gamepad.x86_64.so  svbox-gamepad-shim.c -ldl -lpthread
  i686-linux-gnu-gcc   $FLAGS -o /out/libsvbox-gamepad.i386.so    svbox-gamepad-shim.c -ldl -lpthread
  gcc                  -O2 -Wall -o /out/svbox-pad-test.aarch64 svbox-pad-test.c -ldl
  x86_64-linux-gnu-gcc -O2 -Wall -o /out/svbox-pad-test.x86_64  svbox-pad-test.c -ldl
  i686-linux-gnu-gcc   -O2 -Wall -o /out/svbox-pad-test.i386    svbox-pad-test.c -ldl
  # Host-side fixes for FEX-Emu and Wine under PRoot (arm64 only: they patch host processes).
  gcc -O2 -fPIC -shared -Wall -o /out/libsvbox-proot-compat.so svbox-proot-compat.c -ldl
  cd /out && sha256sum * 2>/dev/null | grep -v SHA256SUMS > SHA256SUMS && cat SHA256SUMS
'
echo "guest tools -> $OUT"
