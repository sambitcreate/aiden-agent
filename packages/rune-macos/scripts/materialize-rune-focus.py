#!/usr/bin/env python3
"""Reconstruct the reviewed Rune source projection from local immutable Git objects."""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import tempfile
import tomllib


UPSTREAM = "https://github.com/anomalyco/rune"
BASE = "781e2b6d87cd5f32d6f4365956fad4baaf24ee50"
PATCH_SHA256 = "a32fa514fd9ae3fb2a297efe1a8d6cef6a368ca6d3e233776c92496c359cf890"
CRATE = "crates/rune"
PROVENANCE = "rune-focus-provenance.json"
TEST_FONT = "themes/opencode/assets/fonts/IBMPlexMono-Regular.ttf"
SIBLINGS = ("procwatch", "rune-motion", "rune-staging", "rune-taffy")
EXTERNAL_INPUTS = tuple(sorted([
    *[f"crates/rune-fx/src/shaders/{name}.wgsl" for name in
      ("common", "glow", "pulse", "electric", "fire", "distort", "motion", "extras", "fill", "mip", "blur", "firesim")],
    "crates/rune-fx/examples/gallery/ui.wgsl",
    "crates/rune-fx/examples/gallery/resolve.wgsl",
    *[f"crates/rune-light/src/shaders/{name}.wgsl" for name in
      ("common", "gi", "glass", "gbuffer", "field", "shadow", "composite")],
    "crates/rune-light/examples/reel/reel.wgsl",
    TEST_FONT,
]))


class MaterializeError(RuntimeError):
    pass


@dataclass(frozen=True)
class Recipe:
    base: str
    patch_sha256: str
    original_manifest_sha256: str
    transformed_manifest_sha256: str
    sdk_lock_sha256: str
    isolate_workspace: bool = False
    inventory_sha256: str | None = None
    provenance_sha256: str | None = None


RECIPE = Recipe(
    BASE, PATCH_SHA256,
    "6a971de3117eef21c0cd8e06e8c6cd5c2cf24d2c8d3c3dd30f515f2b0ca7c00a",
    "c26cae5dff3cd72b04a8ca340d4e8a2744bc7ab6426a053b6f32dc25dfc5ee1b",
    "36be4587067bf06dcd01fcc117668dcf89e960d9c18f4f4247635cd4835994ea",
    inventory_sha256="3fde6cddadfe4a377be9adf9ec282a1f4680878fcd261a015b4e9ebb998d8266",
    provenance_sha256="4e991a5d81dfe4c8a3c6a414d3daef5bd51441a0d64c723e49745171a5da80ac",
)


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def git(directory: Path, *args: str, data: bytes | None = None) -> bytes:
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["GIT_NO_LAZY_FETCH"] = "1"
    env["GIT_ALLOW_PROTOCOL"] = ""
    env["GIT_CONFIG_NOSYSTEM"] = "1"
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    result = subprocess.run(
        ["git", "--no-optional-locks", "-c", "protocol.allow=never",
         "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null",
         "-C", str(directory), *args],
        input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env,
    )
    if result.returncode:
        raise MaterializeError(f"git {args[0]} failed: {result.stderr.decode(errors='replace').strip()}")
    return result.stdout


def safe_relative(name: str) -> None:
    parts = name.split("/")
    if (not name or name.startswith("/") or "\\" in name
            or any(p in ("", ".", "..", ".git") or ":" in p for p in parts)
            or any(ord(c) < 32 or ord(c) == 127 for c in name)):
        raise MaterializeError(f"unsafe source path: {name!r}")


def safe_ancestors(path: Path) -> None:
    for ancestor in (path, *path.parents):
        info = ancestor.lstat()
        sticky_system_temp = info.st_uid == 0 and info.st_mode & stat.S_ISVTX
        if (not stat.S_ISDIR(info.st_mode) or info.st_uid not in (0, os.geteuid())
                or (info.st_mode & 0o022 and not sticky_system_temp)):
            raise MaterializeError(f"unsafe ancestor directory: {ancestor}")


def source_checkout(source: Path) -> tuple[Path, tuple[Path, Path]]:
    """Accept only the canonical working root, then protect its actual Git stores too."""
    canonical = source.resolve(strict=True)
    if not source.is_absolute() or source != canonical:
        raise MaterializeError("source-git must be the canonical working checkout root")
    try:
        bare = git(canonical, "rev-parse", "--is-bare-repository").decode().strip()
        worktree = Path(git(canonical, "rev-parse", "--show-toplevel").decode().removesuffix("\n")).resolve(strict=True)
    except MaterializeError as error:
        raise MaterializeError("source-git must be the canonical working checkout root, not Git metadata or a bare repository") from error
    if bare != "false" or worktree != canonical:
        raise MaterializeError("source-git must be the canonical working checkout root, not a nested directory")
    metadata = Path(git(canonical, "rev-parse", "--absolute-git-dir").decode().removesuffix("\n")).resolve(strict=True)
    common = Path(git(canonical, "rev-parse", "--path-format=absolute", "--git-common-dir").decode().removesuffix("\n")).resolve(strict=True)
    return canonical, (metadata, common)


def immutable_files(source: Path, recipe: Recipe) -> tuple[dict, dict]:
    commit = git(source, "rev-parse", "--verify", recipe.base + "^{commit}").decode().strip()
    if commit != recipe.base:
        raise MaterializeError("base must name the exact immutable commit")
    tree = {}
    for row in git(source, "ls-tree", "-rz", recipe.base).split(b"\0"):
        if not row:
            continue
        header, raw_path = row.split(b"\t", 1)
        mode, kind, oid = header.decode().split()
        path = raw_path.decode("utf-8")
        tree[path] = (mode, kind, oid)
    required = {"Cargo.toml", "Cargo.lock", "LICENSE", "clippy.toml", *EXTERNAL_INPUTS}
    selected = {p for p in tree if p.startswith(CRATE + "/")} | required
    missing = selected - tree.keys()
    if missing:
        raise MaterializeError("base is missing required inputs: " + ", ".join(sorted(missing)))
    for path in selected:
        safe_relative(path)
        if tree[path][0] not in ("100644", "100755") or tree[path][1] != "blob":
            raise MaterializeError(f"non-regular or symlink input: {path}")
    oids = sorted({tree[p][2] for p in selected})
    batch = git(source, "cat-file", "--batch", data=("\n".join(oids) + "\n").encode())
    blobs, at = {}, 0
    for oid in oids:
        end = batch.index(b"\n", at)
        got, kind, size = batch[at:end].decode().split()
        size = int(size)
        content = batch[end + 1:end + 1 + size]
        if (got != oid or kind != "blob" or len(content) != size
                or batch[end + 1 + size:end + 2 + size] != b"\n"
                or hashlib.sha1(b"blob " + str(size).encode() + b"\0" + content).hexdigest() != oid):
            raise MaterializeError("Git blob content does not match its immutable object ID")
        blobs[oid] = content
        at = end + size + 2
    if at != len(batch):
        raise MaterializeError("unexpected Git batch data")
    inputs = {p: {"data": blobs[tree[p][2]], "gitBlob": tree[p][2],
                  "mode": int(tree[p][0], 8) & 0o777} for p in selected}
    if digest(inputs[CRATE + "/Cargo.toml"]["data"]) != recipe.original_manifest_sha256:
        raise MaterializeError("original manifest hash mismatch")
    if digest(inputs["Cargo.lock"]["data"]) != recipe.sdk_lock_sha256:
        raise MaterializeError("original SDK lock hash mismatch")
    if inputs[TEST_FONT]["data"] != inputs[CRATE + "/assets/IBMPlexMono-Regular.ttf"]["data"]:
        raise MaterializeError("external Plex test font differs from the already licensed crate font")
    payload = {p: value for p, value in inputs.items()
               if p.startswith(CRATE + "/") or p in EXTERNAL_INPUTS}
    payload[CRATE + "/LICENSE"] = inputs["LICENSE"] | {"sourcePath": "LICENSE"}
    payload[CRATE + "/clippy.toml"] = inputs["clippy.toml"] | {"sourcePath": "clippy.toml"}
    return payload, inputs


def transform_manifest(original: bytes, workspace: bytes, recipe: Recipe) -> bytes:
    text = original.decode("utf-8")
    for old, new in (("edition.workspace = true", 'edition = "2024"'),
                     ("license.workspace = true", 'license = "MIT"')):
        if text.count(old) != 1:
            raise MaterializeError("unexpected workspace metadata declaration")
        text = text.replace(old, new)
    for name in SIBLINGS:
        old = f'path = "../{name}"'
        if text.count(old) != 1:
            raise MaterializeError("unexpected sibling dependency declaration")
        text = text.replace(old, f'git = "{UPSTREAM}", rev = "{recipe.base}"')
    root = workspace.decode("utf-8")
    lints = root[root.index("[workspace.lints.rust]"):]
    lints = lints.replace("[workspace.lints.rust]", "[lints.rust]")
    lints = lints.replace("[workspace.lints.clippy]", "[lints.clippy]")
    if text.count("[lints]\nworkspace = true\n") != 1:
        raise MaterializeError("unexpected inherited lints declaration")
    text = text.replace("[lints]\nworkspace = true\n", lints)
    if recipe.isolate_workspace:
        text += "\n[workspace]\n"
    result = text.encode()
    tomllib.loads(text)
    if digest(result) != recipe.transformed_manifest_sha256:
        raise MaterializeError("transformed manifest hash mismatch")
    return result


def regular_files(directory: Path, *, ignore_git: bool = False) -> dict[str, Path]:
    found, directories = {}, set()
    for current, dirs, names in os.walk(directory, followlinks=False):
        if ignore_git and Path(current) == directory:
            dirs[:] = [d for d in dirs if d != ".git"]
        for name in [*dirs, *names]:
            path = Path(current) / name
            info = path.lstat()
            rel = path.relative_to(directory).as_posix()
            safe_relative(rel)
            if stat.S_ISLNK(info.st_mode) or not (stat.S_ISDIR(info.st_mode) or stat.S_ISREG(info.st_mode)):
                raise MaterializeError(f"symlink or special output entry: {path}")
            if info.st_uid != os.geteuid():
                raise MaterializeError(f"output entry is not owned by this user: {path}")
            if stat.S_ISDIR(info.st_mode):
                if info.st_mode & 0o022:
                    raise MaterializeError(f"writable-by-others output directory: {path}")
                directories.add(rel)
        for name in names:
            path = Path(current) / name
            rel = path.relative_to(directory).as_posix()
            safe_relative(rel)
            found[rel] = path
    wanted = {p.as_posix() for name in found for p in PurePosixPath(name).parents if p.as_posix() != "."}
    if directories != wanted:
        raise MaterializeError("unexpected empty output directory")
    return found


def verify_projection(output: Path, *, recipe: Recipe = RECIPE) -> dict:
    """Read and verify the fixed projection without Git, network access or any writes.

    Both the canonical provenance and payload inventory must have independent recipe pins.
    The returned value is the validated provenance, not a mutable filesystem summary.
    """
    output = Path(output)
    if not recipe.inventory_sha256 or not recipe.provenance_sha256:
        raise MaterializeError("read-only verification requires pinned inventory and provenance hashes")
    if not output.is_absolute() or ".." in output.parts:
        raise MaterializeError("projection must be an absolute path without traversal")
    for ancestor in [*reversed(output.parents), output]:
        if ancestor.is_symlink():
            raise MaterializeError(f"symlink projection path: {ancestor}")
    info = output.stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o022:
        raise MaterializeError("projection must be an owned directory without group/other write access")
    safe_ancestors(output)
    actual = regular_files(output)
    if PROVENANCE not in actual:
        raise MaterializeError("projection provenance is missing")
    if stat.S_IMODE(actual[PROVENANCE].stat().st_mode) != 0o644:
        raise MaterializeError("projection provenance mode mismatch")
    record = actual[PROVENANCE].read_bytes()
    if digest(record) != recipe.provenance_sha256:
        raise MaterializeError("canonical provenance hash mismatch")
    provenance = json.loads(record)
    if (provenance.get("formatVersion") != 1
            or provenance.get("upstream") != {"repository": UPSTREAM, "commit": recipe.base}
            or provenance.get("patchSha256") != recipe.patch_sha256
            or provenance.get("sdkLockSha256") != recipe.sdk_lock_sha256
            or provenance.get("manifestTransform", {}).get("originalSha256") != recipe.original_manifest_sha256
            or provenance.get("manifestTransform", {}).get("finalSha256") != recipe.transformed_manifest_sha256
            or provenance.get("manifestTransform", {}).get("isolatedWorkspace") != recipe.isolate_workspace
            or provenance.get("inventorySha256") != recipe.inventory_sha256):
        raise MaterializeError("provenance does not match the fixed recipe")
    entries = provenance["files"]
    names = [entry["path"] for entry in entries]
    if len(names) != len(set(names)) or set(actual) != {*names, PROVENANCE}:
        raise MaterializeError("projection path inventory mismatch")
    sums, total = [], 0
    for entry in entries:
        path = entry["path"]
        safe_relative(path)
        data = actual[path].read_bytes()
        sha = digest(data)
        if (sha != entry["sha256"] or len(data) != entry["bytes"]
                or stat.S_IMODE(actual[path].stat().st_mode) != entry["mode"]):
            raise MaterializeError(f"projection file hash/size/mode mismatch: {path}")
        sums.append(f"{sha}  {path}\n")
        total += len(data)
    if (digest("".join(sums).encode()) != recipe.inventory_sha256
            or provenance["payloadFiles"] != len(entries) or provenance["payloadBytes"] != total
            or digest(actual[CRATE + "/Cargo.toml"].read_bytes()) != recipe.transformed_manifest_sha256):
        raise MaterializeError("projection inventory or manifest mismatch")
    return provenance


def output_parent(output: Path, source: Path, git_directories: tuple[Path, Path]) -> Path:
    if not output.is_absolute() or any(p == ".." for p in output.parts) or output == Path("/"):
        raise MaterializeError("output must be an absolute path without traversal")
    if ".git" in output.parts:
        raise MaterializeError("output cannot be inside Git metadata")
    for ancestor in [*reversed(output.parents), output]:
        if ancestor.is_symlink():
            raise MaterializeError(f"symlink output path: {ancestor}")
    parent = output.parent
    info = parent.stat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o022:
        raise MaterializeError("output parent must be an existing owned directory without group/other write access")
    safe_ancestors(parent)
    cargo_home = Path(os.environ.get("CARGO_HOME", str(Path.home() / ".cargo"))).resolve()
    if any(output.is_relative_to(p) for p in (source, *git_directories, cargo_home)):
        raise MaterializeError("output cannot be inside the source checkout, Git metadata/common directories or Cargo cache")
    if output.exists():
        info = output.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid() or info.st_mode & 0o022:
            raise MaterializeError("existing output must be an owned directory without group/other write access")
    return parent


def materialize(source_git: Path, output: Path, patch: Path, *, recipe: Recipe = RECIPE) -> dict:
    source_git, output, patch = Path(source_git), Path(output), Path(patch)
    source_git, git_directories = source_checkout(source_git)
    parent = output_parent(output, source_git, git_directories)
    if patch.is_symlink() or not patch.is_file():
        raise MaterializeError("patch must be a regular file")
    patch_data = patch.read_bytes()
    if digest(patch_data) != recipe.patch_sha256:
        raise MaterializeError("reviewed patch hash mismatch")
    base_header = b"Base-commit: " + recipe.base.encode() + b"\n"
    if base_header not in patch_data:
        raise MaterializeError("patch base header mismatch")
    payload, inputs = immutable_files(source_git, recipe)
    stage = Path(tempfile.mkdtemp(prefix=".rune-focus-stage-", dir=parent))
    published = False
    try:
        for path, entry in payload.items():
            target = stage / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(entry["data"])
            target.chmod(entry["mode"])
        git(stage, "init", "--quiet", "--template=")
        git(stage, "add", "-f", "--all")
        git(stage, "apply", "--index", "--check", "-", data=patch_data)
        git(stage, "apply", "--index", "-", data=patch_data)
        patched = regular_files(stage, ignore_git=True)
        for path in patched:
            if path not in payload and not path.startswith(CRATE + "/"):
                raise MaterializeError("patch added a file outside the Rune crate")
        if payload.keys() - patched.keys():
            raise MaterializeError("patch removed an upstream projection input")
        manifest = stage / CRATE / "Cargo.toml"
        manifest.write_bytes(transform_manifest(manifest.read_bytes(), inputs["Cargo.toml"]["data"], recipe))
        files = []
        for path, file in sorted(patched.items()):
            data = file.read_bytes()
            entry = payload.get(path)
            changes = []
            if entry is None or data != entry["data"]:
                changes.append("focus-patch" if path != CRATE + "/Cargo.toml" else "manifest-v1")
            if entry and entry.get("sourcePath", path) != path:
                changes.append("relocate")
            files.append({"path": path, "sourcePath": entry.get("sourcePath", path) if entry else None,
                          "upstreamGitBlob": entry["gitBlob"] if entry else None,
                          "baseSha256": digest(entry["data"]) if entry else None,
                          "transforms": changes, "sha256": digest(data), "bytes": len(data),
                          "mode": stat.S_IMODE(file.stat().st_mode)})
        sums = "".join(f"{f['sha256']}  {f['path']}\n" for f in files).encode()
        provenance = {"formatVersion": 1, "upstream": {"repository": UPSTREAM, "commit": recipe.base},
                      "patchSha256": recipe.patch_sha256, "sdkLockSha256": recipe.sdk_lock_sha256,
                      "manifestTransform": {"version": 1, "originalSha256": recipe.original_manifest_sha256,
                                            "finalSha256": recipe.transformed_manifest_sha256,
                                            "isolatedWorkspace": recipe.isolate_workspace,
                                            "workspaceInputSha256": digest(inputs["Cargo.toml"]["data"])},
                      "inventorySha256": digest(sums), "payloadFiles": len(files),
                      "payloadBytes": sum(f["bytes"] for f in files), "files": files,
                      "provenanceExcludedFromInventory": True}
        record = (json.dumps(provenance, indent=2, sort_keys=True) + "\n").encode()
        if recipe.inventory_sha256 and provenance["inventorySha256"] != recipe.inventory_sha256:
            raise MaterializeError("materialized inventory does not match the reviewed recipe")
        if recipe.provenance_sha256 and digest(record) != recipe.provenance_sha256:
            raise MaterializeError("materialized provenance does not match the reviewed recipe")
        (stage / PROVENANCE).write_bytes(record)
        (stage / PROVENANCE).chmod(0o644)
        shutil.rmtree(stage / ".git")
        expected = regular_files(stage)
        for path in expected.values():
            os.utime(path, (0, 0), follow_symlinks=False)
        if output.exists() and any(output.iterdir()):
            actual = regular_files(output)
            if (actual.keys() != expected.keys()
                    or any(actual[p].read_bytes() != expected[p].read_bytes()
                           or stat.S_IMODE(actual[p].stat().st_mode) != stat.S_IMODE(expected[p].stat().st_mode)
                           for p in expected)):
                raise MaterializeError("existing output is nonmatching; refusing to overwrite")
            return {"output": str(output), "reused": True, "inventorySha256": provenance["inventorySha256"],
                    "payloadFiles": len(files), "payloadBytes": provenance["payloadBytes"]}
        # Same-parent directory rename publishes all source/provenance together. A nonempty
        # destination or file/symlink appearing here cannot be replaced by a directory rename.
        output_parent(output, source_git, git_directories)
        fd = os.open(parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            os.rename(stage.name, output.name, src_dir_fd=fd, dst_dir_fd=fd)
        finally:
            os.close(fd)
        published = True
        return {"output": str(output), "reused": False, "inventorySha256": provenance["inventorySha256"],
                "payloadFiles": len(files), "payloadBytes": provenance["payloadBytes"]}
    finally:
        if not published:
            shutil.rmtree(stage)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-git", type=Path, help="canonical working checkout root with fixed base objects; no .git, bare or nested paths")
    parser.add_argument("--output", required=True, type=Path, help="new/empty owned absolute destination")
    parser.add_argument("--verify-only", action="store_true", help="verify existing output without Git or writes")
    parser.add_argument("--patch", type=Path, default=Path(__file__).resolve().parents[1] / "patches/rune-focus-request.patch")
    args = parser.parse_args()
    try:
        if args.verify_only:
            verified = verify_projection(args.output)
            print(json.dumps({"verified": True, "inventorySha256": verified["inventorySha256"],
                              "payloadFiles": verified["payloadFiles"], "payloadBytes": verified["payloadBytes"]}, sort_keys=True))
        else:
            if args.source_git is None:
                parser.error("--source-git is required unless --verify-only is used")
            print(json.dumps(materialize(args.source_git, args.output, args.patch), sort_keys=True))
    except (MaterializeError, OSError, ValueError, KeyError) as error:
        parser.exit(1, f"materialize-rune-focus: {error}\n")


if __name__ == "__main__":
    main()
