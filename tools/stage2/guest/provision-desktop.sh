#!/bin/sh
# Runs inside the Ubuntu 24.04 ARM64 guest (as the proot fake root). Installs what Stage 2 needs:
# the X server the core supervises (Xvfb), the XFCE4 desktop, Mesa (Zink, llvmpipe, lavapipe),
# the Vulkan / GL smoke tools and a C toolchain for the guest-side GPU probes. libxcb-keysyms1 is
# a run-time dependency of the Turnip build that tools/stage2/provision-guest.sh installs.
# Idempotent: apt skips what is already installed. Usage: provision-desktop.sh [--no-update]
set -eu
export DEBIAN_FRONTEND=noninteractive
export LC_ALL=C.UTF-8

[ "${1:-}" = "--no-update" ] || apt-get update -o Acquire::Retries=3

# --no-install-recommends keeps `xorg`, pulseaudio and friends out; the pieces a usable desktop
# needs from the recommends are listed explicitly.
apt-get install -y --no-install-recommends -o Dpkg::Options::=--force-confold \
  xvfb xauth x11-xserver-utils x11-utils xdotool \
  xfce4 xfce4-terminal dbus-x11 \
  tango-icon-theme adwaita-icon-theme librsvg2-common fonts-dejavu-core fonts-noto-mono \
  libgl1-mesa-dri libglx-mesa0 libegl-mesa0 mesa-vulkan-drivers mesa-utils \
  vulkan-tools glmark2-x11 libxcb-keysyms1 \
  gcc libc6-dev libvulkan-dev pkg-config \
  ca-certificates curl xz-utils procps psmisc bc

echo "provision-desktop: done"
dpkg -l | wc -l
