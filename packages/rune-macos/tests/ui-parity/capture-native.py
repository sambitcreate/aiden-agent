"""Render offline UI into immutable runs. latest.json changes only after complete validation."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import uuid

from capture_io import publish

ROOT = Path(__file__).resolve().parents[4]
PACKAGE = ROOT / "packages/rune-macos"

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, default=PACKAGE / "dist/ui-parity/native")
    args = parser.parse_args()
    subprocess.run(["cargo", "build", "--manifest-path", str(PACKAGE / "Cargo.toml"),
                    "--locked", "--example", "ui-parity"], cwd=ROOT, check=True)
    binary = PACKAGE / "target/debug/examples/ui-parity"
    fixture = json.loads((Path(__file__).parent / "core.json").read_text())
    args.output.mkdir(parents=True, exist_ok=True)
    run_id = uuid.uuid4().hex
    stage = Path(tempfile.mkdtemp(prefix=f".stage-{run_id}-", dir=args.output))
    env = {**os.environ, "AIDEN_ANALYTICS": "0"}
    try:
        required = []
        for theme in fixture["themes"]:
            for scene in ("onboarding", "providers", "chat", "chat-minimum"):
                size = fixture["minimum"] if scene.endswith("minimum") else fixture["viewport"]
                stem = stage / f"{scene}-{theme}"
                pointer = stem.with_suffix(".pointer.json")
                pointer.write_text(json.dumps([{"t": 0, "type": "move", "x": size[0] - 8, "y": size[1] / 2}]))
                command = [str(binary), "--scene", scene.split("-")[0], "--theme", theme,
                           "--size", f"{size[0]}x{size[1]}", "--scale", str(fixture["scale"]),
                           "--at", str(fixture["settledSeconds"]), "--reduced-motion", "--script", str(pointer),
                           "--snap", str(stem.with_suffix(".png")), "--tree", str(stem.with_suffix(".json"))]
                result = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, check=True)
                stem.with_suffix(".log").write_text(result.stdout + result.stderr)
                tree = json.loads(stem.with_suffix(".json").read_text())
                if not tree["accessibility"] or tree["viewport"] != [float(x) for x in size]:
                    raise ValueError(f"{stem}: tree/viewport mismatch")
                if scene.startswith("chat"):
                    rendered = {e.get("text") for e in tree["elements"] if e.get("text")}
                    for key in ("prompt", "reply", "draft", "title"):
                        if fixture[key] not in rendered:
                            raise ValueError(f"{stem}: fixture {key} did not reach the production view")
                required.extend([stem.with_suffix(".png").name, stem.with_suffix(".json").name, pointer.name])
        manifest = {
            "fixture": fixture["id"], "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
            "platform": "macOS", "scale": fixture["scale"], "motion": "reduced, settled stills only",
            "pointer": "rest, [viewport width - 8, viewport height / 2], scripted before settle",
            "capture_source_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
            "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "source_sha256": {str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest() for p in
                              [PACKAGE / "src/ui.rs", PACKAGE / "src/theme.rs", PACKAGE / "examples/ui-parity.rs", Path(__file__).parent / "core.json"]},
            "artifacts": {name: hashlib.sha256((stage / name).read_bytes()).hexdigest() for name in required},
            "limitations": ["No worker or real server", "No motion timing evidence", "No VoiceOver, IME or live account acceptance"],
        }
        (stage / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        destination = publish(stage, args.output, run_id, {"kind": "native", "fixture": fixture["id"]}, required + ["manifest.json"])
        print(f"Rendered 8 fixtures in {destination}; current pointer: {args.output / 'latest.json'}")
    except Exception:
        print(f"Capture failed; diagnostics: {stage}. Previous latest.json, if any, remains an earlier run.")
        raise
