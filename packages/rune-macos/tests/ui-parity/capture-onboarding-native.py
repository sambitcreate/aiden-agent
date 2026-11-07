"""Capture production onboarding presentation with offline, synthetic host snapshots."""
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
STATES = ["profile", "profile-filled", "profile-saving", "profile-error", "loading", "provider", "provider-error", "auth", "tour", "tour-skipped"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=PACKAGE / "target/debug/examples/ui-parity")
    parser.add_argument("--output", type=Path, default=PACKAGE / "dist/ui-onboarding/native")
    parser.add_argument("--include-minimum", action="store_true", help="Also capture680x560 profile/provider/tour usability states, with no reference score")
    args = parser.parse_args()
    binary, output = args.binary.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    run_id = uuid.uuid4().hex
    stage = Path(tempfile.mkdtemp(prefix=f".stage-{run_id}-", dir=output))
    required = []
    env = {**os.environ, "AIDEN_ANALYTICS": "0", "DO_NOT_TRACK": "1"}
    for theme in ("light", "dark"):
        for width, height in ([(1200, 800), (720, 560)] + ([(680, 560)] if args.include_minimum else [])):
            for state in (STATES if width != 680 else ["profile", "provider", "tour"]):
                stem = stage / f"{state}-{width}-{theme}"
                script = stem.with_suffix(".script.json")
                script.write_text(json.dumps([{"t": 0.1, "type": "move", "x": width - 8, "y": height / 2}]))
                command = [str(binary), "--scene", f"onboarding-{state}", "--theme", theme, "--size", f"{width}x{height}", "--scale", "1", "--at", "1", "--reduced-motion", "--script", str(script), "--snap", str(stem.with_suffix(".png")), "--tree", str(stem.with_suffix(".json"))]
                result = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, timeout=60)
                stem.with_suffix(".log.txt").write_text(result.stdout + result.stderr)
                if result.returncode:
                    raise RuntimeError(f"Failed capture {stem.name}; see retained stage {stage}")
                tree = json.loads(stem.with_suffix(".json").read_text())
                assert tree["viewport"] == [width, height] and tree["accessibility"]
                assert any(item.get("key") == "onboarding-window" for item in tree["elements"])
                if state != "auth":
                    forward = next(item for item in tree["elements"] if item.get("key") == "onboarding-next")
                    x,y,w,h = forward["rect"]
                    assert 0 <= x and x+w <= width and 0 <= y and y+h <= height, (stem.name,forward["rect"])
                required.extend(stem.with_suffix(ext).name for ext in (".png", ".json", ".script.json", ".log.txt"))
                print(stem.name, flush=True)
    metadata = {"kind": "onboarding-native", "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "states": STATES, "themes": ["light", "dark"], "viewports": [[1200, 800], [720, 560]], "limitations": "Offline authoritative snapshot fixtures; no daemon, live auth, persistence, IME, VoiceOver or normal motion acceptance"}
    if args.include_minimum:
        metadata["usability_only"] = {"viewport": [680,560], "states": ["profile","provider","tour"], "reference": None}
    print(publish(stage, output, run_id, metadata, required))


if __name__ == "__main__":
    main()
