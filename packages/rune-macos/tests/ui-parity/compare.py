"""Diagnostic pixel diff and unaligned overlay. No masks, resizing, or parity score."""
import argparse
import hashlib
import json
from pathlib import Path
from PIL import Image, ImageChops, ImageStat

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("reference", type=Path)
    parser.add_argument("native", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    ref, native = Image.open(args.reference).convert("RGB"), Image.open(args.native).convert("RGB")
    if ref.size != native.size:
        raise SystemExit(f"Viewport mismatch: {ref.size} != {native.size}; refusing rescale")
    args.output.mkdir(parents=True, exist_ok=True)
    diff = ImageChops.difference(ref, native)
    diff.save(args.output / "difference.png")
    Image.blend(ref, native, 0.5).save(args.output / "overlay.png")
    record = {"reference": str(args.reference), "native": str(args.native), "size": ref.size,
              "sha256": {"reference": hashlib.sha256(args.reference.read_bytes()).hexdigest(),
                         "native": hashlib.sha256(args.native.read_bytes()).hexdigest()},
              "mean_absolute_rgb_error": ImageStat.Stat(diff).mean,
              "claim": "Diagnostic only. Platform/fonts remain visible. No score or acceptance inference."}
    (args.output / "pixels.json").write_text(json.dumps(record, indent=2) + "\n")
    print(json.dumps(record, indent=2))
