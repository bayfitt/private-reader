#!/usr/bin/env python3
"""Synthetic tests for stopped-state copying; never inspect production state."""

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("copy_single_guest_state", HERE / "copy_single_guest_state.py")
COPY = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(COPY)
DEPLOY = COPY.deploy
PROJECT_ROOT = HERE.parents[2]
SYNTHETIC_BROKER = PROJECT_ROOT / "out/asterinas-tor-prototype/build/asterinas"


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write_private(path, data, mode=0o600):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.write_bytes(data)
    os.chmod(path, mode)


def make_source_disk(path, slots):
    seed = path.parent / "seed"
    seed.mkdir(mode=0o700)
    shutil.copyfile(slots, seed / "reader.slots")
    os.chmod(seed / "reader.slots", 0o600)
    with path.open("xb") as image:
        image.truncate(DEPLOY.STATE_IMAGE_SIZE)
    DEPLOY.run_quiet([
        str(DEPLOY.E2TOOLS["mke2fs"]), "-q", "-t", "ext2", "-m", "0", "-b", "4096", "-I", "256",
        "-O", "none,filetype,sparse_super,large_file", "-E", "lazy_itable_init=0", "-e", "continue",
        "-d", str(seed), str(path),
    ])
    DEPLOY.run_quiet([
        str(DEPLOY.E2TOOLS["debugfs"]), "-w", "-R", "fallocate /reader.slots 0 16383", str(path),
    ])
    DEPLOY.run_quiet([str(DEPLOY.E2TOOLS["e2fsck"]), "-fn", str(path)])
    os.chmod(path, 0o600)


@unittest.skipUnless(SYNTHETIC_BROKER.is_file() and os.access(SYNTHETIC_BROKER, os.X_OK),
                     "synthetic Asterinas broker artifact is unavailable")
class StoppedStateCopyTests(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp(prefix="single-guest-state-", dir="/tmp"))
        os.chmod(self.temp, 0o700)
        self.addCleanup(shutil.rmtree, self.temp, ignore_errors=True)
        self.base = self.temp / "source"
        self.base.mkdir(mode=0o700)
        (self.base / "state").mkdir(mode=0o700)

        self.broker = SYNTHETIC_BROKER
        self.broker_sha256 = sha256(self.broker)
        self.reader = self.temp / "reader"
        keys = self.base / "keys"
        node = self.run_admin("hub-init", keys)
        self.run_admin("init", self.reader)
        config = {
            "hub_key": node,
            "endpoint": "203.0.113.9:51820",
            "sync_bind": DEPLOY.SYNC_BIND,
            "sync_hub": DEPLOY.SYNC_HUB,
            "discovery": ["descriptor:x25519:" + "a" * 52],
        }
        write_private(self.reader / "config.json", json.dumps(config).encode())
        self.run_admin("pair-hub", self.reader, keys)
        self.run_admin("check-pair", self.reader, keys)
        write_private(self.reader / "hostname", b"fixture.onion")
        self.run_admin("check", self.reader)

        seed = self.temp / "source-slots"
        seed.mkdir(mode=0o700)
        self.slots = seed / "reader.slots"
        self.run_admin("pack-raw", self.reader, self.slots)
        self.active = self.base / "state/active.ext2"
        make_source_disk(self.active, self.slots)


    def run_admin(self, *args):
        result = subprocess.run(
            [str(SYNTHETIC_BROKER), *(str(arg) for arg in args)],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr.decode(errors="replace"))
        return result.stdout.decode().strip()

    def invoke(self, output):
        return COPY.copy_stopped_state(
            self.base, self.broker, self.broker_sha256, output, stopped=True,
        )

    def test_existing_ext2_builder_retains_broker_only_layout(self):
        work = self.temp / "legacy-build"
        work.mkdir(mode=0o700)
        state = self.temp / "legacy-state.ext2"
        DEPLOY.create_ext2_state(self.slots, state, work)
        DEPLOY.run_quiet([str(DEPLOY.E2TOOLS["e2fsck"]), "-fn", str(state)])
        listing = DEPLOY.run_quiet(
            [str(DEPLOY.E2TOOLS["debugfs"]), "-R", "ls -l /", str(state)]
        )
        self.assertIn("reader.slots", listing)
        self.assertNotIn("hub-keys", listing)

    def test_copies_clean_stopped_image_and_hub_keys_without_changing_source(self):
        before = sha256(self.active)
        output = self.invoke(self.temp / "result")
        self.assertEqual(sha256(self.active), before)
        self.assertEqual(sha256(output / "source-active.ext2"), before)
        self.assertEqual((output / "source-active.ext2").stat().st_size, DEPLOY.STATE_IMAGE_SIZE)
        self.assertEqual((output / "state.ext2").stat().st_size, DEPLOY.STATE_IMAGE_SIZE)
        self.assertEqual((output / "reader.slots").stat().st_size, DEPLOY.SLOT_SIZE)
        self.assertEqual(sha256(output / "reader.slots"), sha256(self.slots))
        self.assertEqual((output.stat().st_mode & 0o777), 0o700)
        for name in ("source-active.ext2", "reader.slots", "state.ext2", "state-copy.json", "SHA256SUMS"):
            self.assertEqual((output / name).stat().st_mode & 0o777, 0o600)

        DEPLOY.run_quiet([str(DEPLOY.E2TOOLS["e2fsck"]), "-fn", str(output / "state.ext2")])
        roundtrip = self.temp / "candidate-slots"
        COPY.debugfs_dump(output / "state.ext2", "/reader.slots", roundtrip)
        self.assertEqual(sha256(roundtrip), sha256(self.slots))
        extracted_keys = self.temp / "candidate-hub-keys"
        COPY.extract_hub_keys(output / "state.ext2", extracted_keys)
        for name in COPY.HUB_KEY_FILES:
            self.assertEqual(sha256(extracted_keys / name), sha256(self.base / "keys" / name))

        metadata = json.loads((output / "state-copy.json").read_text())
        self.assertEqual(metadata["sync_bind"], "10.0.2.15:9000")
        self.assertEqual(metadata["sync_hub"], "10.0.2.2:51820")

    def test_rejects_a_busy_runtime_state_directory_without_output(self):
        fd = os.open(self.base / "state", os.O_RDONLY | os.O_DIRECTORY)
        try:
            import fcntl
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            output = self.temp / "busy-result"
            with self.assertRaises(DEPLOY.DeployError):
                self.invoke(output)
            self.assertFalse(output.exists())
            self.assertFalse(list(self.temp.glob(".busy-result.copy-*")))
        finally:
            os.close(fd)

    def test_rejects_a_busy_hub_key_directory_without_output(self):
        fd = os.open(self.base / "keys", os.O_RDONLY | os.O_DIRECTORY)
        try:
            import fcntl
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            output = self.temp / "busy-keys-result"
            with self.assertRaises(DEPLOY.DeployError):
                self.invoke(output)
            self.assertFalse(output.exists())
            self.assertFalse(list(self.temp.glob(".busy-keys-result.copy-*")))
        finally:
            os.close(fd)

    def test_requires_output_outside_the_source_runtime(self):
        output = self.base / "staged"
        with self.assertRaises(DEPLOY.DeployError):
            self.invoke(output)
        self.assertFalse(output.exists())
        self.assertFalse(list(self.base.glob(".staged.copy-*")))

    def test_refuses_dirty_source_without_output(self):
        with self.active.open("r+b") as stream:
            stream.seek(1080)
            stream.write(b"\0\0")
            stream.flush()
            os.fsync(stream.fileno())
        output = self.temp / "dirty-result"
        with self.assertRaises(DEPLOY.DeployError):
            self.invoke(output)
        self.assertFalse(output.exists())
        self.assertFalse(list(self.temp.glob(".dirty-result.copy-*")))


if __name__ == "__main__":
    unittest.main()
