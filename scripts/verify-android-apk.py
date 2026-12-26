"""Verify arm64 ELF load segment alignment in an APK."""

import argparse
from pathlib import Path
from struct import Struct
from zipfile import BadZipFile, ZipFile


PAGE_SIZE = 16 * 1024
ELF64_HEADER = Struct("<16sHHIQQQIHHHHHH")
ELF64_PROGRAM_HEADER = Struct("<IIQQQQQQ")
PT_LOAD = 1
ET_DYN = 3
EM_AARCH64 = 183


def check_load_segments(library, size):
    header = library.read(ELF64_HEADER.size)
    if len(header) != ELF64_HEADER.size:
        raise ValueError("truncated ELF header")

    ident, elf_type, machine, version, _, phoff, _, _, _, phentsize, phnum, *_ = (
        ELF64_HEADER.unpack(header)
    )
    if ident[:7] != b"\x7fELF\x02\x01\x01" or (elf_type, machine, version) != (ET_DYN, EM_AARCH64, 1):
        raise ValueError("expected a little-endian AArch64 shared object")
    if (phentsize != ELF64_PROGRAM_HEADER.size
            or phoff < ELF64_HEADER.size or phoff + phentsize * phnum > size):
        raise ValueError("invalid ELF program header table")

    library.seek(phoff)
    count = 0
    for index in range(phnum):
        program_header = library.read(phentsize)
        if len(program_header) != phentsize:
            raise ValueError("truncated ELF program header")
        segment_type, _, offset, vaddr, _, filesz, _, align = ELF64_PROGRAM_HEADER.unpack(program_header)
        if segment_type != PT_LOAD:
            continue
        count += 1
        if align < PAGE_SIZE or align & (align - 1):
            raise ValueError(f"PT_LOAD[{index}] p_align={align:#x}, expected a power of two >= {PAGE_SIZE:#x}")
        if (vaddr - offset) % align or offset + filesz > size:
            raise ValueError(f"PT_LOAD[{index}] has invalid file offset or virtual address")
    if not count:
        raise ValueError("no PT_LOAD segments")
    return count


def check_apk(apk):
    with ZipFile(apk) as archive:
        libraries = [entry for entry in archive.infolist()
                     if entry.filename.startswith("lib/arm64-v8a/") and entry.filename.endswith(".so")]
        if not libraries:
            raise ValueError("no arm64 shared libraries in APK")
        unexpected_abis = sorted({
            entry.filename.split("/", 2)[1]
            for entry in archive.infolist()
            if entry.filename.startswith("lib/")
            and entry.filename.endswith(".so")
            and not entry.filename.startswith("lib/arm64-v8a/")
            and len(entry.filename.split("/", 2)) >= 3
        })
        if unexpected_abis:
            raise ValueError(f"unexpected non-arm64 ABI directories in APK: {', '.join(unexpected_abis)}")
        for entry in libraries:
            with archive.open(entry) as library:
                try:
                    count = check_load_segments(library, entry.file_size)
                except ValueError as error:
                    raise ValueError(f"{entry.filename}: {error}") from error
            print(f"{entry.filename}: {count} PT_LOAD segments, aligned for 16 KiB")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk", type=Path)
    args = parser.parse_args()
    try:
        check_apk(args.apk)
    except (BadZipFile, OSError, ValueError) as error:
        parser.exit(1, f"{args.apk}: {error}\n")


if __name__ == "__main__":
    main()
