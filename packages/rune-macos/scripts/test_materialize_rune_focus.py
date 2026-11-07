"""Behavior tests for immutable source reconstruction, admission and publication."""
from dataclasses import replace
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import tomllib
import unittest
from unittest import mock
import zlib


SPEC = importlib.util.spec_from_file_location("materialize_rune_focus", Path(__file__).with_name("materialize-rune-focus.py"))
M = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = M
SPEC.loader.exec_module(M)

MANIFEST = '''[package]
name = "rune"
version = "0.0.1"
edition.workspace = true
license.workspace = true

[dependencies]
procwatch = { path = "../procwatch", optional = true }
rune-motion = { path = "../rune-motion" }
rune-staging = { path = "../rune-staging" }
rune-taffy = { path = "../rune-taffy" }

[lints]
workspace = true
'''
WORKSPACE = '''[workspace.package]
edition = "2024"
license = "MIT"

[workspace.lints.rust]
unsafe_op_in_unsafe_fn = "deny"

[workspace.lints.clippy]
unwrap_used = "warn"
'''


class MaterializeTests(unittest.TestCase):
    def setUp(self):
        self.parent = Path(tempfile.mkdtemp(prefix="rune-materialize-test-")).resolve()
        self.repo = self.parent / "source"
        self.repo.mkdir()
        files = {
            "Cargo.toml": WORKSPACE.encode(), "Cargo.lock": b"version = 4\n",
            "LICENSE": b"MIT fixture notice\n", "clippy.toml": b"allow-unwrap-in-tests = true\n",
            "crates/rune/Cargo.toml": MANIFEST.encode(),
            "crates/rune/src/lib.rs": b'pub const VALUE: &str = "before";\n',
            "crates/rune/src/builtin_native.metallib": b"immutable binary\x00\xff",
            "crates/rune/assets/IBMPlexMono-Regular.ttf": b"licensed font fixture",
            "crates/rune/assets/IBMPlexMono-LICENSE.txt": b"font fixture license\n",
        }
        files.update({name: ("external fixture " + name).encode() for name in M.EXTERNAL_INPUTS})
        files["themes/opencode/assets/fonts/IBMPlexMono-Regular.ttf"] = files["crates/rune/assets/IBMPlexMono-Regular.ttf"]
        for name, data in files.items():
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        M.git(self.repo, "init", "--quiet", "--template=", "--object-format=sha1")
        M.git(self.repo, "add", "--all")
        self.commit("base")
        base = M.git(self.repo, "rev-parse", "HEAD").decode().strip()
        (self.repo / "crates/rune/src/lib.rs").write_bytes(b'pub const VALUE: &str = "after";\n')
        test = self.repo / "crates/rune/tests/tx_focus.rs"
        test.parent.mkdir()
        test.write_text("#[test] fn focus_fixture() {}\n")
        M.git(self.repo, "add", "-N", "crates/rune/tests/tx_focus.rs")
        patch = (f"Base-commit: {base}\n\n".encode()
                 + M.git(self.repo, "diff", "--binary", "--full-index"))
        self.patch = self.parent / "reviewed.patch"
        self.patch.write_bytes(patch)
        expected = f'''[package]
name = "rune"
version = "0.0.1"
edition = "2024"
license = "MIT"

[dependencies]
procwatch = {{ git = "{M.UPSTREAM}", rev = "{base}", optional = true }}
rune-motion = {{ git = "{M.UPSTREAM}", rev = "{base}" }}
rune-staging = {{ git = "{M.UPSTREAM}", rev = "{base}" }}
rune-taffy = {{ git = "{M.UPSTREAM}", rev = "{base}" }}

[lints.rust]
unsafe_op_in_unsafe_fn = "deny"

[lints.clippy]
unwrap_used = "warn"
'''
        self.recipe = M.Recipe(base, M.digest(patch), M.digest(MANIFEST.encode()),
                               M.digest(expected.encode()), M.digest(files["Cargo.lock"]))
        self.output = self.parent / "output"

    def tearDown(self):
        shutil.rmtree(self.parent)

    def commit(self, message):
        M.git(self.repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
              "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null",
              "commit", "--quiet", "-m", message)

    def run_materializer(self, output=None, recipe=None):
        return M.materialize(self.repo, output or self.output, self.patch, recipe=recipe or self.recipe)

    def verification_recipe(self):
        record = (self.output / M.PROVENANCE).read_bytes()
        return replace(self.recipe, inventory_sha256=json.loads(record)["inventorySha256"],
                       provenance_sha256=hashlib.sha256(record).hexdigest())

    def snapshot(self, directory):
        return {p.relative_to(directory).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                for p in directory.rglob("*") if p.is_file() and not p.is_symlink()}

    def test_projection_uses_git_blobs_and_keeps_runtime_test_and_license_inputs(self):
        # Mutable checkout bytes are deliberately wrong; a directory copy would fail.
        (self.repo / "crates/rune/src/lib.rs").write_text("mutable checkout corruption")
        result = self.run_materializer()
        self.assertFalse(result["reused"])
        self.assertEqual((self.output / "crates/rune/src/lib.rs").read_bytes(), b'pub const VALUE: &str = "after";\n')
        self.assertEqual((self.output / "crates/rune/src/builtin_native.metallib").read_bytes(), b"immutable binary\x00\xff")
        self.assertEqual((self.output / "crates/rune/LICENSE").read_bytes(), b"MIT fixture notice\n")
        self.assertEqual((self.output / "crates/rune/assets/IBMPlexMono-LICENSE.txt").read_bytes(), b"font fixture license\n")
        external = "crates/rune-light/examples/reel/reel.wgsl"
        self.assertEqual((self.output / external).read_text(), "external fixture " + external)
        self.assertFalse((self.output / ".git").exists())
        self.assertFalse((self.output / "Cargo.lock").exists(), "the SDK lock is provenance, not a borrowed application lock")

    def test_manifest_and_per_file_provenance_describe_actual_transformations(self):
        self.run_materializer()
        data = tomllib.loads((self.output / "crates/rune/Cargo.toml").read_text())
        self.assertEqual(data["package"]["edition"], "2024")
        self.assertEqual(data["package"]["license"], "MIT")
        self.assertEqual(data["lints"]["rust"]["unsafe_op_in_unsafe_fn"], "deny")
        self.assertNotIn("workspace", data["lints"])
        self.assertEqual(data["dependencies"]["rune-motion"]["git"], "https://github.com/anomalyco/rune")
        self.assertEqual(data["dependencies"]["rune-motion"]["rev"], self.recipe.base)
        self.assertNotIn("path", data["dependencies"]["rune-motion"])
        provenance = json.loads((self.output / M.PROVENANCE).read_text())
        entries = {entry["path"]: entry for entry in provenance["files"]}
        lib = entries["crates/rune/src/lib.rs"]
        self.assertEqual(lib["baseSha256"], hashlib.sha256(b'pub const VALUE: &str = "before";\n').hexdigest())
        self.assertEqual(lib["transforms"], ["focus-patch"])
        self.assertEqual(entries["crates/rune/Cargo.toml"]["transforms"], ["manifest-v1"])
        self.assertIsNone(entries["crates/rune/tests/tx_focus.rs"]["baseSha256"])
        self.assertEqual(entries["crates/rune/LICENSE"]["sourcePath"], "LICENSE")
        self.assertEqual(provenance["manifestTransform"]["finalSha256"], self.recipe.transformed_manifest_sha256)

    def test_inventory_and_provenance_are_deterministic_and_matching_output_is_not_rewritten(self):
        self.run_materializer()
        other = self.parent / "other"
        self.run_materializer(other)
        self.assertEqual((self.output / M.PROVENANCE).read_bytes(), (other / M.PROVENANCE).read_bytes())
        previous = self.output.stat().st_mtime_ns
        result = self.run_materializer()
        self.assertTrue(result["reused"])
        self.assertEqual(self.output.stat().st_mtime_ns, previous)

    def test_tampered_patch_fails_before_publication(self):
        self.patch.write_bytes(self.patch.read_bytes() + b"tampered\n")
        with self.assertRaisesRegex(M.MaterializeError, "patch hash"):
            self.run_materializer()
        self.assertFalse(self.output.exists())

    def test_patch_base_header_cannot_be_rebound_to_another_commit(self):
        with self.assertRaises(M.MaterializeError):
            self.run_materializer(recipe=replace(self.recipe, base="0" * 40))
        self.assertFalse(self.output.exists())

    def test_source_repository_must_actually_contain_the_pinned_base(self):
        empty = self.parent / "empty-repository"
        empty.mkdir()
        M.git(empty, "init", "--quiet", "--template=")
        with self.assertRaises(M.MaterializeError):
            M.materialize(empty, self.output, self.patch, recipe=self.recipe)
        self.assertFalse(self.output.exists())

    def test_symlink_in_immutable_source_is_rejected_without_following_it(self):
        target = self.parent / "private-fixture"
        target.write_text("must not be read through the source link")
        (self.repo / "crates/rune/unsafe-link").symlink_to(target)
        M.git(self.repo, "add", "crates/rune/unsafe-link")
        self.commit("source symlink")
        base = M.git(self.repo, "rev-parse", "HEAD").decode().strip()
        changed = self.patch.read_bytes().replace(self.recipe.base.encode(), base.encode(), 1)
        self.patch.write_bytes(changed)
        with self.assertRaisesRegex(M.MaterializeError, "symlink"):
            self.run_materializer(recipe=replace(self.recipe, base=base, patch_sha256=M.digest(changed)))
        self.assertFalse(self.output.exists())
        self.assertEqual(target.read_text(), "must not be read through the source link")

    def test_git_transport_is_disabled(self):
        # Even local repository configuration cannot enable a transport. File transport
        # exercises the override without attempting any network connection.
        M.git(self.repo, "config", "protocol.file.allow", "always")
        with self.assertRaisesRegex(M.MaterializeError, "not allowed"):
            M.git(self.repo, "fetch", self.repo.as_uri())

    def test_corrupt_immutable_blob_is_rejected(self):
        oid = M.git(self.repo, "rev-parse", self.recipe.base + ":crates/rune/src/lib.rs").decode().strip()
        blob = self.repo / ".git/objects" / oid[:2] / oid[2:]
        body = b"forged base bytes"
        blob.chmod(0o600)
        blob.write_bytes(zlib.compress(b"blob " + str(len(body)).encode() + b"\0" + body))
        with self.assertRaises(M.MaterializeError):
            self.run_materializer()
        self.assertFalse(self.output.exists())

    def test_nonmatching_output_and_existing_file_are_never_overwritten(self):
        self.output.write_text("person's existing work")
        with self.assertRaises(M.MaterializeError):
            self.run_materializer()
        self.assertEqual(self.output.read_text(), "person's existing work")
        self.output.unlink()
        self.run_materializer()
        sentinel = self.output / "extra.txt"
        sentinel.write_text("preserve")
        with self.assertRaisesRegex(M.MaterializeError, "nonmatching"):
            self.run_materializer()
        self.assertEqual(sentinel.read_text(), "preserve")

    def test_empty_owned_output_can_be_published_atomically(self):
        self.output.mkdir(mode=0o700)
        self.run_materializer()
        self.assertTrue((self.output / M.PROVENANCE).is_file())
        self.assertEqual(list(self.parent.glob(".rune-focus-stage-*")), [])

    def test_symlink_output_and_ancestor_are_rejected(self):
        target = self.parent / "target"
        target.mkdir()
        self.output.symlink_to(target, target_is_directory=True)
        with self.assertRaisesRegex(M.MaterializeError, "symlink"):
            self.run_materializer()
        self.output.unlink()
        ancestor = self.parent / "alias"
        ancestor.symlink_to(target, target_is_directory=True)
        with self.assertRaisesRegex(M.MaterializeError, "symlink"):
            self.run_materializer(ancestor / "child")
        self.assertEqual(list(target.iterdir()), [])

    def test_relative_traversal_and_writable_parent_are_rejected(self):
        for output in [Path("relative"), self.parent / "child/../escape"]:
            with self.assertRaises(M.MaterializeError):
                self.run_materializer(output)
        self.parent.chmod(0o777)
        try:
            with self.assertRaisesRegex(M.MaterializeError, "output parent"):
                self.run_materializer()
        finally:
            self.parent.chmod(0o700)

    def test_owned_parent_inside_an_unsafe_writable_ancestor_is_rejected(self):
        outer = self.parent / "shared"
        outer.mkdir()
        owned = outer / "owned"
        owned.mkdir(mode=0o700)
        outer.chmod(0o777)
        try:
            with self.assertRaisesRegex(M.MaterializeError, "unsafe ancestor"):
                self.run_materializer(owned / "projection")
        finally:
            outer.chmod(0o700)
        self.assertEqual(list(owned.iterdir()), [])

    def test_metadata_source_spelling_cannot_publish_inside_the_original_checkout(self):
        before = self.snapshot(self.repo)
        output = self.repo / "untracked-vendor-output"
        with self.assertRaises(M.MaterializeError):
            M.materialize(self.repo / ".git", output, self.patch, recipe=self.recipe)
        self.assertFalse(output.exists())
        self.assertEqual(self.snapshot(self.repo), before)

    def test_nested_and_bare_source_arguments_are_rejected(self):
        before = self.snapshot(self.repo)
        with self.assertRaises(M.MaterializeError):
            M.materialize(self.repo / "crates", self.output, self.patch, recipe=self.recipe)
        self.assertFalse(self.output.exists())
        self.assertEqual(self.snapshot(self.repo), before)
        bare = self.parent / "bare-repository"
        shutil.copytree(self.repo / ".git", bare)
        M.git(bare, "config", "core.bare", "true")
        bare_before = self.snapshot(bare)
        with self.assertRaises(M.MaterializeError):
            M.materialize(bare, self.output, self.patch, recipe=self.recipe)
        self.assertFalse(self.output.exists())
        self.assertEqual(self.snapshot(bare), bare_before)

    def test_linked_worktree_metadata_and_common_directories_are_protected(self):
        metadata = self.parent / "separate-metadata"
        shutil.move(self.repo / ".git", metadata)
        (self.repo / ".git").write_text(f"gitdir: {metadata}\n")
        linked = self.parent / "linked-checkout"
        M.git(self.repo, "worktree", "add", "--detach", str(linked), self.recipe.base)
        gitdir = Path(M.git(linked, "rev-parse", "--absolute-git-dir").decode().strip())
        original = self.snapshot(self.repo), self.snapshot(metadata), self.snapshot(linked)
        for parent in [metadata, gitdir]:
            with self.subTest(parent=parent):
                output = parent / "untracked-vendor-output"
                with self.assertRaises(M.MaterializeError):
                    M.materialize(linked, output, self.patch, recipe=self.recipe)
                self.assertFalse(output.exists())
                self.assertEqual((self.snapshot(self.repo), self.snapshot(metadata), self.snapshot(linked)), original)

    def test_invalid_preimage_does_not_publish_partial_output(self):
        bad = self.patch.read_bytes().replace(b'-pub const VALUE: &str = "before";', b'-pub const VALUE: &str = "absent";')
        self.patch.write_bytes(bad)
        with self.assertRaises(M.MaterializeError):
            self.run_materializer(recipe=replace(self.recipe, patch_sha256=M.digest(bad)))
        self.assertFalse(self.output.exists())
        self.assertEqual(list(self.parent.glob(".rune-focus-stage-*")), [])

    def test_read_only_verification_needs_no_git_or_source_and_changes_no_files(self):
        self.run_materializer()
        recipe = self.verification_recipe()
        shutil.rmtree(self.repo)
        self.patch.unlink()
        before = {p.relative_to(self.output).as_posix(): p.stat().st_mtime_ns
                  for p in self.output.rglob("*") if p.is_file()}
        with mock.patch.object(M, "git", side_effect=AssertionError("read-only verification called Git")):
            verified = M.verify_projection(self.output, recipe=recipe)
        after = {p.relative_to(self.output).as_posix(): p.stat().st_mtime_ns
                 for p in self.output.rglob("*") if p.is_file()}
        self.assertEqual(before, after)
        self.assertEqual(verified["upstream"]["commit"], recipe.base)
        self.assertEqual(verified["manifestTransform"]["finalSha256"], recipe.transformed_manifest_sha256)

    def test_read_only_verification_rejects_changed_source_bytes_and_modes(self):
        self.run_materializer()
        recipe = self.verification_recipe()
        path = self.output / "crates/rune/src/lib.rs"
        original = path.read_bytes()
        path.write_text("changed source")
        with self.assertRaisesRegex(M.MaterializeError, "hash/size/mode"):
            M.verify_projection(self.output, recipe=recipe)
        path.write_bytes(original)
        path.chmod(0o600)
        with self.assertRaisesRegex(M.MaterializeError, "hash/size/mode"):
            M.verify_projection(self.output, recipe=recipe)

    def test_forged_provenance_cannot_bless_a_changed_source_file(self):
        self.run_materializer()
        recipe = self.verification_recipe()
        path = self.output / "crates/rune/src/lib.rs"
        path.write_bytes(b"forged source")
        record = self.output / M.PROVENANCE
        data = json.loads(record.read_text())
        for entry in data["files"]:
            if entry["path"] == "crates/rune/src/lib.rs":
                entry["sha256"] = hashlib.sha256(b"forged source").hexdigest()
                entry["bytes"] = len(b"forged source")
        data["inventorySha256"] = hashlib.sha256("".join(
            f"{entry['sha256']}  {entry['path']}\n" for entry in data["files"]).encode()).hexdigest()
        record.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")
        with self.assertRaisesRegex(M.MaterializeError, "canonical provenance"):
            M.verify_projection(self.output, recipe=recipe)

    def test_read_only_verification_rejects_extra_paths_empty_directories_and_links(self):
        self.run_materializer()
        recipe = self.verification_recipe()
        extra = self.output / "extra"
        extra.write_text("not part of the projection")
        with self.assertRaisesRegex(M.MaterializeError, "path inventory"):
            M.verify_projection(self.output, recipe=recipe)
        extra.unlink()
        extra.mkdir()
        with self.assertRaisesRegex(M.MaterializeError, "empty output directory"):
            M.verify_projection(self.output, recipe=recipe)
        extra.rmdir()
        extra.symlink_to(self.patch)
        with self.assertRaisesRegex(M.MaterializeError, "symlink"):
            M.verify_projection(self.output, recipe=recipe)

    def test_read_only_verification_requires_independent_recipe_pins(self):
        self.run_materializer()
        with self.assertRaisesRegex(M.MaterializeError, "requires pinned"):
            M.verify_projection(self.output, recipe=self.recipe)


if __name__ == "__main__":
    unittest.main()
