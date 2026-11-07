"""Offline authoritative-recap fixtures. Uses a prebuilt example and atomic run publication."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import uuid
from capture_io import publish

ROOT = Path(__file__).resolve().parents[4]
PACKAGE = ROOT / "packages/rune-macos"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=PACKAGE / "target/debug/examples/ui-parity")
    parser.add_argument("--output", type=Path, default=PACKAGE / "dist/ui-question-recap/native")
    args = parser.parse_args()
    binary, output = args.binary.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    run_id = uuid.uuid4().hex
    stage = Path(tempfile.mkdtemp(prefix=f".stage-{run_id}-", dir=output))
    names = []
    for theme in ["light", "dark"]:
        for width, height in [(1200, 800), (680, 560)]:
            for outcome in ["answered", "dismissed", "expired", "long"]:
                stem = stage / f"{outcome}-{width}-{theme}"
                script = stem.with_suffix(".script.json")
                script.write_text(json.dumps([{"t": 0.1, "type": "move", "x": width - 8, "y": height / 2}]) + "\n")
                result = subprocess.run([str(binary), "--scene", f"recap-{outcome}", "--theme", theme,
                    "--size", f"{width}x{height}", "--scale", "1", "--at", "1", "--reduced-motion",
                    "--script", str(script), "--snap", str(stem.with_suffix(".png")),
                    "--tree", str(stem.with_suffix(".json"))], cwd=ROOT,
                    env={**os.environ, "AIDEN_ANALYTICS": "0", "DO_NOT_TRACK": "1"},
                    capture_output=True, text=True, timeout=60, check=True)
                stem.with_suffix(".log.txt").write_text(result.stdout + result.stderr)
                tree = json.loads(stem.with_suffix(".json").read_text())
                assert tree["viewport"] == [width, height] and tree["accessibility"]
                assert struct.unpack(">II", stem.with_suffix(".png").read_bytes()[16:24]) == (width, height)
                elements = tree["elements"]
                assert sum(e.get("role") == "list" and e.get("label") == "Your answers" for e in elements) == 1
                strings = [e.get("text") for e in elements]
                expected = {"answered": "Keyboard, Layout", "dismissed": "Dismissed", "expired": "No answer"}.get(outcome)
                if expected:
                    assert expected in strings, (outcome, expected)
                names.extend(stem.with_suffix(ext).name for ext in [".png", ".json", ".script.json", ".log.txt"])
                print(stem.name, flush=True)
    source_names = ["src/ui.rs", "src/ui_question.rs", "src/ui_question_recap.rs", "src/theme.rs",
                    "examples/ui-parity.rs", "tests/ui-parity/core.json", "tests/ui-parity/capture-question-recaps-native.py"]
    manifest = {"kind": "synthetic-read-only-question-recap", "run_id": run_id,
        "git_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "binary_sha256": digest(binary), "source_sha256": {str((PACKAGE / p).relative_to(ROOT)): digest(PACKAGE / p) for p in source_names},
        "motion": "reduced; settled at virtual1s", "scale": 1,
        "limitations": ["Synthetic authoritative input only; no controller mapping or local settlement",
            "Post-message anchors only; not intra-prose chronology", "Long transcript is scrollable; not all cards fit at minimum height",
            "No VoiceOver/physical IME/CJK segmentation acceptance", "No score or live feature exposure"],
        "artifacts": {name: digest(stage / name) for name in names}}
    (stage / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(publish(stage, output, run_id, {"kind": "synthetic-read-only-question-recap"}, names + ["manifest.json"]))


if __name__ == "__main__":
    main()
