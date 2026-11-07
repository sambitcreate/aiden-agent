#!/usr/bin/env python3
"""Verify the tracked SDK projection without Git, network access or mutation."""
from pathlib import Path
import subprocess
import sys

scripts = Path(__file__).resolve().parent
raise SystemExit(subprocess.call([
    sys.executable, str(scripts / "materialize-rune-focus.py"),
    "--verify-only", "--output", str(scripts.parent / "vendor/rune"),
]))
