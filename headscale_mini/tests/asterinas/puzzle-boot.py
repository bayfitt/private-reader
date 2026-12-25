#!/usr/bin/env python3
"""Boot the Snix broker from a verified PuzzleFS root with disposable ext2 state."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tempfile
import time

spec = importlib.util.spec_from_file_location("slots", Path(__file__).with_name("raw-boot.py"))
slots = importlib.util.module_from_spec(spec)
spec.loader.exec_module(slots)
BLOCK = 4096


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def run(*cmd, cwd=None):
    result = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
    if result.returncode:
        raise RuntimeError(f"{cmd[0]} failed ({result.returncode})\n{result.stdout[-800:]}\n{result.stderr[-800:]}")
    return result.stdout.strip()


def make_state(work, provisioned=None, *, hub_keys=None):
    # Use the pinned ext2 driver's supported feature set. Don't touch host devices.
    seed = work / "seed"
    seed.mkdir()
    if provisioned is None:
        slots.make_disk(seed / "reader.slots")
    else:
        require(provisioned.is_file() and provisioned.stat().st_size == 64 * 1024 * 1024,
                "expected a disposable 64 MiB broker snapshot")
        shutil.copyfile(provisioned, seed / "reader.slots")
    os.chmod(seed / "reader.slots", 0o600)
    if hub_keys is not None:
        shutil.copytree(hub_keys, seed / "hub-keys")
    image = work / "state.ext2"
    with image.open("xb") as file:
        file.truncate(80 * 1024 * 1024)
    run("/usr/sbin/mke2fs", "-q", "-t", "ext2", "-m", "0", "-b", "4096", "-I", "256",
        "-O", "none,filetype,sparse_super,large_file", "-E", "lazy_itable_init=0",
        "-e", "continue", "-d", seed, image)
    # A sparse first write has to persist inode and block bitmap changes as
    # well as the snapshot. Allocate once, while offline, before any guest I/O.
    run("/usr/sbin/debugfs", "-w", "-R", "fallocate /reader.slots 0 16383", image)
    for index in (0, 8192, 16383):
        require(int(debugfs(image, f"bmap /reader.slots {index}")) > 0, "unallocated snapshot")
    run("/usr/sbin/e2fsck", "-fn", image)
    return image


def debugfs(state, command):
    return run("/usr/sbin/debugfs", "-R", command, state.name, cwd=state.parent)


def snapshot(state):
    dest = state.parent / "snapshot"
    dest.unlink(missing_ok=True)
    debugfs(state, "dump /reader.slots snapshot")
    require(dest.stat().st_size == slots.DISK_SIZE, "unexpected snapshot length")
    return dest


def damage(state, logical, byte):
    # Translate through ext2 on the stopped VM. Verify that only the requested
    # file byte changes. Never assume a contiguous file or touch host disks.
    require(state.name == "state.ext2" and not state.is_symlink(), "wrong test disk")
    mapped = int(debugfs(state, f"bmap /reader.slots {logical}"))
    require(0 < mapped < state.stat().st_size // BLOCK and 0 <= byte < BLOCK, "unmapped block")
    with state.open("r+b") as disk:
        disk.seek(mapped * BLOCK + byte)
        old = disk.read(1)
        disk.seek(-1, os.SEEK_CUR)
        disk.write(bytes([old[0] ^ 1]))
        disk.flush()
        os.fsync(disk.fileno())


def mkroot(image, init, pack, out, work):
    # Only use the gated Snix export. Never copy from the worker's store.
    report = json.loads((image.parent / "verified.json").read_text())
    require(report["sha256"] and report["firecracker"], "unverified Snix release")
    baseline = Path(__file__).resolve().parents[2] / "nix/asterinas-reference.sha256"
    require((image / "SHA256SUMS").read_bytes() == baseline.read_bytes(), "unexpected baseline")
    run("sha256sum", "-c", "SHA256SUMS", cwd=image)
    # Establish determinism for the entire Snix export independently of
    # packaging the smaller set of files actually executed in the guest.
    first, second = work / "closure-a.pzfs", work / "closure-b.pzfs"
    run(pack, image, first)
    run(pack, image, second)
    run("cmp", first, second)
    closure_sha = sha(first)
    require(sha(second) == closure_sha, "Snix closure image digests differ")
    (out / "determinism.log").write_text(run("sha256sum", first.name, second.name, cwd=work) + "\n")
    return pack_root(image, init, pack, out, work, closure_sha)


def pack_root(image, init, pack, out, work, closure_sha, binary=None, *, hub=None):
    tree = work / "root"
    for sub in ["bin", "dev", "etc", "proc", "sys", "tmp", "run", "state", "var/lib"]:
        (tree / sub).mkdir(parents=True)
    shutil.copy(init, tree / "init")
    shutil.copy(binary or image / "bin/headscale_mini", tree / "bin/headscale_mini")
    (tree / "bin/reader").symlink_to("headscale_mini")
    (tree / "etc/passwd").write_text("root:x:0:0::/state:/nonexistent\n")
    (tree / "etc/group").write_text("root:x:0:\n")
    (tree / "etc/read-test").write_bytes(bytes(i % 251 for i in range(131103)))
    if hub is not None:
        hub_binary, snapshot, snapshot_pin = hub
        (tree / "sbin").mkdir()
        shutil.copy(hub_binary, tree / "sbin/reader-hub")
        shutil.copytree(snapshot, tree / "corpus")
        (tree / "corpus-manifest.sha256").write_text(snapshot_pin + "\n")
    root = out / "rootfs.pzfs"
    run(pack, tree, root)
    # Changing timestamps between builds must have no effect on the image.
    os.utime(tree / "init", (100000, 100000))
    repeat = work / "repeat.pzfs"
    run(pack, tree, repeat)
    run("cmp", root, repeat)
    digest = sha(root)
    require(digest == sha(repeat), "images differ")
    with root.open("rb") as f:
        magic, version, flags, off, length, pin = struct.unpack("<8sIIQQ32s", f.read(64))
        require((magic, version, flags) == (b"PZFS_BLK", 1, 0), "invalid superblock")
        require(64 <= off <= off + length <= root.stat().st_size, "manifest out of bounds")
        f.seek(off)
        require(hashlib.sha256(f.read(length)).digest() == pin, "manifest digest mismatch")
    (out / "manifest.sha256").write_text(pin.hex() + "\n")
    with (out / "determinism.log").open("a") as log:
        log.write(f"{digest}  rootfs.pzfs\n{sha(repeat)}  repeat.pzfs\n")
    root.chmod(0o444)
    return root, pin.hex(), closure_sha


def config(root, volume, kernel, pin):
    return {
        "boot-source": {
            "kernel_image_path": str(kernel),
            "boot_args": "console=ttyS0 earlycon panic=-1 loglevel=error i8042.exist "
                         "root=/dev/vda rootfstype=puzzlefs ro init=/init "
                         f"puzzlefs_sha256={pin} hsm.raw=1 hsm.state=/dev/reader-slots hsm.smoke=1",
        },
        # This pinned Asterinas walks Firecracker's two MMIO disks in reverse
        # order. Select root explicitly and avoid automatic boot argument injection.
        "drives": [
            {"drive_id": "state", "path_on_host": str(volume), "is_root_device": False, "is_read_only": False, "cache_type": "Writeback"},
            {"drive_id": "root", "path_on_host": str(root), "is_root_device": False, "is_read_only": True},
        ],
        "machine-config": {"vcpu_count": 2, "mem_size_mib": 1024},
        "network-interfaces": [],
    }


def boot(label, fc, guest, work, out, expected):
    (work / "guest.json").write_text(json.dumps(guest))
    serial = work / "serial"
    with serial.open("wb") as log:
        with subprocess.Popen([fc, "--no-api", "--config-file", "guest.json"], cwd=work,
                              stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT) as proc:
            try:
                end = time.monotonic() + 55
                while proc.poll() is None and time.monotonic() < end:
                    time.sleep(0.1)
                    if re.search(rb"panicked at|Kernel panic|Oops:", serial.read_bytes()):
                        break
            finally:
                if proc.poll() is None:
                    proc.kill()
    text = slots.ANSI_ESCAPE.sub("", serial.read_text(errors="replace"))
    safe = [s for s in text.splitlines() if s.startswith(("puzzle-init:", "headscale_mini:", "/dev/vda / ", "/dev/vdb /var/lib "))
            or "puzzlefs chunk sha256 mismatch" in s or "rootfs is ready" in s or "ERROR" in s]
    (out / (label + ".log")).write_text("\n".join(safe) + f"\nFirecracker status={proc.returncode}\n")
    failure = f"{label} failed.\n" + text[-2000:]
    require(proc.returncode == 0 and not re.search(r"panicked at|Kernel panic|Oops:", text), failure)
    require("IoError" not in text and "failed to do Read" not in text, failure)
    require("/dev/vda / puzzlefs ro" in text and "create on / returned EROFS" in text, failure)
    require("write, truncate, chmod, rename, unlink and rmdir returned EROFS" in text, failure)
    if expected in ("replaced", "manifest"):
        check = "pin" if expected == "replaced" else "sha256"
        require(f"puzzlefs manifest {check} mismatch" in text, failure)
        require("secondary image mount rejected:" in text and "os error 5)" in text, failure)
        require("handing off" not in text and "headscale_mini:" not in text, failure)
    elif expected == "tampered":
        require("read returned EIO" in text and "puzzlefs chunk sha256 mismatch" in text, failure)
        require("handing off" not in text and "headscale_mini:" not in text, failure)
    else:
        require("partial, repeated and EOF reads passed" in text, failure)
        require("/dev/vdb /var/lib ext2 rw" in text and "handing off" in text, failure)
        if expected == "corrupt":
            require("unrecognized or corrupt disk" in text and "boot verified" not in text, failure)
        else:
            require("AF_PACKET blocked with SIGSYS" in text, failure)
            require(f"boot verified (state={expected}, generation=2)" in text, failure)
    print(label, "passed", flush=True)


def test(image, kernel, init, pack, out, work):
    root, pin, closure_sha = mkroot(image, init, pack, out, work)
    test_disks(image, kernel, pack, out, work, root, pin, closure_sha)


def test_disks(image, kernel, pack, out, work, root, pin, closure_sha):
    root_sha = sha(root)
    fc = image / "bin/firecracker"
    state = make_state(work)
    guest = config(root, state, kernel, pin)
    for index, label, expected, seqs in [
        (1, "boot1", "new", (3, 2)), (2, "boot2", "restored", (3, 4)),
        (3, "boot3-fallback", "restored", (3, 4)),
    ]:
        if index == 3:
            damage(state, slots.HALF // BLOCK, 56)
            bad = snapshot(state)
            require(slots.slot_header(bad, slots.HALF).get("corrupt"), "CRC injection failed")
            require(slots.slot_header(bad, 0)["seq"] == 3, "lost the valid slot")
        boot(label, fc, guest, work, out, expected)
        data = snapshot(state)
        actual = tuple(slots.slot_header(data, off)["seq"] for off in (0, slots.HALF))
        require(seqs == actual, f"expected {seqs}, observed {actual}")
    for logical in (1, slots.HALF // BLOCK + 1):
        damage(state, logical, 0)
    before = sha(snapshot(state))
    boot("boot4-both-corrupt", fc, guest, work, out, "corrupt")
    require(sha(snapshot(state)) == before, "corrupt snapshots overwritten")
    # Validate the filesystem independently of broker payload validity.
    (out / "e2fsck.log").write_text(run("/usr/sbin/e2fsck", "-fn", state.name, cwd=work) + "\n")
    broken = work / "rootfs-tampered.pzfs"
    run(pack, "--tamper", root, broken, "/bin/headscale_mini")
    diff = subprocess.run(["cmp", "-l", root, broken], check=False, text=True, capture_output=True)
    require(diff.returncode == 1 and len(diff.stdout.splitlines()) == 1, "expected one changed byte")
    pos, old, new = diff.stdout.split()
    require((int(old, 8) ^ int(new, 8)).bit_count() == 1, "expected one changed bit")
    boot("boot5-tampered", fc, config(broken, state, kernel, pin), work, out, "tampered")
    # Repack a structurally valid, self-consistent alternate disk. It must be
    # rejected against the separately provisioned manifest pin.
    alternate = work / "replacement.pzfs"
    (work / "root/etc/changed").write_bytes(b"unexpected\n")
    run(pack, work / "root", alternate)
    replaced = config(root, alternate, kernel, pin)
    replaced["drives"][0]["is_read_only"] = True
    replaced["boot-source"]["boot_args"] += " pzfs_test_reject=1"
    boot("boot6-replaced", fc, replaced, work, out, "replaced")
    # Keep the trusted header intact and corrupt the actual manifest.
    damaged = work / "metadata.pzfs"
    shutil.copyfile(root, damaged)
    with damaged.open("r+b") as file:
        file.seek(16)
        manifest_start = struct.unpack("<Q", file.read(8))[0]
        file.seek(manifest_start)
        byte = file.read(1)[0]
        file.seek(manifest_start)
        file.write(bytes([byte ^ 1]))
    replaced["drives"][0]["path_on_host"] = str(damaged)
    boot("boot7-manifest", fc, replaced, work, out, "manifest")
    require(sha(root) == root_sha, "root image changed during boot")
    (out / "root-checks.json").write_text(json.dumps({
        "root_sha256": sha(root), "kernel_sha256": sha(kernel), "manifest_sha256": pin,
        "snix_closure_pzfs_sha256": closure_sha,
        "tampered_byte": int(pos) - 1, "snapshot_bytes_preserved": True, "ext2_check": True,
        "broker_sha256": sha(image / "bin/headscale_mini"), "boots": 7,
        "replacement_rejected": True, "manifest_tamper_rejected": True,
    }, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser()
    for name in ["image", "kernel", "init", "pack", "out"]:
        parser.add_argument(name, type=lambda s: Path(s).resolve())
    args = parser.parse_args()
    os.umask(0o077)
    args.out.mkdir()
    with tempfile.TemporaryDirectory(dir=args.out) as temp:
        test(**vars(args), work=Path(temp))


if __name__ == "__main__":
    main()
