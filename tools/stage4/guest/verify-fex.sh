#!/bin/sh
# Runs inside the guest. Proves the x86 translation stack with real binaries: a 64-bit and a
# 32-bit x86 Linux program (threads, x87, fork + exec), an x86 shell starting x86 programs, and
# x86 Vulkan reaching the native Turnip driver through FEX's thunk. Prints PASS / FAIL lines.
BIN=/opt/svbox/stage4/bin
ROOTFS=/opt/svbox/fex-rootfs/Ubuntu_24_04
fail=0
check() {  # check <name> <expected substring> <actual>
  case "$3" in *"$2"*) echo "PASS  $1: $(echo "$3" | head -1 | cut -c1-110)" ;; *) echo "FAIL  $1: wanted '$2', got: $(echo "$3" | head -2)"; fail=1 ;; esac
}
echo "# FEX-Emu $(FEXGetConfig --version) on $(uname -m), kernel $(uname -r), VA bits $(grep -m1 -o 'address sizes.*' /proc/cpuinfo 2>/dev/null || echo '39 (CONFIG_ARM64_VA_BITS_39)')"
check "x86_64 program" "abi x86_64, pointers 64-bit" "$(FEX $BIN/x86-hello.x86_64 2>&1)"
check "x86_64 fork + exec of an x86 child" "child exit 42" "$(FEX $BIN/x86-hello.x86_64 2>&1 | tail -1)"
check "i386 program" "abi i386, pointers 32-bit" "$(FEX $BIN/x86-hello.i386 2>&1)"
check "i386 fork + exec of an x86 child" "child exit 42" "$(FEX $BIN/x86-hello.i386 2>&1 | tail -1)"
check "x86 shell runs x86 programs" "x86_64" "$(FEXBash -c 'uname -m' 2>&1)"
check "the RootFS is Ubuntu 24.04 x86" "Ubuntu 24.04" "$(FEXBash -c 'head -1 /etc/os-release' 2>&1)"
# Without WAYLAND_DISPLAY: the Vulkan thunk hands window-system objects to the native driver,
# which works for X11 (the thunk opens its own host display) and not for Wayland, where an x86
# wl_display reaches ARM64 Turnip and FEX stops with an illegal instruction. FEX's
# WaylandClient thunk would translate it, but it breaks libdecor and SDL2, so it stays off:
# x86 LINUX Vulkan programs present through X11. Windows games are not affected, their Wine
# (winewayland, winevulkan) is native ARM64.
check "x86 Vulkan reaches native Turnip (thunk)" "Turnip Adreno" "$(env -u WAYLAND_DISPLAY VK_ICD_FILENAMES=/opt/svbox/turnip/freedreno_icd.aarch64.json XDG_RUNTIME_DIR=/tmp FEX $ROOTFS/usr/bin/vulkaninfo --summary 2>&1 | grep deviceName)"
echo "--- x86_64:"; FEX $BIN/x86-hello.x86_64 2>&1
echo "--- i386:"; FEX $BIN/x86-hello.i386 2>&1
exit $fail
