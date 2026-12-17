#!/usr/bin/env bash
# Runs inside the Ubuntu 24.04 ARM64 guest (as PRoot fake root).
# Upgrades the minimal XFCE4 desktop to a complete Ubuntu 24.04 GNOME 46 desktop with native
# ARM64 .deb Chromium (zero Snap), PRoot-safe D-Bus / RandR / llvmpipe session startup, and
# full Chinese/English fonts and desktop utilities.
#
# Idempotent: safe to re-run. Usage: provision-gnome.sh [--no-update]
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
export LC_ALL=C.UTF-8

# Prevent dpkg postinst scripts from trying to start systemd units inside PRoot.
cat > /usr/sbin/policy-rc.d <<'EOF'
#!/bin/sh
exit 101
EOF
chmod 755 /usr/sbin/policy-rc.d

# Purge broken Snap transitional browser stubs & snapd (cannot run in Android PRoot without
# systemd PID 1, squashfs loop mounts, or mount namespaces) and block apt from re-pulling snapd.
apt-get purge -y chromium-browser snapd 2>/dev/null || true
cat > /etc/apt/preferences.d/nosnap.pref <<'EOF'
Package: snapd
Pin: release a=*
Pin-Priority: -10
EOF

# Add XtraDeb PPA for native Ubuntu 24.04 ARM64 Chromium .deb (zero Snap).
install -d -m 0755 /etc/apt/keyrings
if [ ! -f /etc/apt/keyrings/xtradeb-apps.gpg ]; then
  curl -fsSL "https://keyserver.ubuntu.com/pks/lookup?op=get&search=0x82BB6851C64F6880" \
    | gpg --dearmor --yes -o /etc/apt/keyrings/xtradeb-apps.gpg
fi
cat > /etc/apt/sources.list.d/xtradeb-apps.list <<'EOF'
deb [signed-by=/etc/apt/keyrings/xtradeb-apps.gpg] https://ppa.launchpadcontent.net/xtradeb/apps/ubuntu noble main
EOF
cat > /etc/apt/preferences.d/xtradeb-chromium <<'EOF'
Package: chromium*
Pin: release o=LP-PPA-xtradeb-apps
Pin-Priority: 1000
EOF

[ "${1:-}" = "--no-update" ] || apt-get update -o Acquire::Retries=3

apt-get install -y --no-install-recommends -o Dpkg::Options::=--force-confold \
  gnome-shell \
  gnome-session \
  gnome-session-bin \
  ubuntu-session \
  gnome-settings-daemon \
  gnome-shell-extensions \
  gnome-shell-extension-ubuntu-dock \
  gnome-shell-extension-desktop-icons-ng \
  gnome-shell-extension-appindicator \
  gnome-control-center \
  gnome-control-center-faces \
  gnome-tweaks \
  gnome-shell-extension-prefs \
  nautilus \
  nautilus-extension-gnome-terminal \
  gnome-terminal \
  gnome-text-editor \
  gnome-system-monitor \
  gnome-calculator \
  gnome-screenshot \
  gnome-backgrounds \
  gnome-menus \
  gnome-keyring \
  libpam-gnome-keyring \
  gnome-themes-extra \
  eog \
  evince \
  file-roller \
  baobab \
  yaru-theme-gtk \
  yaru-theme-icon \
  yaru-theme-sound \
  yaru-theme-gnome-shell \
  ubuntu-wallpapers \
  ubuntu-wallpapers-noble \
  adwaita-icon-theme \
  hicolor-icon-theme \
  xdg-utils \
  xdg-user-dirs \
  xdg-user-dirs-gtk \
  xdg-desktop-portal \
  xdg-desktop-portal-gnome \
  xdg-desktop-portal-gtk \
  gvfs \
  gvfs-backends \
  dbus-x11 \
  dconf-cli \
  dconf-gsettings-backend \
  gsettings-desktop-schemas \
  desktop-file-utils \
  shared-mime-info \
  pavucontrol \
  synaptic \
  fonts-ubuntu \
  fonts-noto-core \
  fonts-noto-cjk \
  fonts-noto-color-emoji \
  fonts-dejavu-core \
  locales \
  language-pack-zh-hans \
  language-pack-gnome-zh-hans \
  libcanberra-gtk3-module \
  libglib2.0-bin \
  policykit-1-gnome

apt-get install -y -o Dpkg::Options::=--force-confold chromium chromium-l10n
locale-gen en_US.UTF-8 zh_CN.UTF-8 || true

# Let Nautilus own org.freedesktop.FileManager1 cleanly when XFCE4 Thunar is also installed.
if [ -f /usr/share/dbus-1/services/org.xfce.Thunar.FileManager1.service ] && [ -f /usr/share/dbus-1/services/org.freedesktop.FileManager1.service ]; then
  mv -f /usr/share/dbus-1/services/org.xfce.Thunar.FileManager1.service \
        /usr/share/dbus-1/services/org.xfce.Thunar.FileManager1.service.disabled
fi

# PRoot-safe Chromium wrapper & desktop override.
mkdir -p /etc/chromium.d /usr/local/bin /usr/local/share/applications
cat > /etc/chromium.d/svbox-proot <<'EOF'
# PRoot on Android has no kernel user namespaces or setuid sandbox; use software rasterizer on Xvfb.
export CHROMIUM_FLAGS="$CHROMIUM_FLAGS --no-sandbox --disable-dev-shm-usage --disable-gpu --password-store=basic --no-first-run"
EOF

cat > /usr/local/bin/chromium <<'EOF'
#!/bin/sh
# PRoot-safe Chromium launcher for SpatialVBox.
exec /usr/bin/chromium \
  --no-sandbox \
  --disable-dev-shm-usage \
  --disable-gpu \
  --password-store=basic \
  --no-first-run \
  "$@"
EOF
chmod 755 /usr/local/bin/chromium
ln -sf /usr/local/bin/chromium /usr/local/bin/chromium-browser
ln -sf /usr/local/bin/chromium /usr/local/bin/google-chrome

if [ -f /usr/share/applications/chromium.desktop ]; then
  sed 's|^Exec=/usr/bin/chromium|Exec=/usr/local/bin/chromium|g; s|^Exec=chromium |Exec=/usr/local/bin/chromium |g' \
    /usr/share/applications/chromium.desktop > /usr/local/share/applications/chromium.desktop
fi
update-desktop-database /usr/local/share/applications 2>/dev/null || true
update-alternatives --install /usr/bin/x-www-browser x-www-browser /usr/local/bin/chromium 100 2>/dev/null || true
update-alternatives --set x-www-browser /usr/local/bin/chromium 2>/dev/null || true
update-alternatives --install /usr/bin/gnome-www-browser gnome-www-browser /usr/local/bin/chromium 100 2>/dev/null || true
update-alternatives --set gnome-www-browser /usr/local/bin/chromium 2>/dev/null || true

# Install SpatialVBox GNOME 46 session launcher (+ startxfce4 PATH shim for backward compatibility).
cat > /usr/local/bin/svbox-desktop-session <<'EOF'
#!/bin/sh
# SpatialVBox full desktop session launcher (Ubuntu GNOME 46 on X11, with XFCE4 fallback).
# Set SVBOX_DESKTOP=xfce4 to force legacy XFCE4.
set -u

if [ "${SVBOX_DESKTOP:-gnome}" = "xfce4" ] || [ ! -x /usr/bin/gnome-shell ]; then
  xfconf-query -c xfwm4 -p /general/vblank_mode -n -t string -s off 2>/dev/null || true
  xfconf-query -c xfwm4 -p /general/use_compositing -n -t bool -s false 2>/dev/null || true
  exec /usr/bin/startxfce4
fi

export HOME="${HOME:-/root}"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/0}"
mkdir -p "$XDG_RUNTIME_DIR" /run/dbus
chmod 700 "$XDG_RUNTIME_DIR" 2>/dev/null || true

# PRoot has no systemd PID 1 / logind; remove any stale /run/systemd/seats directory so
# gnome-shell selects its built-in LoginManagerDummy instead of failing on org.freedesktop.login1.
rm -rf /run/systemd/seats 2>/dev/null || true

# Start a guest-local D-Bus system bus if not already responding (needed by gnome-shell,
# gnome-control-center, gvfs, and xdg-desktop-portal).
if ! dbus-send --system --dest=org.freedesktop.DBus --type=method_call --print-reply /org/freedesktop/DBus org.freedesktop.DBus.GetId >/dev/null 2>&1; then
  rm -f /run/dbus/pid /run/dbus/system_bus_socket
  dbus-daemon --system --nofork --nopidfile >/tmp/svbox-dbus-system.log 2>&1 &
  for _ in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do
    [ -S /run/dbus/system_bus_socket ] && break
    sleep 0.1
  done
fi

export XDG_CURRENT_DESKTOP=ubuntu:GNOME
export GNOME_SHELL_SESSION_MODE=ubuntu
export XDG_SESSION_TYPE=x11
export DESKTOP_SESSION=ubuntu
export NO_AT_BRIDGE=1
export LANG="${SVBOX_LANG:-zh_CN.UTF-8}"
export LC_ALL="$LANG"
export LANGUAGE="${SVBOX_LANGUAGE:-zh_CN:zh:en_US:en}"

# Ensure Xvfb / Xwayland GLX compositing stays 100% crash-free (avoids Zink software-WSI
# GLXBadCurrentWindow on Xvfb without DRI3). Vulkan apps still use Turnip via VK_ICD_FILENAMES.
export LIBGL_ALWAYS_SOFTWARE=1
export GALLIUM_DRIVER=llvmpipe
export MESA_LOADER_DRIVER_OVERRIDE=llvmpipe
export GSK_RENDERER="${GSK_RENDERER:-cairo}"

# Propagate GNOME 46 environment to D-Bus activated apps (gnome-terminal, nautilus, settings, portals).
dbus-update-activation-environment \
  DISPLAY XAUTHORITY XDG_CURRENT_DESKTOP GNOME_SHELL_SESSION_MODE \
  XDG_SESSION_TYPE DESKTOP_SESSION XDG_RUNTIME_DIR \
  LANG LC_ALL LANGUAGE NO_AT_BRIDGE \
  LIBGL_ALWAYS_SOFTWARE GALLIUM_DRIVER MESA_LOADER_DRIVER_OVERRIDE GSK_RENDERER 2>/dev/null || true

xdg-user-dirs-update 2>/dev/null || true

STAMP="$HOME/.config/svbox-gnome-init-v1"
if [ ! -f "$STAMP" ]; then
  mkdir -p "$HOME/.config"
  gsettings set org.gnome.desktop.session idle-delay 0 2>/dev/null || true
  gsettings set org.gnome.desktop.screensaver lock-enabled false 2>/dev/null || true
  gsettings set org.gnome.desktop.screensaver ubuntu-lock-on-suspend false 2>/dev/null || true
  gsettings set org.gnome.desktop.interface gtk-theme 'Yaru-dark' 2>/dev/null || true
  gsettings set org.gnome.desktop.interface icon-theme 'Yaru' 2>/dev/null || true
  gsettings set org.gnome.desktop.interface color-scheme 'prefer-dark' 2>/dev/null || true
  gsettings set org.gnome.desktop.wm.preferences button-layout ':minimize,maximize,close' 2>/dev/null || true
  if [ -f /usr/share/backgrounds/warty-final-ubuntu.png ]; then
    gsettings set org.gnome.desktop.background picture-uri 'file:///usr/share/backgrounds/warty-final-ubuntu.png' 2>/dev/null || true
    gsettings set org.gnome.desktop.background picture-uri-dark 'file:///usr/share/backgrounds/warty-final-ubuntu.png' 2>/dev/null || true
  fi
  gsettings set org.gnome.shell enabled-extensions "['ubuntu-dock@ubuntu.com', 'ubuntu-appindicators@ubuntu.com']" 2>/dev/null || true
  gsettings set org.gnome.shell.extensions.dash-to-dock dock-fixed true 2>/dev/null || true
  gsettings set org.gnome.shell.extensions.dash-to-dock dash-max-icon-size 40 2>/dev/null || true
  gsettings set org.gnome.shell favorite-apps "['chromium.desktop', 'org.gnome.Nautilus.desktop', 'org.gnome.Terminal.desktop', 'org.gnome.TextEditor.desktop', 'org.gnome.Settings.desktop', 'org.gnome.SystemMonitor.desktop', 'synaptic.desktop']" 2>/dev/null || true
  xdg-mime default org.gnome.Nautilus.desktop inode/directory 2>/dev/null || true
  xdg-mime default chromium.desktop x-scheme-handler/http x-scheme-handler/https text/html 2>/dev/null || true
  touch "$STAMP"
fi

GSD_PIDS=""
for helper in \
  /usr/libexec/gsd-xsettings \
  /usr/libexec/gsd-media-keys \
  /usr/libexec/gsd-sound \
  /usr/libexec/gsd-keyboard \
  /usr/libexec/gsd-housekeeping \
  /usr/libexec/gsd-datetime \
  /usr/libexec/gsd-a11y-settings \
  /usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1; do
  if [ -x "$helper" ]; then
    "$helper" >/dev/null 2>&1 &
    GSD_PIDS="$GSD_PIDS $!"
  fi
done

cleanup() {
  for p in $GSD_PIDS; do
    kill "$p" 2>/dev/null || true
  done
}
trap cleanup EXIT INT TERM

# Remember SpatialVBox's active RandR mode (svbox-WxH) before Mutter initializes, because
# Mutter's default X11 layout resets Xvfb to its 3840x2160 base mode on startup.
SVBOX_INIT_MODE="$(xrandr 2>/dev/null | awk '/svbox-[0-9]+x[0-9]+/{print $1; exit}')"
if [ -n "$SVBOX_INIT_MODE" ]; then
  (
    for _ in 1 2 3 4 5 6; do
      sleep 1
      cur="$(xrandr 2>/dev/null | awk '/\*/{print $1; exit}')"
      if [ "$cur" != "$SVBOX_INIT_MODE" ]; then
        xrandr --output screen --mode "$SVBOX_INIT_MODE" 2>/dev/null || true
      fi
    done
  ) &
  GSD_PIDS="$GSD_PIDS $!"
fi

gnome-shell --x11 --mode=ubuntu
RC=$?
cleanup
exit "$RC"
EOF
chmod 755 /usr/local/bin/svbox-desktop-session

cat > /usr/local/bin/startxfce4 <<'EOF'
#!/bin/sh
exec /usr/local/bin/svbox-desktop-session "$@"
EOF
chmod 755 /usr/local/bin/startxfce4

echo "provision-gnome: done"
