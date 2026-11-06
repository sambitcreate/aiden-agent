#!/usr/bin/env python3
"""Provision the pinned Node runtime at build time. Never called by the app."""
import hashlib
import json
import os
import pathlib
import platform
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[1]
VERSION = "22.23.4"
ARCHIVE = f"node-v{VERSION}-darwin-arm64.tar.xz"
URL = f"https://nodejs.org/dist/v{VERSION}/{ARCHIVE}"
ARCHIVE_SHA256 = "037650d0839f457747396f052073fb48333d31bf5abd3c98b74da20d89ebb1ad"
NODE_SHA256 = "2cc28a1880d0774616959f2210ee739bffa6ac695c887e8988a496a21271f6c0"
LICENSE_SHA256 = "c738ae413cf561f174e34f6961f8ca458aae2369a73640dda6234c629b98bcc4"


def sha(file):
    return hashlib.file_digest(file.open("rb"), "sha256").hexdigest()


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        raise RuntimeError("The pinned Node download redirected; update its reviewed pin.")


def main():
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise SystemExit("Standalone packaging currently supports macOS arm64 only.")
    cache = ROOT / "dist/runtime"
    cache.mkdir(parents=True, exist_ok=True)
    archive = cache / ARCHIVE
    if not archive.exists() or sha(archive) != ARCHIVE_SHA256:
        with tempfile.NamedTemporaryFile(prefix=".node-download-", dir=cache, delete=False) as target:
            temporary = pathlib.Path(target.name)
            try:
                with urllib.request.build_opener(NoRedirect()).open(URL, timeout=60) as response:
                    total = 0
                    while chunk := response.read(1024 * 1024):
                        total += len(chunk)
                        if total > 80 * 1024 * 1024:
                            raise RuntimeError("The pinned Node archive exceeded its size bound.")
                        target.write(chunk)
                target.flush()
                if sha(temporary) != ARCHIVE_SHA256:
                    raise RuntimeError("Pinned Node archive SHA-256 mismatch.")
                temporary.replace(archive)
            finally:
                temporary.unlink(missing_ok=True)
    output = cache / f"node-v{VERSION}-darwin-arm64"
    output.mkdir(exist_ok=True)
    prefix = f"node-v{VERSION}-darwin-arm64"
    with tarfile.open(archive, "r:xz") as tar:
        for member, name, expected in [(f"{prefix}/bin/node", "node", NODE_SHA256), (f"{prefix}/LICENSE", "LICENSE", LICENSE_SHA256)]:
            info = tar.getmember(member)
            if not info.isfile() or info.size > 130 * 1024 * 1024:
                raise RuntimeError("The pinned runtime has an unexpected archive member.")
            destination = output / name
            with tar.extractfile(info) as source, destination.open("wb") as target:
                shutil.copyfileobj(source, target)
            if sha(destination) != expected:
                raise RuntimeError("Pinned Node archive member SHA-256 mismatch.")
    os.chmod(output / "node", 0o755)
    env = dict(os.environ)
    for name in ("NODE_OPTIONS", "NODE_PATH"):
        env.pop(name, None)
    actual = subprocess.check_output([output / "node", "--version"], env=env, text=True).strip()
    if actual != "v" + VERSION:
        raise RuntimeError("Bundled Node version did not match its pin.")
    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", str(output / "node")], check=True)
    (output / "provenance.json").write_text(json.dumps({"version": VERSION, "target": "darwin-arm64", "url": URL,
        "archiveSha256": ARCHIVE_SHA256, "nodeSha256": NODE_SHA256, "licenseSha256": LICENSE_SHA256}, indent=2) + "\n")
    print(output)


if __name__ == "__main__":
    main()
