#!/usr/bin/env python3
"""Focused host-side checks for the pinned Snix CLI provenance gate."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import types
import tempfile
import unittest

os.sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("import-snapshot-castore")
IMPORTER = types.ModuleType("import_snapshot_castore")
exec(compile(SCRIPT.read_text(encoding="utf-8"), str(SCRIPT), "exec"), IMPORTER.__dict__)


class SnixStoreProvenanceTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="reader-snix-provenance-test-")
        self.root = Path(self.temp.name)
        os.chmod(self.root, 0o700)
        self.binary = self.root / "snix-store"
        self.binary.write_bytes(b"test executable bytes")
        os.chmod(self.binary, 0o755)
        self.exporter = self.root / "reader-hermit-snapshot-export"
        self.exporter.write_bytes(b"test exporter bytes")
        os.chmod(self.exporter, 0o755)
        self.provenance = self.root / "snix-store.provenance.json"

    def tearDown(self) -> None:
        self.temp.cleanup()

    def write_provenance(
        self,
        *,
        revision: str | None = None,
        digest: str | None = None,
        exporter_digest: str | None = None,
    ) -> None:
        document = {
            "source_revision": revision or IMPORTER.PINNED_SNIX_REV,
            "binary_sha256": digest or hashlib.sha256(self.binary.read_bytes()).hexdigest(),
            "hermit_exporter_sha256": exporter_digest or hashlib.sha256(self.exporter.read_bytes()).hexdigest(),
        }
        self.provenance.write_text(json.dumps(document), encoding="utf-8")
        os.chmod(self.provenance, 0o644)

    def test_accepts_binary_matching_the_pinned_source_record(self) -> None:
        self.write_provenance()
        binary, provenance = IMPORTER.validate_snix_store(str(self.binary))
        self.assertEqual(binary, str(self.binary))
        self.assertEqual(IMPORTER.validate_hermit_exporter(str(self.exporter), provenance), str(self.exporter))

    def test_rejects_wrong_source_revision(self) -> None:
        self.write_provenance(revision="0" * 40)
        with self.assertRaises(IMPORTER.GateError):
            IMPORTER.validate_snix_store(str(self.binary))

    def test_rejects_binary_digest_mismatch(self) -> None:
        self.write_provenance(digest="0" * 64)
        with self.assertRaises(IMPORTER.GateError):
            IMPORTER.validate_snix_store(str(self.binary))

    def test_rejects_symlinked_provenance(self) -> None:
        target = self.root / "provenance-target"
        target.write_text(
            json.dumps(
                {
                    "source_revision": IMPORTER.PINNED_SNIX_REV,
                    "binary_sha256": hashlib.sha256(self.binary.read_bytes()).hexdigest(),
                    "hermit_exporter_sha256": hashlib.sha256(self.exporter.read_bytes()).hexdigest(),
                }
            ),
            encoding="utf-8",
        )
        self.provenance.symlink_to(target)
        with self.assertRaises(IMPORTER.GateError):
            IMPORTER.validate_snix_store(str(self.binary))

    def test_rejects_hermit_exporter_digest_mismatch(self) -> None:
        self.write_provenance()
        _, provenance = IMPORTER.validate_snix_store(str(self.binary))
        self.exporter.write_bytes(b"changed exporter bytes")
        with self.assertRaises(IMPORTER.GateError):
            IMPORTER.validate_hermit_exporter(str(self.exporter), provenance)

    def test_rejects_symlinked_hermit_exporter(self) -> None:
        self.write_provenance()
        _, provenance = IMPORTER.validate_snix_store(str(self.binary))
        target = self.root / "exporter-target"
        target.write_bytes(self.exporter.read_bytes())
        os.chmod(target, 0o755)
        symlink = self.root / "exporter-link"
        symlink.symlink_to(target)
        with self.assertRaises(IMPORTER.GateError):
            IMPORTER.validate_hermit_exporter(str(symlink), provenance)


if __name__ == "__main__":
    unittest.main()
