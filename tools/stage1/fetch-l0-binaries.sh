#!/usr/bin/env bash
# Fetch the third-party L0 ARM64 (bionic) binaries of Stage 1 and place them in
# runtime-core/src/main/jniLibs/arm64-v8a/ under lib*.so names, the only naming pattern the Android
# package installer extracts into nativeLibraryDir (the only place an app may execve() from).
#
#   OpenSSH 10.6p2   sshd, sshd-session, sshd-auth, ssh-keygen, sftp-server   (BSD)
#   BusyBox 1.38.0   rescue shell and applets                                 (GPL-2.0)
#   + their shared-library closure (OpenSSL 3.6.5, krb5 1.22.3, ldns 1.9.2, zlib 1.4, ...)
#
# Sources are the official Termux apt repository; every download is pinned by SHA256 below.
# proot itself is still fetched by tools/stage0/fetch-l0-binaries.sh (run here when missing).
#
# Two rewrites make the Termux builds usable inside com.spatialvbox.app (done by l0_retarget.py):
#   1. Versioned sonames cannot be packaged (only lib*.so is extracted), so `libfoo.so.N` becomes
#      `libfoo_N.so` (same length) in every DT_NEEDED / DT_SONAME string.
#   2. Termux hard-codes its prefix. The 31-byte prefix and the 32-byte home path are replaced by
#      same-length paths inside this app's data directory, so sshd finds its home, tmp and etc
#      directories where the Rust core creates them.
#
# Usage: tools/stage1/fetch-l0-binaries.sh
#   SVBOX_L0_PREFIX / SVBOX_L0_HOME / SVBOX_L0_OUT override the retarget paths and output directory
#   (used once to prototype the binaries from /data/local/tmp as the adb shell user).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
CACHE="$ROOT/tools/stage1/.cache"
OUT="${SVBOX_L0_OUT:-$ROOT/runtime-core/src/main/jniLibs/arm64-v8a}"
PREFIX="${SVBOX_L0_PREFIX:-/data/data/com.spatialvbox.app/}"
HOME_DIR="${SVBOX_L0_HOME:-/data/data/com.spatialvbox.app/h}"
REPO="https://packages.termux.dev/apt/termux-main"

# <pool path> <sha256>
PACKAGES=(
  "pool/main/o/openssh/openssh_10.6p2_aarch64.deb e5db7ee07fe619eec9044f2cd29d7ca49f5ff4c0b5a1dbcdcccfbcb3849077d8"
  "pool/main/o/openssh-sftp-server/openssh-sftp-server_10.6p2_aarch64.deb 8949dd61e19949f8787e196e8e2edc1c4adeb5458fa521930aa972d571260496"
  "pool/main/o/openssl/openssl_1:3.6.5_aarch64.deb a2fb7856875e63ef6b90442752e05974813372c3ca86d2513a78ea43c67a0f8b"
  "pool/main/z/zlib/zlib_1.4_aarch64.deb e3027565ae50bcd8ba5113c988b589754ae192c9cc3e6afbe3e4ed7c06b2598e"
  "pool/main/k/krb5/krb5_1.22.3_aarch64.deb 2f8b1831df2d00f821d71b44da2babada49097bc71a1ffcd25bcdbeff466564a"
  "pool/main/l/ldns/ldns_1.9.2_aarch64.deb fcc8feb86be077e59cb3fd1f05867061ea1e985b11a36d30603ce1cdecd6b68a"
  "pool/main/liba/libandroid-support/libandroid-support_29-1_aarch64.deb f2f145d6135ad4843ac9670153be3e3944dc1e6f1736d46d2306c28f2b86f517"
  "pool/main/liba/libandroid-glob/libandroid-glob_0.6-3_aarch64.deb 2276ae8adedf0db76c2f4ffc94cc4cceb2f4f5d78e021b54e2e046d1233e7826"
  "pool/main/libr/libresolv-wrapper/libresolv-wrapper_1.1.8_aarch64.deb 41c989a4c6f85575ac542ab5d710fead6fec4cb41941f634666a68a765c13370"
  "pool/main/t/termux-auth/termux-auth_1.5.0-1_aarch64.deb 917f431ae85368deccf3a859e66fa9c9e99d354a0e948fc5ba174ce0359b37a9"
  "pool/main/b/busybox/busybox_1.38.0-1_aarch64.deb 1bb7f1d4c00cadd0e1117b6dd7110311b8bf749ef00b486e96cfdc11c98f8fd9"
  "pool/main/liba/libandroid-selinux/libandroid-selinux_14.0.0.11-2_aarch64.deb bd12262a7adbad8b827a9ac9d43576e9eb5ecf419abb5ba4cc4ba48a20b6b7b7"
  "pool/main/p/pcre2/pcre2_10.49_aarch64.deb c27995e5f52b8ecc9b8b3e662eb08e49f82a18bfd3f34343936acc7b23964724"
)

# <path below the Termux prefix> <packaged name>
EXECUTABLES=(
  "bin/sshd libsshd.so"
  "libexec/sshd-session libsshd-session.so"
  "libexec/sshd-auth libsshd-auth.so"
  "bin/ssh-keygen libssh-keygen.so"
  "libexec/sftp-server libsftp-server.so"
  "bin/busybox libbusybox.so"
)

mkdir -p "$CACHE/debs" "$OUT"
STAGE="$CACHE/usr"
rm -rf "$STAGE" && mkdir -p "$STAGE"

for entry in "${PACKAGES[@]}"; do
  url="${entry%% *}" sum="${entry##* }" file="$CACHE/debs/$(basename "${entry%% *}")"
  if [[ ! -f "$file" ]] || [[ "$(shasum -a 256 "$file" | cut -d' ' -f1)" != "$sum" ]]; then
    echo "downloading $(basename "$url")" >&2
    curl -fsSL --max-time 300 -o "$file" "$REPO/$url"
  fi
  got="$(shasum -a 256 "$file" | cut -d' ' -f1)"
  [[ "$got" == "$sum" ]] || { echo "SHA256 mismatch for $file: got $got, want $sum" >&2; exit 1; }
  tmp="$CACHE/unpack"; rm -rf "$tmp" && mkdir -p "$tmp"
  (cd "$tmp" && tar xf "$file" && tar xf data.tar.xz)
  cp -a "$tmp/data/data/com.termux/files/usr/." "$STAGE/"
  rm -rf "$tmp"
done

# The manifest of the packaged (rewritten) files is committed: it is the reviewable record of what
# ends up in the APK.
MANIFEST="$ROOT/runtime-core/l0-manifest.sha256"
[[ -z "${SVBOX_L0_OUT:-}" ]] || MANIFEST="$OUT/l0-manifest.sha256"
python3 -I "$ROOT/tools/stage1/l0_retarget.py" \
  --usr "$STAGE" --out "$OUT" --prefix "$PREFIX" --home "$HOME_DIR" --manifest "$MANIFEST" "${EXECUTABLES[@]}"

if [[ -z "${SVBOX_L0_OUT:-}" ]]; then
  [[ -f "$ROOT/app-shell/src/main/jniLibs/arm64-v8a/libproot.so" ]] || "$ROOT/tools/stage0/fetch-l0-binaries.sh"
fi
echo "Stage 1 L0 binaries ready in $OUT (manifest: $MANIFEST)"
