#!/bin/sh
# Runs inside the guest. Builds svbox-wl-zerocopy from the sources in /usr/local/src/svbox:
# generates the client side of the Wayland protocols it uses with wayland-scanner (the standard
# ones from wayland-protocols, and SpatialVBox's svbox-allocator-v1.xml), then compiles.
set -eu
SRC=/usr/local/src/svbox
P=/usr/share/wayland-protocols
cd "$SRC"
gen() {  # gen <xml> <basename>
  wayland-scanner client-header "$1" "$2-client.h"
  wayland-scanner private-code "$1" "$2-protocol.c"
}
gen "$P/stable/xdg-shell/xdg-shell.xml" xdg-shell
gen "$P/unstable/linux-dmabuf/linux-dmabuf-unstable-v1.xml" linux-dmabuf
gen "$P/unstable/linux-explicit-synchronization/linux-explicit-synchronization-unstable-v1.xml" linux-explicit-sync
gen "$SRC/svbox-allocator-v1.xml" svbox-allocator
gcc -O2 -Wall -o /usr/local/bin/svbox-wl-zerocopy svbox-wl-zerocopy.c \
  xdg-shell-protocol.c linux-dmabuf-protocol.c linux-explicit-sync-protocol.c svbox-allocator-protocol.c \
  -lwayland-client -lvulkan
ls -la /usr/local/bin/svbox-wl-zerocopy
