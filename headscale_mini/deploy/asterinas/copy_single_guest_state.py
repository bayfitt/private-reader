#!/usr/bin/env python3
"""Prepare a stopped broker state disk for the single-guest Asterinas layout.

The source deployment is read-only.  The command takes the same directory
flock as reader-runtime, requires a clean source ext2 image, and writes a new
private output directory containing the exact source image for rollback, the
validated raw slots, and a fresh ext2 image with /reader.slots and /hub-keys.
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import shutil
import stat
import sys
import tempfile


HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
import prepare as deploy  # noqa: E402


STATE_BYTES = deploy.STATE_IMAGE_SIZE
RAW_BYTES = deploy.SLOT_SIZE
HUB_KEY_FILES = (
    "wireguard.key",
    "hub-update.key",
    "hub-update.pub",
    "psk-root.key",
    "broker-update.pub",
    "broker-addr",
)


def fail(message: str) -> None:
    raise deploy.DeployError(message)


def sync_file(path: Path) -> None:
    with path.open("rb") as stream:
        os.fsync(stream.fileno())


def sync_dir(path: Path) -> None:
    fd = os.open(path, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


@contextmanager
def exclusive_directory_lock(path: Path, label: str):
    flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0) | getattr(os, "O_NOFOLLOW", 0)
    try:
        fd = os.open(path, flags)
    except OSError:
        fail(f"cannot open {label} directory")
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            fail(f"{label} directory is locked by a running service")
        yield fd
    finally:
        try:
            fcntl.flock(fd, fcntl.LOCK_UN)
        finally:
            os.close(fd)


def check_hub_key_directory(path: Path) -> None:
    names = {item.name for item in path.iterdir()}
    if names != set(HUB_KEY_FILES):
        fail("hub key directory has an unexpected file set")
    for name in HUB_KEY_FILES:
        file = path / name
        try:
            metadata = file.lstat()
        except OSError:
            fail("hub key directory is incomplete")
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_mode & 0o077:
            fail("hub key files must be private regular files")
        if name == "broker-addr":
            if not 1 <= metadata.st_size <= 64:
                fail("hub broker address has an invalid size")
        elif metadata.st_size != 32:
            fail("hub key files must contain 32 bytes")


def copy_private_file(source: Path, destination: Path) -> None:
    source_fd = os.open(source, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
    try:
        metadata = os.fstat(source_fd)
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_mode & 0o077:
            fail("source key file is not a private regular file")
        destination_fd = os.open(
            destination,
            os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0),
            0o600,
        )
        try:
            destination_stream = os.fdopen(destination_fd, "wb")
        except Exception:
            os.close(destination_fd)
            raise
        with destination_stream as dst:
            with os.fdopen(os.dup(source_fd), "rb") as src:
                shutil.copyfileobj(src, dst, 1024 * 1024)
                dst.flush()
                os.fsync(dst.fileno())
    finally:
        os.close(source_fd)
    if deploy.sha256(source) != deploy.sha256(destination):
        fail("copied key file did not match its source")


def copy_hub_keys(source: Path, destination: Path) -> None:
    check_hub_key_directory(source)
    destination.mkdir(mode=0o700)
    for name in HUB_KEY_FILES:
        copy_private_file(source / name, destination / name)
    os.chmod(destination, 0o700)


def copy_image(source: Path, destination: Path) -> None:
    with source.open("rb") as src, destination.open("xb") as dst:
        shutil.copyfileobj(src, dst, 1024 * 1024)
        dst.flush()
        os.fsync(dst.fileno())
    os.chmod(destination, 0o600)


def debugfs_dump(state: Path, inner: str, destination: Path) -> None:
    deploy.run_quiet(
        [
            str(deploy.E2TOOLS["debugfs"]),
            "-R",
            f"dump {inner} {destination.name}",
            str(state.resolve(strict=True)),
        ],
        cwd=destination.parent,
    )
    if not destination.is_file() or destination.is_symlink():
        fail("debugfs did not extract the requested state file")
    os.chmod(destination, 0o600)


def extract_hub_keys(state: Path, output: Path) -> None:
    output.mkdir(mode=0o700)
    for name in HUB_KEY_FILES:
        debugfs_dump(state, f"/hub-keys/{name}", output / name)
    os.chmod(output, 0o700)


def write_checksums(stage: Path, names: tuple[str, ...]) -> None:
    path = stage / "SHA256SUMS"
    with path.open("x", encoding="ascii") as stream:
        for name in names:
            stream.write(f"{deploy.sha256(stage / name)}  {name}\n")
        stream.flush()
        os.fsync(stream.fileno())
    os.chmod(path, 0o600)


def copy_stopped_state(
    source_base: Path,
    broker_cli: Path,
    broker_sha256: str,
    output: Path,
    *,
    stopped: bool,
) -> Path:
    if not stopped:
        fail("pass --stopped only after the source runtime has exited")
    source_base = deploy.private_dir(source_base, "source service directory", owner=os.geteuid())
    source_state_dir = deploy.private_dir(source_base / "state", "source state directory", owner=os.geteuid())
    source_keys = deploy.private_dir(source_base / "keys", "source hub key directory", owner=os.geteuid())
    source_image = deploy.private_file(source_state_dir / "active.ext2", "source active.ext2", owner=os.geteuid())
    broker = deploy.regular_file(broker_cli, "pinned candidate broker", executable=True)
    if len(broker_sha256) != 64 or any(c not in "0123456789abcdef" for c in broker_sha256):
        fail("candidate broker SHA-256 pin is invalid")
    if deploy.sha256(broker) != broker_sha256:
        fail("candidate broker does not match its trusted SHA-256 pin")
    if source_image.stat().st_size != STATE_BYTES:
        fail("source active.ext2 has an unexpected size")

    parent, destination = deploy.output_path(output, "single-guest state output")
    if destination == source_base or source_base in destination.parents:
        fail("state copy output must be outside the source service directory")
    stage = Path(tempfile.mkdtemp(prefix="." + destination.name + ".copy-", dir=parent))
    os.chmod(stage, 0o700)
    work = stage / ".work"
    work.mkdir(mode=0o700)
    try:
        with exclusive_directory_lock(source_state_dir, "source state"):
            with exclusive_directory_lock(source_keys, "source hub key"):
                check_hub_key_directory(source_keys)
                deploy.run_quiet([str(deploy.E2TOOLS["e2fsck"]), "-fn", str(source_image)])
                source_hash_before = deploy.sha256(source_image)
                rollback_image = stage / "source-active.ext2"
                copy_image(source_image, rollback_image)
                deploy.run_quiet(
                    [str(deploy.E2TOOLS["e2fsck"]), "-fn", str(rollback_image.resolve(strict=True))]
                )

                slots = stage / "reader.slots"
                debugfs_dump(rollback_image, "/reader.slots", slots)
                if slots.stat().st_size != RAW_BYTES:
                    fail("source ext2 image has no complete 64 MiB reader.slots")
                deploy.inspect_slots(slots)

                decoded = work / "decoded"
                config = deploy.unpack_and_check(broker, slots, decoded)
                staged_keys = work / "hub-keys"
                copy_hub_keys(source_keys, staged_keys)
                deploy.run_quiet([str(broker), "check-pair", str(decoded / "reader"), str(staged_keys)])

                state = stage / "state.ext2"
                build_work = work / "build"
                build_work.mkdir(mode=0o700)
                deploy.create_ext2_state(slots, state, build_work, hub_keys=staged_keys)
                deploy.run_quiet([str(deploy.E2TOOLS["e2fsck"]), "-fn", str(state.resolve(strict=True))])

                roundtrip_slots = work / "roundtrip.slots"
                debugfs_dump(state, "/reader.slots", roundtrip_slots)
                if deploy.sha256(roundtrip_slots) != deploy.sha256(slots):
                    fail("new state image changed the broker raw slots")
                deploy.inspect_slots(roundtrip_slots)
                roundtrip = work / "roundtrip"
                roundtrip_config = deploy.unpack_and_check(broker, roundtrip_slots, roundtrip)
                if roundtrip_config != config:
                    fail("new state image changed the broker configuration")

                roundtrip_keys = work / "roundtrip-hub-keys"
                extract_hub_keys(state, roundtrip_keys)
                check_hub_key_directory(roundtrip_keys)
                for name in HUB_KEY_FILES:
                    if deploy.sha256(roundtrip_keys / name) != deploy.sha256(source_keys / name):
                        fail("new state image changed a hub key file")
                deploy.run_quiet(
                    [str(broker), "check-pair", str(roundtrip / "reader"), str(roundtrip_keys)]
                )

                source_hash_after = deploy.sha256(source_image)
                rollback_hash = deploy.sha256(rollback_image)
                if source_hash_before != source_hash_after or rollback_hash != source_hash_before:
                    fail("source active.ext2 changed while copying")

        shutil.rmtree(work)
        state_hash = deploy.sha256(state)
        slots_hash = deploy.sha256(slots)
        metadata = {
            "schema": 1,
            "source_state_bytes": STATE_BYTES,
            "source_active_sha256": source_hash_before,
            "reader_slots_bytes": RAW_BYTES,
            "reader_slots_sha256": slots_hash,
            "state_bytes": STATE_BYTES,
            "state_sha256": state_hash,
            "broker_sha256": broker_sha256,
            "sync_bind": config["sync_bind"],
            "sync_hub": config["sync_hub"],
            "state_layout": ["reader.slots", "hub-keys/"],
        }
        deploy.write_json(stage / "state-copy.json", metadata)
        sync_file(stage / "state-copy.json")
        write_checksums(
            stage,
            ("source-active.ext2", "reader.slots", "state.ext2", "state-copy.json"),
        )
        sync_dir(stage)
        os.rename(stage, destination)
        sync_dir(parent)
        return destination
    except Exception:
        shutil.rmtree(stage, ignore_errors=True)
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-base", type=Path, required=True,
                        help="stopped private reader-runtime base with state/ and keys/")
    parser.add_argument("--broker-cli", type=Path, required=True,
                        help="candidate broker CLI matching the new guest binary")
    parser.add_argument("--broker-sha256", required=True,
                        help="independently trusted SHA-256 pin for the candidate broker")
    parser.add_argument("--output", type=Path, required=True,
                        help="new output directory under an existing private parent")
    parser.add_argument("--stopped", action="store_true", required=True,
                        help="confirm the old runtime unit has stopped")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        result = copy_stopped_state(
            args.source_base,
            args.broker_cli,
            args.broker_sha256,
            args.output,
            stopped=args.stopped,
        )
    except deploy.DeployError as error:
        print(f"single-guest state copy: {error}", file=sys.stderr)
        return 1
    except OSError:
        print("single-guest state copy: filesystem operation failed", file=sys.stderr)
        return 1
    print(f"created private single-guest state copy at {result}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
