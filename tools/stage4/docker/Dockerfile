# Stage 4 build environment for guest artefacts (Ubuntu 24.04 arm64, glibc 2.39, same as the
# guest userland): Mesa Turnip with the Wayland WSI, and the gamepad shim for the three ABIs a
# Steam / Proton session mixes (arm64 native, x86_64 and i386 under FEX-Emu).
FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config bison flex python3 python3-pip python3-mako python3-yaml python3-packaging \
      ninja-build glslang-tools ca-certificates curl xz-utils \
      zlib1g-dev libzstd-dev libexpat1-dev libdrm-dev \
      libx11-dev libx11-xcb-dev libxcb1-dev libxcb-dri3-dev libxcb-present-dev libxcb-sync-dev \
      libxcb-xfixes0-dev libxcb-shm0-dev libxcb-randr0-dev libxcb-keysyms1-dev libxcb-glx0-dev \
      libxshmfence-dev libxrandr-dev libxext-dev libxfixes-dev libxxf86vm-dev \
      libvulkan-dev libwayland-dev libwayland-bin \
      gcc-x86-64-linux-gnu gcc-i686-linux-gnu libc6-dev-amd64-cross libc6-dev-i386-cross \
    && pip3 install --break-system-packages --no-cache-dir 'meson>=1.6' \
    && rm -rf /var/lib/apt/lists/*
# Mesa main needs wayland-protocols >= 1.50; Ubuntu 24.04 ships 1.34. Pinned by SHA-256 (the
# same pin as Mesa's own subprojects/wayland-protocols.wrap).
RUN curl -fsSL -o /tmp/wp.tar.xz https://gitlab.freedesktop.org/wayland/wayland-protocols/-/releases/1.50/downloads/wayland-protocols-1.50.tar.xz \
    && echo "4460c20cfcf68b994a5ee206ed15fc19ad312f16c96075186e83b0e3f4aa48a5  /tmp/wp.tar.xz" | sha256sum -c \
    && mkdir /tmp/wp && tar xJf /tmp/wp.tar.xz -C /tmp/wp --strip-components=1 \
    && meson setup /tmp/wp/build /tmp/wp --prefix=/usr -Dtests=false && meson install -C /tmp/wp/build \
    && rm -rf /tmp/wp /tmp/wp.tar.xz
