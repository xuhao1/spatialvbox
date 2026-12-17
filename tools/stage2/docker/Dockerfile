# Build environment that matches the guest userland exactly (Ubuntu 24.04 arm64, glibc 2.39), so
# everything compiled here loads inside the proot guest without a cross toolchain.
FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config bison flex python3 python3-pip python3-mako python3-yaml python3-packaging \
      ninja-build glslang-tools ca-certificates \
      zlib1g-dev libzstd-dev libexpat1-dev libdrm-dev \
      libx11-dev libx11-xcb-dev libxcb1-dev libxcb-dri3-dev libxcb-present-dev libxcb-sync-dev \
      libxcb-xfixes0-dev libxcb-shm0-dev libxcb-randr0-dev libxcb-keysyms1-dev libxcb-glx0-dev \
      libxshmfence-dev libxrandr-dev libxext-dev libxfixes-dev libxxf86vm-dev \
      libvulkan-dev \
    && pip3 install --break-system-packages --no-cache-dir 'meson>=1.6' \
    && rm -rf /var/lib/apt/lists/*
