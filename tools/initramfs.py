#!/usr/bin/env python3
"""Package a root directory and explicitly selected binaries as a GIR1 archive."""
import argparse
import os
from pathlib import Path
import struct


def records(root, directory):
    for path in sorted(directory.iterdir()):
        name = path.relative_to(root).as_posix()
        if path.is_symlink():
            yield name, 4, os.readlink(path).encode("utf-8")
        elif path.is_dir():
            yield name, 2, b""
            yield from records(root, path)
        elif path.is_file():
            yield name, 1, path.read_bytes()
        else:
            raise ValueError(f"unsupported initramfs entry: {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--root-partition", type=int, help="select the root disk (0) or partition number")
    parser.add_argument("--overlay", type=Path, action="append", default=[])
    parser.add_argument("--init", type=Path)
    parser.add_argument("--gui", type=Path)
    parser.add_argument("--alpine-release", type=Path)
    parser.add_argument("--musl-interpreter", type=Path)
    parser.add_argument("--library", nargs=2, action="append", default=[], metavar=("SONAME", "ELF"))
    parser.add_argument("--binary", nargs=2, action="append", default=[], metavar=("NAME", "ELF"))
    args = parser.parse_args()

    entries = list(records(args.root, args.root))
    for overlay in args.overlay:
        entries.extend(records(overlay, overlay))
    for name, source in [("bin/init", args.init), ("bin/generic-gui", args.gui)]:
        if source is not None:
            entries.append((name, 1, source.read_bytes()))

    if args.alpine_release is not None:
        entries.append(("etc/alpine-release", 1, args.alpine_release.read_bytes()))

    if (args.musl_interpreter or args.library) and not any(name == "lib" for name, _, _ in entries):
        entries.append(("lib", 2, b""))
    for name, source in args.library:
        if not name or Path(name).name != name or name in (".", ".."):
            raise ValueError(f"invalid library name: {name}")
        entries.append((f"lib/{name}", 1, Path(source).read_bytes()))
    if args.musl_interpreter is not None:
        entries.append(("lib/ld-musl-x86_64.so.1", 3, args.musl_interpreter.read_bytes()))

    for name, source in args.binary:
        if not name or Path(name).name != name or name in (".", ".."):
            raise ValueError(f"invalid binary name: {name}")
        entries.append((f"bin/{name}", 1, Path(source).read_bytes()))

    archive = bytearray()
    if args.root_partition is not None:
        if not 0 <= args.root_partition <= 0xFFFFFFFF:
            parser.error("--root-partition must be an unsigned 32-bit integer")
        archive.extend(struct.pack("<4sI", b"GIRR", args.root_partition))
    archive.extend(b"GIR1")
    names = set()
    for name, kind, data in entries:
        if name in names:
            raise ValueError(f"duplicate initramfs path: {name}")
        names.add(name)
        encoded_name = name.encode("utf-8")
        archive.extend(struct.pack("<BHI", kind, len(encoded_name), len(data)))
        archive.extend(encoded_name)
        archive.extend(data)
    archive.append(0)
    args.output.write_bytes(archive)


if __name__ == "__main__":
    main()
