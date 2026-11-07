"""Behavior checks for patched source disclosure and complete offline notice output."""
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch


SPEC = importlib.util.spec_from_file_location("generate_notices", Path(__file__).with_name("generate-notices.py"))
N = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(N)


class GenerateNoticesTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="rune-notices-test-")
        self.addCleanup(self.temporary.cleanup)
        self.repo = Path(self.temporary.name).resolve()
        self.package = self.repo / "packages/rune-macos"
        self.projection = self.package / "vendor/rune"
        self.crate = self.projection / "crates/rune"
        self.output = self.repo / "generated"
        self.toolchain = self.repo / "toolchain"
        for path, data in {
            self.repo / "LICENSE": b"Aiden fixture license\n",
            self.package / "Cargo.toml": b'[package]\nname = "aiden-rune"\n',
            self.package / "Cargo.lock": b"locked application fixture\n",
            self.package / "scripts/notices/upstream.json": b"[]\n",
            self.crate / "Cargo.toml": b'[package]\nname = "rune"\nlicense = "MIT"\n',
            self.crate / "src/lib.rs": b"reviewed modified source\n",
            self.crate / "LICENSE": b"Copyright Anomaly fixture\nMIT permission and warranty fixture\n",
            self.crate / "assets/Inter-LICENSE.txt": b"Inter OFL fixture\n",
            self.crate / "assets/IBMPlexMono-LICENSE.txt": b"Plex OFL fixture\n",
            self.toolchain / "COPYRIGHT": b"Rust fixture copyright\n",
            self.toolchain / "LICENSE-APACHE": b"Rust Apache fixture\n",
            self.toolchain / "LICENSE-MIT": b"Rust MIT fixture\n",
        }.items():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        reviewed_patch = self.package / "patches/rune-focus-request.patch"
        reviewed_patch.parent.mkdir()
        shutil.copyfile(N.PACKAGE / "patches/rune-focus-request.patch", reviewed_patch)
        self.provenance = {
            "upstream": {"repository": "https://github.com/anomalyco/rune",
                         "commit": "781e2b6d87cd5f32d6f4365956fad4baaf24ee50"},
            "patchSha256": "a32fa514fd9ae3fb2a297efe1a8d6cef6a368ca6d3e233776c92496c359cf890",
            "inventorySha256": hashlib.sha256(b"small independent fixture inventory").hexdigest(),
        }
        (self.projection / "rune-focus-provenance.json").write_text(json.dumps(self.provenance) + "\n")
        # The injected verifier's independent oracle is the complete fixture byte tree.
        # Tests alter real files after this snapshot; the generator must consult it.
        self.expected_projection = self.snapshot(self.projection)
        self.verifications = 0
        root = self.record("root", "aiden-rune", self.package / "Cargo.toml")
        rune = self.record("rune-path", "rune", self.crate / "Cargo.toml")
        self.metadata = {"packages": [root, rune], "resolve": {"root": "root", "nodes": [
            {"id": "root", "deps": [{"pkg": "rune-path", "dep_kinds": [{"kind": None}]}]},
            {"id": "rune-path", "deps": []},
        ]}}

    def record(self, identity, name, manifest, source=None):
        return {"id": identity, "name": name, "version": "0.2.0", "license": "MIT",
                "authors": ["fixture author"], "source": source,
                "repository": "https://github.com/anomalyco/rune" if name == "rune" else None,
                "manifest_path": str(manifest), "license_file": None}

    def snapshot(self, directory):
        return {str(p.relative_to(directory)): p.read_bytes() for p in directory.rglob("*") if p.is_file()}

    def verify_fixture(self, directory):
        self.assertEqual(directory, self.projection)
        self.verifications += 1
        if self.snapshot(directory) != self.expected_projection:
            raise RuntimeError("Fixture projection failed exact byte inventory verification")
        return copy.deepcopy(self.provenance)

    def generate(self, verifier=None):
        # This layer must never run Cargo, Git, rustc or any other command.
        with patch.object(N, "command", side_effect=AssertionError("unexpected command")):
            N.generate_notices(self.metadata, "fixture-host", self.output,
                               package_root=self.package, repo_root=self.repo,
                               toolchain_root=self.toolchain, toolchain_version="fixture rustc",
                               projection_verifier=verifier or self.verify_fixture)
        return json.loads((self.output / "inventory.json").read_text())

    def test_modified_source_disclosure_keeps_raw_cargo_identity_and_copies_exact_evidence(self):
        report = self.generate()
        self.assertEqual(self.verifications, 1)
        rune = next(p for p in report["packages"] if p["name"] == "rune")
        self.assertIsNone(rune["source"])
        modified = rune["modifiedSource"]
        self.assertTrue(modified["modified"])
        self.assertEqual(modified["origin"], self.provenance["upstream"])
        self.assertEqual(modified["patchSha256"], self.provenance["patchSha256"])
        self.assertEqual(modified["inventorySha256"], self.provenance["inventorySha256"])
        self.assertIn("standalone manifest", modified["description"])
        evidence = {Path(e["file"]).name: e for e in modified["evidence"]}
        for name, original in {
            "rune-focus-request.patch": self.package / "patches/rune-focus-request.patch",
            "rune-focus-provenance.json": self.projection / "rune-focus-provenance.json",
        }.items():
            entry = evidence[name]
            self.assertEqual((self.output / entry["file"]).read_bytes(), original.read_bytes())
            self.assertEqual(entry["sha256"], hashlib.sha256(original.read_bytes()).hexdigest())
        self.assertEqual(modified["provenanceSha256"], evidence["rune-focus-provenance.json"]["sha256"])
        notice_bytes = [(self.output / n["file"]).read_bytes() for n in rune["notices"]]
        self.assertIn((self.crate / "LICENSE").read_bytes(), notice_bytes)
        self.assertEqual((self.output / "fonts/Inter-LICENSE.txt").read_bytes(), b"Inter OFL fixture\n")
        self.assertEqual((self.output / "fonts/IBMPlexMono-LICENSE.txt").read_bytes(), b"Plex OFL fixture\n")
        self.assertIn("Rune is modified", report["sourceAvailability"])
        self.assertIn("rune 0.2.0: MIT (modified source", (self.output / "README.md").read_text())
        self.assertEqual(report["unavailable"], [])

    def test_unmodified_git_rune_keeps_source_and_ancestor_notice_without_projection(self):
        source = "git+https://github.com/anomalyco/rune?rev=781e2b6d87cd5f32d6f4365956fad4baaf24ee50#781e2b6d87cd5f32d6f4365956fad4baaf24ee50"
        git_root = self.repo / "cargo/checkouts/rune/exact"
        git_crate = git_root / "crates/rune"
        git_crate.mkdir(parents=True)
        shutil.copyfile(self.crate / "Cargo.toml", git_crate / "Cargo.toml")
        shutil.copytree(self.crate / "assets", git_crate / "assets")
        (git_root / "LICENSE").write_text("Upstream ancestor MIT fixture\n")
        self.metadata["packages"][1].update(source=source, manifest_path=str(git_crate / "Cargo.toml"))
        shutil.rmtree(self.projection)
        report = self.generate(verifier=lambda _: self.fail("unmodified source must not require a projection"))
        rune = next(p for p in report["packages"] if p["name"] == "rune")
        self.assertEqual(rune["source"], source)
        self.assertNotIn("modifiedSource", rune)
        self.assertIn(b"Upstream ancestor MIT fixture\n", [(self.output / n["file"]).read_bytes() for n in rune["notices"]])
        self.assertNotIn("Rune is modified", report["sourceAvailability"])

    def test_wrong_path_override_is_refused_before_verification(self):
        self.metadata["packages"][1]["manifest_path"] = str(self.repo / "unexpected/rune/Cargo.toml")
        with self.assertRaisesRegex(RuntimeError, "outside.*reviewed"):
            self.generate()
        self.assertEqual(self.verifications, 0)
        self.assertFalse(self.output.exists())

    def test_altered_patch_is_refused_before_verification(self):
        (self.package / "patches/rune-focus-request.patch").write_text("unreviewed patch\n")
        with self.assertRaisesRegex(RuntimeError, "SHA-256"):
            self.generate()
        self.assertEqual(self.verifications, 0)
        self.assertFalse(self.output.exists())

    def test_corrupt_projection_cannot_replace_existing_complete_notices(self):
        self.generate()
        original = self.snapshot(self.output)
        (self.crate / "src/lib.rs").write_text("unreviewed source mutation\n")
        with self.assertRaisesRegex(RuntimeError, "inventory verification"):
            self.generate()
        self.assertEqual(self.snapshot(self.output), original)

    def test_missing_upstream_mit_notice_is_refused_even_if_verifier_does_not_check_it(self):
        (self.crate / "LICENSE").unlink()
        with self.assertRaisesRegex(RuntimeError, "upstream MIT notice"):
            self.generate(verifier=lambda _: self.provenance)
        self.assertFalse(self.output.exists())

    def test_missing_embedded_font_notice_is_refused(self):
        (self.crate / "assets/Inter-LICENSE.txt").unlink()
        with self.assertRaisesRegex(RuntimeError, "Inter font notice"):
            self.generate(verifier=lambda _: self.provenance)
        self.assertFalse(self.output.exists())

    def test_unreviewed_base_in_provenance_is_refused(self):
        self.provenance["upstream"]["commit"] = "0" * 40
        (self.projection / "rune-focus-provenance.json").write_text(json.dumps(self.provenance) + "\n")
        with self.assertRaisesRegex(RuntimeError, "reviewed base and patch"):
            self.generate(verifier=lambda _: self.provenance)
        self.assertFalse(self.output.exists())

    def test_provenance_swapped_after_verification_is_refused(self):
        def verifier(directory):
            result = self.verify_fixture(directory)
            (directory / "rune-focus-provenance.json").write_text('{}\n')
            return result
        with self.assertRaisesRegex(RuntimeError, "changed after"):
            self.generate(verifier=verifier)
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
