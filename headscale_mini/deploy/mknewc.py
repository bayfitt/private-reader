#!/usr/bin/env python3
"""Write a deterministic gzip-compressed initramfs in Linux newc format."""

from __future__ import annotations

import argparse
import gzip
import os
import stat
from pathlib import Path


HEADER_MAGIC = b"070701"
TRAILER = "TRAILER!!!"


def align4(stream, position: int) -> int:
    padding = (-position) & 3
    if padding:
        stream.write(b"\0" * padding)
    return position + padding


def write_entry(stream, name: str, inode: int, mode: int, mtime: int, data: bytes = b"",
                rdevmajor: int = 0, rdevminor: int = 0, nlink: int = 1) -> None:
    encoded_name = name.encode("utf-8") + b"\0"
    fields = (
        inode,
        mode,
        0,  # uid
        0,  # gid
        nlink,
        mtime,
        len(data),
        0,  # devmajor
        0,  # devminor
        rdevmajor,
        rdevminor,
        len(encoded_name),
        0,  # check
    )
    stream.write(HEADER_MAGIC)
    stream.write(b"".join(f"{field:08x}".encode("ascii") for field in fields))
    stream.write(encoded_name)
    align4(stream, 110 + len(encoded_name))
    stream.write(data)
    align4(stream, len(data))


def collect(root: Path) -> list[tuple[str, Path | None, int, bytes, int, int, int]]:
    entries: list[tuple[str, Path | None, int, bytes, int, int, int]] = [
        (".", None, stat.S_IFDIR | 0o755, b"", 0, 0, 2)
    ]
    for current, dirnames, filenames in os.walk(root, topdown=True, followlinks=False):
        current_path = Path(current)
        dirnames.sort()
        filenames.sort()
        for child in dirnames:
            path = current_path / child
            rel = path.relative_to(root).as_posix()
            if path.is_symlink():
                raise ValueError(f"initramfs directory may not be a symlink: {rel}")
            entries.append((rel, path, stat.S_IFDIR | 0o755, b"", 0, 0, 2))
        for child in filenames:
            path = current_path / child
            rel = path.relative_to(root).as_posix()
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode):
                raise ValueError(f"initramfs supports only regular files: {rel}")
            mode = stat.S_IFREG | (0o755 if rel == "init" else 0o644)
            entries.append((rel, path, mode, b"", 0, 0, 1))

    # The kernel opens /dev/console before /init starts. Emit this device node
    # directly in newc so the host pack step does not need CAP_MKNOD.
    if not any(name == "dev/console" for name, *_ in entries):
        entries.append(("dev/console", None, stat.S_IFCHR | 0o600, b"", 5, 1, 1))
    entries.sort(key=lambda entry: entry[0].encode("utf-8"))
    return entries


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="staging root directory")
    parser.add_argument("output", type=Path, help="output .cpio.gz file")
    parser.add_argument("--epoch", type=int, required=True, help="fixed archive timestamp")
    args = parser.parse_args()

    if not args.root.is_dir():
        parser.error(f"staging root is not a directory: {args.root}")
    args.output.parent.mkdir(parents=True, exist_ok=True)

    with args.output.open("wb") as raw_output:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw_output, compresslevel=9, mtime=0) as output:
            entries = collect(args.root)
            for inode, (name, path, mode, _, rdevmajor, rdevminor, nlink) in enumerate(entries, 1):
                data = path.read_bytes() if path is not None and stat.S_ISREG(path.lstat().st_mode) else b""
                write_entry(output, name, inode, mode, args.epoch, data, rdevmajor, rdevminor, nlink)
            write_entry(output, TRAILER, len(entries) + 1, 0, args.epoch)


if __name__ == "__main__":
    main()
