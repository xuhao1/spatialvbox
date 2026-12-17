#!/usr/bin/env python3
"""Package Termux ELF binaries for nativeLibraryDir (called by fetch-l0-binaries.sh).

Computes the shared-library closure of the requested executables inside an unpacked Termux
`usr` tree, then writes every file under a `lib*.so` name with two same-length byte rewrites:
versioned sonames (`libfoo.so.N` -> `libfoo_N.so`) and the Termux prefix / home paths.
"""
import argparse
import hashlib
import os
import re
import struct
import sys

TERMUX_PREFIX = b"/data/data/com.termux/files/usr"
TERMUX_HOME = b"/data/data/com.termux/files/home"
SYSTEM_LIBS = {"libc.so", "libm.so", "libdl.so", "liblog.so"}


def dynamic_strings(data):
    """Returns (needed sonames, own soname) of an ELF64 little-endian image."""
    if data[:4] != b"\x7fELF" or data[4] != 2:
        return [], None
    phoff, = struct.unpack_from("<Q", data, 0x20)
    phentsize, phnum = struct.unpack_from("<HH", data, 0x36)
    loads, dynamic = [], None
    for i in range(phnum):
        p_type, _, p_offset, p_vaddr, _, p_filesz = struct.unpack_from("<IIQQQQ", data, phoff + i * phentsize)
        if p_type == 1:
            loads.append((p_vaddr, p_offset, p_filesz))
        elif p_type == 2:
            dynamic = (p_offset, p_filesz)
    if dynamic is None:
        return [], None
    entries = [struct.unpack_from("<qQ", data, dynamic[0] + off) for off in range(0, dynamic[1], 16)]
    strtab_vaddr = next((val for tag, val in entries if tag == 5), None)
    if strtab_vaddr is None:
        return [], None
    strtab = next(off + strtab_vaddr - vaddr for vaddr, off, size in loads if vaddr <= strtab_vaddr < vaddr + size)

    def string(offset):
        start = strtab + offset
        return data[start:data.index(b"\0", start)].decode()

    needed = [string(val) for tag, val in entries if tag == 1]
    soname = next((string(val) for tag, val in entries if tag == 14), None)
    return needed, soname


def packaged_name(soname):
    """libfoo.so.1.2 -> libfoo_1_2.so (same length); unversioned names are kept."""
    match = re.fullmatch(r"(lib.+)\.so\.([0-9.]+)", soname)
    return soname if not match else f"{match.group(1)}_{match.group(2).replace('.', '_')}.so"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--usr", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--prefix", required=True)
    parser.add_argument("--home", required=True)
    parser.add_argument("--manifest", required=True, help="where to write '<sha256>  <name>' lines")
    parser.add_argument("executables", nargs="+", help="'<path below usr> <packaged name>'")
    args = parser.parse_args()

    prefix, home = args.prefix.encode(), args.home.encode()
    if len(prefix) != len(TERMUX_PREFIX) or len(home) != len(TERMUX_HOME):
        sys.exit(f"retarget paths must be {len(TERMUX_PREFIX)} and {len(TERMUX_HOME)} bytes long, "
                 f"got {len(prefix)} and {len(home)}")

    # soname -> real file, for every regular shared object under usr/lib.
    libs = {}
    libdir = os.path.join(args.usr, "lib")
    for name in sorted(os.listdir(libdir)):
        path = os.path.join(libdir, name)
        if os.path.islink(path) or not os.path.isfile(path) or ".so" not in name:
            continue
        with open(path, "rb") as handle:
            _, soname = dynamic_strings(handle.read())
        libs.setdefault(soname or name, path)

    outputs = {}  # packaged name -> source path
    queue = []
    for spec in args.executables:
        rel, name = spec.split()
        outputs[name] = os.path.join(args.usr, rel)
        queue.append(outputs[name])
    renames = {}
    while queue:
        with open(queue.pop(), "rb") as handle:
            needed, _ = dynamic_strings(handle.read())
        for soname in needed:
            if soname in SYSTEM_LIBS:
                continue
            if soname not in libs:
                sys.exit(f"unresolved dependency {soname}")
            target = packaged_name(soname)
            if target != soname:
                renames[soname] = target
            if target not in outputs:
                outputs[target] = libs[soname]
                queue.append(libs[soname])

    os.makedirs(args.out, exist_ok=True)
    manifest = []
    for name in sorted(outputs):
        with open(outputs[name], "rb") as handle:
            data = handle.read()
        size = len(data)
        for old, new in renames.items():
            data = data.replace(old.encode() + b"\0", new.encode() + b"\0")
        data = data.replace(TERMUX_PREFIX, prefix).replace(TERMUX_HOME, home)
        if len(data) != size or b"com.termux" in data:
            sys.exit(f"{name}: rewrite left the image inconsistent")
        dest = os.path.join(args.out, name)
        with open(dest, "wb") as handle:
            handle.write(data)
        os.chmod(dest, 0o755)
        manifest.append(f"{hashlib.sha256(data).hexdigest()}  {name}")
    with open(args.manifest, "w") as handle:
        handle.write("\n".join(manifest) + "\n")
    print("\n".join(manifest))


if __name__ == "__main__":
    main()
