"""Check the actual thin 64-bit extension in a macOS wheel before importing it."""

import struct
import sys
from zipfile import ZipFile


def check_alignment(data: bytes) -> int:
    # mach_header_64, followed by ncmds variable-size load commands.
    magic, _, _, _, ncmds, sizeofcmds, _, _ = struct.unpack_from("<8I", data)
    if magic != 0xFEEDFACF:
        raise ValueError("expected a thin little-endian Mach-O 64-bit extension")
    pos = 32
    for _ in range(ncmds):
        cmd, size = struct.unpack_from("<II", data, pos)
        if size < 8 or pos + size > min(32 + sizeofcmds, len(data)):
            raise ValueError("invalid Mach-O load command")
        if cmd == 2:  # LC_SYMTAB
            if size != 24:
                raise ValueError("invalid LC_SYMTAB size")
            offset, length = struct.unpack_from("<II", data, pos + 16)
            if offset % 8:
                raise ValueError(f"mis-aligned LINKEDIT string pool at {offset:#x}")
            if not offset or offset + length > len(data):
                raise ValueError("invalid Mach-O string pool range")
            return offset
        pos += size
    raise ValueError("missing LC_SYMTAB")


if __name__ == "__main__":
    with ZipFile(sys.argv[1]) as wheel:
        (extension,) = [name for name in wheel.namelist() if name.endswith(".so")]
        offset = check_alignment(wheel.read(extension))
        print(f"{extension}: LC_SYMTAB.stroff={offset:#x} (8-byte aligned)")
