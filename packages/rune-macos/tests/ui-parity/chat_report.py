"""Measured daily-chat before/after diagnostics. Never produces an acceptance score."""
import argparse
import json
import math
from pathlib import Path


def delta(reference, actual):
    if reference is None or actual is None:
        raise ValueError("Missing measurement cannot be counted as a match")
    return [round(actual[i] - reference[i], 4) for i in range(4)]


def native_rect(tree, key):
    for item in tree["elements"]:
        if item.get("key") == key:
            return item["rect"]
    return None


def reference_rect(record, name):
    items = record["controls"] if name == "send" else record["anchors"]
    for item in items:
        if ((name == "send" and item.get("name") == "Send message")
            or (name == "sidebar" and item.get("tag") == "ASIDE")
            or (name == "composer" and item.get("radius") == "40px")):
            return [item[k] for k in ("x", "y", "width", "height")]
    return None


def comparison(reference, before, after):
    output = {}
    for key in ("sidebar", "composer", "send"):
        ref = reference_rect(reference, key)
        if key == "sidebar" and ref is None:
            output[key] = {"state": "collapsed at this viewport"}
            continue
        old, new = native_rect(before, key), native_rect(after, key)
        output[key] = {"reference": ref, "before": old, "after": new,
                       "before_delta_xywh": delta(ref, old), "after_delta_xywh": delta(ref, new)}
    return output


if __name__ == "__main__":
    # Pixel diagnostics share compare.py's optional Pillow dependency. Ordinary
    # arithmetic tests import this module without requiring Pillow.
    from PIL import Image
    parser = argparse.ArgumentParser()
    for name in ("reference", "before", "after", "output"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    fixture = json.loads(Path(__file__).with_name("core.json").read_text())
    record = {"claim": "Geometry diagnostics only; no score, unknown-state credit or acceptance",
              "reference": json.loads((args.reference / "manifest.json").read_text())["source_ref"], "scenes": {}}
    for theme in ("light", "dark"):
        for scene in ("chat", "chat-minimum"):
            stem = f"{scene}-{theme}"
            ref, old, new = [json.loads((folder / f"{stem}.json").read_text())
                             for folder in (args.reference, args.before, args.after)]
            record["scenes"][stem] = comparison(ref, old, new)
            row = record["scenes"][stem]
            row["reference_text_metrics"] = ref.get("textMetrics", [])
            for label, folder, tree in (("before", args.before, old), ("after", args.after, new)):
                paragraph = next((e for e in tree["elements"] if e.get("text") == fixture["reply"]), None)
                row[label + "_reply_linebox"] = paragraph["rect"] if paragraph else None
            for label, folder in (("reference", args.reference), ("before", args.before), ("after", args.after)):
                bounds = row["send"][label]
                point = [math.ceil(bounds[0]) + 5, math.ceil(bounds[1]) + math.floor(bounds[3] / 2)]
                row[label + "_send_fill_sample"] = {"point": point,
                    "rgb": Image.open(folder / f"{stem}.png").convert("RGB").getpixel(tuple(point))}
    args.output.write_text(json.dumps(record, indent=2) + "\n")
    print(args.output)
