"""Render offline production UI fixtures. Serial build/render; no profile or server."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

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
    env = {**os.environ, "AIDEN_ANALYTICS": "0"}
    for theme in fixture["themes"]:
        for scene in ("onboarding", "providers", "chat", "chat-minimum"):
            size = fixture["minimum"] if scene.endswith("minimum") else fixture["viewport"]
            stem = args.output / f"{scene}-{theme}"
            command = [str(binary), "--scene", scene.split("-")[0], "--theme", theme,
                       "--size", f"{size[0]}x{size[1]}", "--scale", str(fixture["scale"]),
                       "--at", str(fixture["settledSeconds"]), "--reduced-motion",
                       "--snap", str(stem.with_suffix(".png")), "--tree", str(stem.with_suffix(".json"))]
            result = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, check=True)
            stem.with_suffix(".log").write_text(result.stdout + result.stderr)
            tree = json.loads(stem.with_suffix(".json").read_text())
            assert tree["accessibility"] and tree["viewport"] == [float(x) for x in size]
            if scene.startswith("chat"):
                rendered = {e.get("text") for e in tree["elements"] if e.get("text")}
                for key in ("prompt", "reply", "draft", "title"):
                    if fixture[key] not in rendered:
                        raise RuntimeError(f"{stem}: fixture {key} did not reach the production view")
    manifest = {
        "fixture": fixture["id"], "head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "platform": "macOS", "scale": fixture["scale"], "motion": "reduced, settled stills only",
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "source_sha256": {str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest() for p in
                          [PACKAGE / "src/ui.rs", PACKAGE / "src/theme.rs", PACKAGE / "examples/ui-parity.rs", Path(__file__).parent / "core.json"]},
        "artifacts": {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(args.output.iterdir()) if p.suffix in (".json", ".png") and p.name != "manifest.json"},
        "limitations": ["No worker or real server", "No motion timing evidence", "No VoiceOver, IME or live account acceptance"],
    }
    (args.output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"Rendered 8 fixtures in {args.output}")
