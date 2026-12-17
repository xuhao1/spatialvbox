#!/usr/bin/env bash
# RAM and GPU headroom of the headset as it is right now (PSW-15): what Android, the XR runtime
# and the apps that stay resident leave for a game. Read-only: it starts, stops and wakes
# nothing, so it may run while the headset is worn or busy.
#
#   tools/stage4/baseline.sh [out-file]      default: docs/validation/stage4-assets/logs/baseline.log
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
SERIAL="${STAGE1_SERIAL:-YOUR_DEVICE_SERIAL}"
OUT="${1:-$ROOT/docs/validation/stage4-assets/logs/baseline.log}"
mkdir -p "$(dirname "$OUT")"
sh_() { adb -s "$SERIAL" shell "$@" 2>/dev/null | tr -d '\r'; }
{
echo "# RAM / GPU baseline of $SERIAL — $(date '+%F %T') — wear $(sh_ getprop sys.pxr.hmd.wear_status), screen $(sh_ dumpsys power | grep -m1 -o 'mWakefulness=[A-Za-z]*')"
echo "## Kernel view (/proc/meminfo, MiB)"
sh_ cat /proc/meminfo | awk '/^(MemTotal|MemFree|MemAvailable|Cached|SwapTotal|SwapFree|Shmem|KernelStack|GfxTotal|GfxSystem|DMABUF|AnonPages|Mapped):/ {printf "%-14s %7d\n", $1, $2/1024}'
echo "## GPU"
echo "model $(tools_gpu=$("$ROOT/tools/stage4/gssh.sh" 'cat /sys/class/kgsl/kgsl-3d0/gpu_model; read a t < /sys/class/kgsl/kgsl-3d0/gpubusy; sleep 2; read a t < /sys/class/kgsl/kgsl-3d0/gpubusy; echo "busy $((a * 100 / (t > 0 ? t : 1)))% over the last 2 s"' 2>/dev/null | tr '\n' ' '); echo "$tools_gpu")"
echo "driver (vendor, used by the presenter): $(python3 "$ROOT/tools/stage1/s1.py" snapshot desktop.display.presenter 2>/dev/null | python3 -c "import json,sys; p=json.load(sys.stdin)['desktop.display.presenter']; print(p.get('probe'))" 2>/dev/null | cut -c1-200)"
echo "## Android's accounting (dumpsys meminfo)"
MEMINFO="$(sh_ dumpsys meminfo)"
echo "$MEMINFO" | grep -E "^ *(Total RAM|Free RAM|Used RAM|Lost RAM|ZRAM|DMA-BUF|GPU):" | sed 's/^ *//'
echo "## Largest processes by PSS (MiB)"
echo "$MEMINFO" | awk '/Total PSS by process:/ {on=1; next} /Total PSS by OOM adjustment:/ {on=0} on && /K: / {gsub(",", "", $1); sub("K:", "", $1); printf "%7d  %s\n", $1/1024, $2}' | head -28
echo "## By role"
echo "$MEMINFO" | awk '/Total PSS by process:/ {on=1; next} /Total PSS by OOM adjustment:/ {on=0}
  on && /K: / { gsub(",", "", $1); sub("K:", "", $1); mb=$1/1024; name=$2
    if (name ~ /spatialvbox/) role="SpatialVBox (both processes; the guest is counted by the kernel, see below)"
    else if (name ~ /robovatar|kiri|bilibili|danmaku|clash/) role="third-party apps resident on this headset"
    else if (name ~ /pvr|pxr|pico|xr|openxr|spatial|surfaceflinger|composer|tracking/) role="PICO XR runtime, shell and system UI"
    else role="Android system and everything else"
    sum[role]+=mb }
  END { for (r in sum) printf "%7d  %s\n", sum[r], r }' | sort -rn
echo "## Third-party apps resident (not stopped by this test)"
echo "$MEMINFO" | awk '/Total PSS by process:/ {on=1; next} /Total PSS by OOM adjustment:/ {on=0} on && /K: / && /robovatar|kiri|bilibili|danmaku|clash/ {gsub(",", "", $1); sub("K:", "", $1); printf "%7d  %s\n", $1/1024, $2}'
echo "## The guest (processes of the app's uid, kernel RSS)"
APPUID="$(sh_ dumpsys package com.spatialvbox.app | grep -m1 -o -E 'userId=[0-9]+|appId=[0-9]+' | head -1 | cut -d= -f2)"
sh_ ps -A -o UID,RSS,NAME | awk -v u="$APPUID" '$1 == u {n++; rss+=$2; if ($3 !~ /spatialvbox/) {g++; grss+=$2}} END {printf "%d processes of uid %s, %d MiB RSS in total; %d of them guest-side (PRoot, sshd, the Linux programs), %d MiB RSS (shared pages counted more than once)\n", n, u, rss/1024, g, grss/1024}'
echo "Game Profile limits in the core: $(python3 "$ROOT/tools/stage1/s1.py" snapshot game.ram_limits game.active 2>/dev/null | tr -d '\n ')"
} 2>&1 | tee "$OUT"
