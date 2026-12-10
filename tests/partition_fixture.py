#!/usr/bin/env python3
"""Wrap a disposable raw filesystem fixture in an MBR or GPT disk image."""

import argparse
from pathlib import Path
import shutil
import struct
import uuid
import zlib

SECTOR = 512
START = 2048
GPT_ENTRY_SECTORS = 32


def mbr(kind, start, count):
    sector = bytearray(SECTOR)
    struct.pack_into("<B3xB3xII", sector, 446, 0, kind, start, count)
    sector[510:] = b"\x55\xaa"
    return sector


def gpt_header(current, alternate, last, table_lba, table_crc):
    sector = bytearray(SECTOR)
    struct.pack_into(
        "<8sIIIIQQQQ16sQIII",
        sector,
        0,
        b"EFI PART", 0x10000, 92, 0, 0,
        current, alternate, 34, last - GPT_ENTRY_SECTORS - 1,
        uuid.UUID("12345678-9abc-4def-8123-456789abcdef").bytes_le,
        table_lba, 128, 128, table_crc,
    )
    struct.pack_into("<I", sector, 16, zlib.crc32(sector[:92]))
    return sector


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scheme", choices=("mbr", "gpt"))
    parser.add_argument("volume", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    size = args.volume.stat().st_size
    if not size or size % SECTOR or not args.volume.is_file():
        parser.error("volume must be a nonempty regular file with whole sectors")
    sectors = size // SECTOR

    with args.output.open("xb") as disk, args.volume.open("rb") as volume:
        if args.scheme == "mbr":
            disk.write(mbr(0x83, START, sectors))
        else:
            last = START + sectors + GPT_ENTRY_SECTORS
            table = bytearray(GPT_ENTRY_SECTORS * SECTOR)
            struct.pack_into(
                "<16s16sQQ",
                table, 0,
                uuid.UUID("0fc63daf-8483-4772-8e79-3d69d8477de4").bytes_le,
                uuid.UUID("92b80d46-2071-4285-9510-47b77d0f6310").bytes_le,
                START, START + sectors - 1,
            )
            checksum = zlib.crc32(table)
            disk.write(mbr(0xEE, 1, last))
            disk.write(gpt_header(1, last, last, 2, checksum))
            disk.write(table)
            disk.seek((last - GPT_ENTRY_SECTORS) * SECTOR)
            disk.write(table)
            disk.write(gpt_header(last, 1, last, last - GPT_ENTRY_SECTORS, checksum))
        disk.seek(START * SECTOR)
        shutil.copyfileobj(volume, disk)


if __name__ == "__main__":
    main()
