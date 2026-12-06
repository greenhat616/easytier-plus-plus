"""Fail unless a Windows PE image sets the required DependentLoadFlags.

    python check-pe-loadflags.py <image> [--flag 0x800]

edpp-host links with /DEPENDENTLOADFLAG:0x800 (LOAD_LIBRARY_SEARCH_SYSTEM32)
so Windows resolves its imported DLLs from System32 only, never from the
image directory. If Cargo's binary name drifts from build.rs's
`cargo:rustc-link-arg-bin=edpp-host=...`, Cargo drops the flag silently;
this script reads IMAGE_LOAD_CONFIG_DIRECTORY.DependentLoadFlags directly
from the PE image and fails closed.
"""

from pathlib import Path
import struct
import sys

DEFAULT_FLAG = 0x0800  # LOAD_LIBRARY_SEARCH_SYSTEM32


def rva_to_offset(data, pe, num_sections, size_optional, rva):
    sections_start = pe + 24 + size_optional
    for i in range(num_sections):
        off = sections_start + i * 40
        vsize, vaddr, rsize, rptr = struct.unpack_from("<IIII", data, off + 8)
        span = max(vsize, rsize)
        if vaddr <= rva < vaddr + span:
            file_off = rptr + (rva - vaddr)
            if file_off < rptr + rsize:
                return file_off
    raise ValueError(f"RVA {rva:#x} does not fall inside any mapped PE section")


def dependent_load_flags(path):
    data = path.read_bytes()
    if len(data) < 0x40 or data[:2] != b"MZ":
        raise ValueError(f"{path} is not a PE image")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        raise ValueError(f"{path} is not a PE image")
    num_sections = struct.unpack_from("<H", data, pe + 6)[0]
    size_optional = struct.unpack_from("<H", data, pe + 20)[0]
    optional = pe + 24
    magic = struct.unpack_from("<H", data, optional)[0]
    if magic == 0x20B:  # PE32+
        num_dirs = struct.unpack_from("<I", data, optional + 108)[0]
        dirs_off = optional + 112
        flags_field_off = 0x4E
    elif magic == 0x10B:  # PE32
        num_dirs = struct.unpack_from("<I", data, optional + 92)[0]
        dirs_off = optional + 96
        flags_field_off = 0x36
    else:
        raise ValueError(f"{path} has unknown optional header magic {magic:#x}")
    if num_dirs <= 10:
        raise ValueError(f"{path} has no Load Config data directory")
    rva, dir_size = struct.unpack_from("<II", data, dirs_off + 10 * 8)
    if rva == 0 or dir_size == 0:
        raise ValueError(f"{path} has an empty Load Config data directory")
    lc_off = rva_to_offset(data, pe, num_sections, size_optional, rva)
    struct_size = struct.unpack_from("<I", data, lc_off)[0]
    if struct_size < flags_field_off + 2:
        raise ValueError(
            f"{path} Load Config size {struct_size} is too small for DependentLoadFlags"
        )
    return struct.unpack_from("<H", data, lc_off + flags_field_off)[0]


def main(argv):
    args = list(argv)
    required = DEFAULT_FLAG
    if "--flag" in args:
        i = args.index("--flag")
        required = int(args[i + 1], 0)
        del args[i:i + 2]
    if len(args) != 1:
        print(__doc__, file=sys.stderr)
        return 2
    image = Path(args[0])
    flags = dependent_load_flags(image)
    print(f"{image}: DependentLoadFlags = {flags:#06x}")
    if (flags & required) != required:
        print(
            f"{image} DependentLoadFlags ({flags:#06x}) missing required {required:#06x}",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
