#!/usr/bin/env python3
"""List the DLLs a Windows program imports, and refuse the ones it must not need.

    packaging/pe_imports.py PROGRAM.exe [--forbid PREFIX ...]

The Windows package is a folder that is unpacked and run: a DLL that Windows does not come
with has to lie beside the program or not be needed. The Visual C++ runtime (vcruntime140.dll,
and msvcp140.dll for the C++ of the terminal engine) is such a DLL, so the package is built
with the runtime linked in (`-C target-feature=+crt-static`), and this check proves that the
program asks for none of it. It reads the import table and the delay-load table of the PE
file; it needs no Windows and no linker tools.
"""

import argparse
import struct
import sys


def read_c_string(data, offset):
    end = data.index(b"\0", offset)
    return data[offset:end].decode("ascii", errors="replace")


def imports(data):
    if data[:2] != b"MZ":
        raise ValueError("not a PE file: no MZ header")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file: no PE signature")
    sections = struct.unpack_from("<H", data, pe + 6)[0]
    optional_size = struct.unpack_from("<H", data, pe + 20)[0]
    optional = pe + 24
    magic = struct.unpack_from("<H", data, optional)[0]
    # The data directories follow 96 bytes of optional header in PE32 and 112 in PE32+.
    directories = optional + {0x10B: 96, 0x20B: 112}[magic]
    table = optional + optional_size
    layout = []
    for index in range(sections):
        entry = table + 40 * index
        virtual_size, virtual_address, raw_size, raw_offset = struct.unpack_from("<IIII", data, entry + 8)
        layout.append((virtual_address, max(virtual_size, raw_size), raw_offset))

    def file_offset(rva):
        for virtual_address, size, raw_offset in layout:
            if virtual_address <= rva < virtual_address + size:
                return rva - virtual_address + raw_offset
        raise ValueError(f"address {rva:#x} is in no section")

    names = []
    # Directory 1: imports, 20 bytes an entry, the name's address at 12. Directory 13:
    # delay-loaded imports, 32 bytes an entry, the name's address at 4. Each list ends with
    # an entry of zeros.
    for directory, entry_size, name_at in ((1, 20, 12), (13, 32, 4)):
        rva, size = struct.unpack_from("<II", data, directories + 8 * directory)
        if rva == 0 or size == 0:
            continue
        offset = file_offset(rva)
        while True:
            entry = data[offset : offset + entry_size]
            if len(entry) < entry_size or not any(entry):
                break
            name_rva = struct.unpack_from("<I", entry, name_at)[0]
            names.append(read_c_string(data, file_offset(name_rva)))
            offset += entry_size
    return sorted(set(names), key=str.lower)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("program")
    parser.add_argument("--forbid", nargs="*", default=[], metavar="PREFIX")
    args = parser.parse_args()
    try:
        with open(args.program, "rb") as handle:
            names = imports(handle.read())
    except (OSError, ValueError, KeyError, struct.error) as error:
        print(f"error: {args.program}: {error}", file=sys.stderr)
        return 2
    for name in names:
        print(name)
    refused = [name for name in names if name.lower().startswith(tuple(p.lower() for p in args.forbid))]
    if refused:
        print(f"error: {args.program} needs {', '.join(refused)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
