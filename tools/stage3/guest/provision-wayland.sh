#!/bin/sh
# Runs inside the Ubuntu 24.04 ARM64 guest (as the proot fake root). Installs what Stage 3 adds:
#
#   Wayland   Xwayland (the X server inside the embedded compositor), Wayland terminals and test
#             clients (weston-terminal, weston-simple-shm, foot), wl-clipboard, wayland-info
#   toolchain libwayland-dev, wayland-protocols and wayland-scanner, to compile the zero-copy
#             test client (tools/stage3/guest/svbox-wl-zerocopy.c)
#   audio     PulseAudio (the sound server the audio bridge reads from) and its command-line tools
#   helpers   xclip (X11 clipboard checks)
#
# Idempotent: apt skips what is already installed. Usage: provision-wayland.sh [--no-update]
set -eu
export DEBIAN_FRONTEND=noninteractive
export LC_ALL=C.UTF-8

[ "${1:-}" = "--no-update" ] || apt-get update -o Acquire::Retries=3

apt-get install -y --no-install-recommends -o Dpkg::Options::=--force-confold \
  xwayland weston foot wl-clipboard wayland-utils \
  libwayland-dev libwayland-bin wayland-protocols \
  pulseaudio pulseaudio-utils alsa-utils \
  xclip fonts-noto-cjk

# PulseAudio refuses to run as root; the core starts it as this user (see desktop.rs, AUDIO_UID).
id svbox >/dev/null 2>&1 || useradd --uid 1000 --user-group --no-create-home --shell /usr/sbin/nologin svbox || true

echo "provision-wayland: done"
dpkg -l | wc -l
