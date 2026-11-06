import io
import json
from pathlib import Path
import struct
import tarfile
import tempfile
import unittest
import zlib

from capture_io import publish, publish_reference

REF = "bc663001f5efe88e94d26be8d2e7828ed92cfec4"


def png(width, height):
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress((b"\0" + b"\0" * width * 4) * height)) + chunk(b"IEND", b""))


class PublicationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.output = self.root / "output"
        self.output.mkdir()
        first = self.root / "first"
        first.mkdir()
        (first / "proof.txt").write_text("previous successful run")
        self.previous = publish(first, self.output, "previous", {"kind": "native"}, ["proof.txt"])
        self.pointer = (self.output / "latest.json").read_bytes()

    def tearDown(self): self.temp.cleanup()

    def assert_previous_retained(self):
        self.assertEqual((self.output / "latest.json").read_bytes(), self.pointer)
        self.assertEqual((self.previous / "proof.txt").read_text(), "previous successful run")

    def reference_stage(self, receipt=None, omit=None):
        stage = self.root / "candidate"
        stage.mkdir()
        (stage / "source.tgz").write_bytes(b"frozen source archive")
        (stage / "tools.tgz").write_bytes(b"capture tools")
        with tarfile.open(stage / "results.tgz", "w:gz") as archive:
            def add(name, body):
                entry = tarfile.TarInfo(name)
                entry.size = len(body)
                archive.addfile(entry, io.BytesIO(body))
            add("test-results/rune-ui-capture-receipt.json", json.dumps(receipt or {"run_id": "fresh", "reference": REF, "status": 0}).encode())
            for theme in ("light", "dark"):
                for scene in ("onboarding", "providers", "chat", "chat-minimum"):
                    folder = f"test-results/rune-ui-reference/reference-Round-0-reference-{theme}"
                    size = [680, 560] if scene == "chat-minimum" else [1200, 800]
                    add(f"{folder}/{scene}.png", png(*size))
                    add(f"{folder}/{scene}.json", json.dumps({"reference": REF, "theme": theme, "viewport": size}).encode())
                    if (theme, scene) != omit:
                        add(f"{folder}/{scene}.aria.txt", b"- button 'Synthetic control'")
        return stage

    def test_partial_native_run_cannot_replace_previous_manifest(self):
        stage = self.root / "partial"
        stage.mkdir()
        (stage / "one.png").write_bytes(b"partial")
        with self.assertRaisesRegex(ValueError, "Incomplete capture"):
            publish(stage, self.output, "partial", {"kind": "native"}, ["one.png", "two.png"])
        self.assert_previous_retained()
        self.assertFalse((self.output / "runs/partial").exists())

    def test_missing_transfer_does_not_publish_successful_guest_status(self):
        stage = self.root / "missing-transfer"
        stage.mkdir()
        with self.assertRaisesRegex(ValueError, "transfer missing"):
            publish_reference(stage, self.output, "fresh", REF)
        self.assert_previous_retained()

    def test_wrong_run_receipt_cannot_reuse_earlier_archive(self):
        stage = self.reference_stage({"run_id": "earlier", "reference": REF, "status": 0})
        with self.assertRaisesRegex(ValueError, "receipt mismatch"):
            publish_reference(stage, self.output, "fresh", REF)
        self.assert_previous_retained()

    def test_incomplete_reference_cannot_publish(self):
        stage = self.reference_stage(omit=("dark", "providers"))
        with self.assertRaisesRegex(ValueError, "Incomplete capture"):
            publish_reference(stage, self.output, "fresh", REF)
        self.assert_previous_retained()

    def test_complete_reference_gets_new_pointer_and_no_stale_files(self):
        stage = self.reference_stage()
        current = publish_reference(stage, self.output, "fresh", REF)
        self.assertEqual(current, self.output / "runs/fresh")
        self.assertEqual(json.loads((self.output / "latest.json").read_text())["run_id"], "fresh")
        self.assertFalse((current / "proof.txt").exists())
        receipt = json.loads((current / "capture-run.json").read_text())
        self.assertEqual(len(receipt["artifacts"]), 25)
        self.assertEqual(receipt["reference"], REF)
        self.assertEqual((self.previous / "proof.txt").read_text(), "previous successful run")


if __name__ == "__main__": unittest.main()
