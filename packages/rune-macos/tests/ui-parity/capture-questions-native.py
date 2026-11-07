"""Capture synthetic questionnaire states with an explicitly built offline example binary."""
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


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=PACKAGE / "target/debug/examples/ui-parity")
    parser.add_argument("--output", type=Path, default=PACKAGE / "dist/ui-questionnaire/native")
    args = parser.parse_args()
    args.binary = args.binary.resolve()
    args.output = args.output.resolve()
    args.output.mkdir(parents=True, exist_ok=True)
    run_id = uuid.uuid4().hex
    stage = Path(tempfile.mkdtemp(prefix=f".stage-{run_id}-", dir=args.output))
    required = []
    env = {**os.environ, "AIDEN_ANALYTICS": "0", "DO_NOT_TRACK": "1"}
    for theme in ["light", "dark"]:
        for width, height in [(1200, 800), (680, 560)]:
            for state in ["ready", "multi", "custom", "expired", "unknown"]:
                stem = stage / f"{state}-{width}-{theme}"
                scene = "questions" if state in ["ready", "multi", "custom"] else f"questions-{state}"
                events = []
                if state == "multi":
                    events.append({"t": 0.1, "type": "tap", "key": "question-tab-1"})
                if state == "custom":
                    events.extend([{"t": 0.1, "type": "tap", "key": "question-custom"},
                                   {"t": 0.2, "type": "type", "every": 0.01, "text": "A small, reversible step."}])
                events.append({"t": 0.5, "type": "move", "x": width - 8, "y": height / 2})
                script = stem.with_suffix(".script.json")
                script.write_text(json.dumps(events, indent=2) + "\n")
                command = [str(args.binary), "--scene", scene, "--theme", theme, "--size", f"{width}x{height}",
                           "--scale", "1", "--at", "1", "--reduced-motion", "--script", str(script),
                           "--snap", str(stem.with_suffix(".png")), "--tree", str(stem.with_suffix(".json"))]
                result = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, timeout=60, check=True)
                stem.with_suffix(".log.txt").write_text(result.stdout + result.stderr)
                tree = json.loads(stem.with_suffix(".json").read_text())
                assert tree["viewport"] == [width, height] and tree["accessibility"]
                if state == "custom":
                    assert any(e.get("text") == "A small, reversible step." for e in tree["elements"])
                required.extend([stem.with_suffix(ext).name for ext in [".png", ".json", ".script.json", ".log.txt"]])
                print(stem.name, flush=True)
    sources = [PACKAGE / p for p in ["src/ui.rs", "src/ui_question.rs", "src/theme.rs", "examples/ui-parity.rs", "tests/ui-parity/core.json", "tests/ui-parity/capture-questions-native.py"]]
    manifest = {
        "kind": "synthetic-questionnaire-native", "run_id": run_id,
        "git_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
        "binary_sha256": sha(args.binary),
        "source_sha256": {str(p.relative_to(ROOT)): sha(p) for p in sources},
        "states": ["ready", "multi", "custom", "expired", "unknown"],
        "motion": "reduced; settled at virtual 1s", "scale": 1,
        "focus": "custom editor focused; otherwise scripted control focus, neutral pointer; no automatic option focus",
        "limitations": ["No controller/network/profile hooks", "Fixture AppSpec keyboard fallback only", "Initial option focus remains an open platform gate", "No VoiceOver or physical IME acceptance", "Reference tool transcript differs; card states only"],
        "artifacts": {name: sha(stage / name) for name in required},
    }
    (stage / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    destination = publish(stage, args.output, run_id, {"kind": "synthetic-questionnaire-native"}, required + ["manifest.json"])
    print(destination)


if __name__ == "__main__":
    main()
