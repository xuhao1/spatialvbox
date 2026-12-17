#!/bin/sh
# Runs inside the guest. Builds svbox-wl-pointer (the pointer-lock / relative-motion test
# client) from /usr/local/src/svbox, generating the protocol code with wayland-scanner.
set -eu
SRC=/usr/local/src/svbox
P=/usr/share/wayland-protocols
cd "$SRC"
gen() {  # gen <xml> <basename>
  wayland-scanner client-header "$1" "$2-client.h"
  wayland-scanner private-code "$1" "$2-protocol.c"
}
gen "$P/stable/xdg-shell/xdg-shell.xml" xdg-shell
gen "$P/unstable/relative-pointer/relative-pointer-unstable-v1.xml" relative-pointer
gen "$P/unstable/pointer-constraints/pointer-constraints-unstable-v1.xml" pointer-constraints
mkdir -p /opt/svbox/stage4/bin
gcc -O2 -Wall -o /opt/svbox/stage4/bin/svbox-wl-pointer svbox-wl-pointer.c xdg-shell-protocol.c relative-pointer-protocol.c pointer-constraints-protocol.c -lwayland-client
ls -la /opt/svbox/stage4/bin/svbox-wl-pointer
