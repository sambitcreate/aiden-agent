"""Capture the production Desktop presentation with offline state fixtures."""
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
STATES = ["starting", "failed", "stopped", "welcome", "project", "model-missing",
          "workspaces", "settings", "reopened"]
SOURCES = ["src/ui.rs", "src/ui_desktop.rs", "src/ui_desktop_tests.rs",
           "src/ui_onboarding.rs", "src/theme.rs", "examples/ui-parity.rs"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, default=PACKAGE / "target/debug/examples/ui-parity")
    parser.add_argument("--output", type=Path, default=PACKAGE / "dist/ui-desktop/native")
    args = parser.parse_args()
    binary, output = args.binary.resolve(), args.output.resolve()
    if subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT).strip():
        raise RuntimeError("Commit the candidate before capturing its presentation")
    source = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    source_hashes = {name: hashlib.sha256((PACKAGE / name).read_bytes()).hexdigest()
                     for name in SOURCES}
    output.mkdir(parents=True, exist_ok=True)
    run_id = uuid.uuid4().hex
    stage = Path(tempfile.mkdtemp(prefix=f".stage-{run_id}-", dir=output))
    required = []
    env = {**os.environ, "AIDEN_ANALYTICS": "0", "DO_NOT_TRACK": "1"}
    for theme in ("light", "dark"):
        for width, height in ((1200, 800), (680, 560)):
            for state in STATES:
                stem = stage / f"{state}-{width}-{theme}"
                script = stem.with_suffix(".script.json")
                script.write_text(json.dumps([{"t": 0.1, "type": "move", "x": width - 8, "y": height / 2}]))
                command = [str(binary), "--scene", f"desktop-{state}", "--theme", theme,
                           "--size", f"{width}x{height}", "--scale", "1", "--at", "1",
                           "--reduced-motion", "--script", str(script),
                           "--snap", str(stem.with_suffix(".png")),
                           "--tree", str(stem.with_suffix(".json"))]
                result = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, timeout=60)
                stem.with_suffix(".log.txt").write_text(result.stdout + result.stderr)
                if result.returncode:
                    raise RuntimeError(f"Failed capture {stem.name}; retained stage {stage}")
                tree = json.loads(stem.with_suffix(".json").read_text())
                assert tree["viewport"] == [width, height] and tree["accessibility"]
                expected = ("desktop-startup" if state in ("starting", "failed", "stopped")
                            else "local-host-settings" if state == "settings"
                            else "desktop-workspace-dialog" if state == "workspaces"
                            else "composer")
                assert any(item.get("key") == expected for item in tree["elements"]), stem.name
                required.extend(stem.with_suffix(ext).name for ext in (".png", ".json", ".script.json", ".log.txt"))
                print(stem.name, flush=True)
    metadata = {"kind": "desktop-native", "source": source, "source_sha256": source_hashes,
                "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
                "states": STATES, "themes": ["light", "dark"],
                "viewports": [[1200, 800], [680, 560]], "reference": None,
                "limitations": "Offline synthetic acknowledged snapshots. No parity score, daemon, persistence, live provider, IME, VoiceOver or normal-motion acceptance."}
    print(publish(stage, output, run_id, metadata, required))


if __name__ == "__main__":
    main()
