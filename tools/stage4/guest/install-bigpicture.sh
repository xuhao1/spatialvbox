#!/bin/sh
# Runs inside the Ubuntu 24.04 ARM64 guest.
# Installs Pegasus Frontend (native ARM64, Qt 5 + SDL2 gamepad) + PlayingKarrde/gameOS theme
# into /opt/svbox/bigpicture and configures /home/svbox/.config/pegasus-frontend.
#
# If a prebuilt ARM64 binary exists at /workspace/.svbox-bigpicture/cache/pegasus-fe (pushed by
# tools/stage4/install-bigpicture.sh), skips compilation and finishes in seconds. Otherwise
# compiles cleanly from mmatyas/pegasus-frontend source inside the guest and caches the result.
set -eu

PREFIX=/opt/svbox/bigpicture
CACHE=/workspace/.svbox-bigpicture/cache
BUILD=/tmp/svbox-pegasus-build
PEGASUS_REPO="https://github.com/mmatyas/pegasus-frontend.git"
GAMEOS_REPO="https://github.com/PlayingKarrde/gameOS.git"

export DEBIAN_FRONTEND=noninteractive

echo "== 1/4 Runtime Qt5 / SDL2 / QML packages (for gameOS theme)"
RUNTIME_PKGS="
  ca-certificates curl git python3
  libsdl2-2.0-0 libsqlite3-0 libgl1 libglx-mesa0 libgl1-mesa-dri libegl1
  libqt5core5t64 libqt5gui5t64 libqt5widgets5t64 libqt5network5t64 libqt5sql5t64 libqt5sql5-sqlite
  libqt5qml5 libqt5quick5 libqt5svg5 libqt5multimedia5 libqt5multimedia5-plugins
  qml-module-qtquick2 qml-module-qtquick-window2 qml-module-qtquick-layouts
  qml-module-qtquick-controls qml-module-qtquick-controls2
  qml-module-qtgraphicaleffects qml-module-qtmultimedia qml-module-qt-labs-settings
  qtwayland5 fonts-dejavu-core
"
# Install runtime packages if any are missing.
NEED_APT=0
for pkg in $RUNTIME_PKGS; do
  if ! dpkg -s "$pkg" >/dev/null 2>&1; then
    NEED_APT=1
    break
  fi
done
if [ "$NEED_APT" = 1 ]; then
  apt-get update -qq
  # shellcheck disable=SC2086
  apt-get install -y -qq --no-install-recommends $RUNTIME_PKGS
fi

mkdir -p "$PREFIX/bin" "$PREFIX/themes" "$CACHE"

echo "== 2/4 Pegasus Frontend binary (ARM64)"
if [ -x "$CACHE/pegasus-fe" ]; then
  echo "Using cached ARM64 pegasus-fe from $CACHE/pegasus-fe"
  cp -f "$CACHE/pegasus-fe" "$PREFIX/bin/pegasus-fe"
  chmod 755 "$PREFIX/bin/pegasus-fe"
elif [ ! -x "$PREFIX/bin/pegasus-fe" ] || [ "${FORCE_REBUILD:-0}" = "1" ]; then
  echo "Building Pegasus Frontend from source (Qt5 + USE_SDL_GAMEPAD=1)..."
  BUILD_PKGS="
    build-essential pkg-config qt5-qmake qtbase5-dev qtdeclarative5-dev
    qtmultimedia5-dev libqt5svg5-dev qttools5-dev-tools libsdl2-dev libsqlite3-dev
  "
  apt-get update -qq
  # shellcheck disable=SC2086
  apt-get install -y -qq --no-install-recommends $BUILD_PKGS

  rm -rf "$BUILD"
  mkdir -p "$BUILD"
  git clone --depth 1 --recursive --shallow-submodules "$PEGASUS_REPO" "$BUILD/src"
  mkdir -p "$BUILD/obj"
  cd "$BUILD/obj"
  # Limit parallelism moderately to stay comfortable inside mobile/proot RAM limits.
  JOBS="$(nproc 2>/dev/null || echo 2)"
  [ "$JOBS" -gt 4 ] && JOBS=4
  qmake "$BUILD/src/pegasus.pro" USE_SDL_GAMEPAD=1 CONFIG+=release
  make -j"$JOBS"
  install -m 755 "$BUILD/obj/src/app/pegasus-fe" "$PREFIX/bin/pegasus-fe"
  cp -f "$PREFIX/bin/pegasus-fe" "$CACHE/pegasus-fe"
  cd /
  rm -rf "$BUILD"
fi

echo "== 3/4 PlayingKarrde/gameOS theme"
if [ -d "$CACHE/gameOS" ] && [ -f "$CACHE/gameOS/theme.qml" ]; then
  rm -rf "$PREFIX/themes/gameOS"
  cp -a "$CACHE/gameOS" "$PREFIX/themes/gameOS"
elif [ ! -f "$PREFIX/themes/gameOS/theme.qml" ] || [ "${FORCE_REBUILD:-0}" = "1" ]; then
  rm -rf "$PREFIX/themes/gameOS"
  git clone --depth 1 "$GAMEOS_REPO" "$PREFIX/themes/gameOS"
  rm -rf "$PREFIX/themes/gameOS/.git"
  rm -rf "$CACHE/gameOS"
  cp -a "$PREFIX/themes/gameOS" "$CACHE/gameOS"
fi

echo "== 4/4 Configure svbox user & sync Steam library"
id svbox >/dev/null 2>&1 || useradd -m -u 1000 -s /bin/bash svbox
mkdir -p /home/svbox /workspace/.svbox-bigpicture/media
chmod -R a+rX "$PREFIX"
if [ -x /opt/svbox/stage4/bin/svbox-bigpicture-sync ]; then
  HOME=/home/svbox python3 /opt/svbox/stage4/bin/svbox-bigpicture-sync
fi
chown -R svbox:svbox /home/svbox /workspace/.svbox-bigpicture 2>/dev/null || true
chmod -R a+rX /workspace/.svbox-bigpicture 2>/dev/null || true

echo "Pegasus version: $(QT_QPA_PLATFORM=offscreen "$PREFIX/bin/pegasus-fe" --version 2>&1 || true)"
echo "Big Picture ready: $PREFIX/bin/pegasus-fe + $PREFIX/themes/gameOS"
