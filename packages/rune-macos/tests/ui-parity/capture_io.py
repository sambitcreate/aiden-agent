"""Publish immutable capture runs and replace only the small latest pointer."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import tarfile


def publish(stage, output, run_id, metadata, required):
    """A failed validation never edits the previous run or its pointer."""
    stage, output = Path(stage), Path(output)
    hashes = {}
    for relative in required:
        path = stage / relative
        if not path.is_file():
            raise ValueError(f"Incomplete capture: {relative}")
        hashes[relative] = hashlib.sha256(path.read_bytes()).hexdigest()
    receipt = {**metadata, "run_id": run_id, "status": "complete", "artifacts": hashes}
    (stage / "capture-run.json").write_text(json.dumps(receipt, indent=2) + "\n")
    destination = output / "runs" / run_id
    destination.parent.mkdir(parents=True, exist_ok=True)
    # Unique destination; existing completed runs are never rewritten.
    if destination.exists():
        raise ValueError("Capture run already exists")
    stage.rename(destination)
    pointer = output / f".latest-{run_id}.json"
    pointer.write_text(json.dumps({"run_id": run_id, "path": f"runs/{run_id}",
                                  "receipt_sha256": hashlib.sha256((destination / "capture-run.json").read_bytes()).hexdigest()}, indent=2) + "\n")
    os.replace(pointer, output / "latest.json")
    return destination


def publish_reference(stage, output, run_id, reference):
    stage = Path(stage)
    archive = stage / "results.tgz"
    if not archive.is_file():
        raise ValueError("Capture transfer missing; previous latest is not current evidence")
    artifacts = stage / "artifacts"
    artifacts.mkdir()
    with tarfile.open(archive) as source:
        for item in source.getmembers():
            target = (artifacts / item.name).resolve()
            if not target.is_relative_to(artifacts.resolve()) or not (item.isfile() or item.isdir()):
                raise ValueError("Unexpected capture archive member")
        source.extractall(artifacts, filter="data")
    receipt_path = artifacts / "test-results/rune-ui-capture-receipt.json"
    receipt = json.loads(receipt_path.read_text())
    if receipt != {"run_id": run_id, "reference": reference, "status": 0}:
        raise ValueError("Capture run/reference/result receipt mismatch")
    required = ["artifacts/test-results/rune-ui-capture-receipt.json"]
    for theme in ("light", "dark"):
        folder = artifacts / "test-results/rune-ui-reference" / f"reference-Round-0-reference-{theme}"
        for scene in ("onboarding", "providers", "chat", "chat-minimum"):
            size = (680, 560) if scene.endswith("minimum") else (1200, 800)
            image = folder / f"{scene}.png"
            png = image.read_bytes()
            if png[:8] != b"\x89PNG\r\n\x1a\n" or struct.unpack(">II", png[16:24]) != size:
                raise ValueError("Capture PNG dimensions disagree with fixture")
            values = json.loads((folder / f"{scene}.json").read_text())
            if values.get("reference") != reference or values.get("theme") != theme or values.get("viewport") != list(size):
                raise ValueError("Capture metadata disagrees with ref/theme/viewport")
            for suffix in ("png", "json", "aria.txt"):
                required.append(str((folder / f"{scene}.{suffix}").relative_to(stage)))
    metadata = {"kind": "electron-reference", "reference": reference,
                "source_archive_sha256": hashlib.sha256((stage / "source.tgz").read_bytes()).hexdigest(),
                "tools_archive_sha256": hashlib.sha256((stage / "tools.tgz").read_bytes()).hexdigest()}
    return publish(stage, output, run_id, metadata, required)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("stage", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("run_id")
    parser.add_argument("reference")
    args = parser.parse_args()
    print(publish_reference(args.stage, args.output, args.run_id, args.reference))
