"""Account for each frozen-reference state without treating shell measurements as acceptance."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from PIL import Image
from score import measurement_anchor, score

ROOT = Path(__file__).resolve().parents[4]
RUBRIC = json.loads(Path(__file__).with_name("rubric.json").read_text())
BASELINE_SOURCE_HEAD = "5393ec896021c24a4b3e77f249295dd75d353b56"
SHELLS = {
    "profile-empty": "profile", "profile-filled-focus": "profile-filled",
    "profile-minimum": "profile-filled", "profile-saving": "profile-saving", "profile-error": "profile-error",
    "profile-back": "profile-filled", "provider-unconnected": "provider", "provider-resume": "provider",
    "provider-no-models": "provider-error", "provider-resume-after-skip": "provider",
    "tour-skipped": "tour-skipped", "tour-minimum": "tour-skipped", "tour-ready": "tour",
}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def verify_run(path):
    receipt = json.loads((path / "capture-run.json").read_text())
    assert receipt["status"] == "complete"
    for name, expected in receipt["artifacts"].items():
        assert digest(path / name) == expected, name
    return receipt


def node(tree, key):
    return next(item for item in tree["elements"] if item.get("key") == key)


def rect(item):
    return [item[key] for key in ("x", "y", "width", "height")]


def observation(anchor, evidence, reason):
    return {"anchor": anchor, "evidence": evidence, "reason": reason}


def unknown(evidence, reason):
    return {f"{category}.{slot}": observation("unmeasured", evidence, reason)
            for category, value in RUBRIC["categories"].items() for slot in value["slots"]}


def assess(reference_path, native_path, state, theme, native_state):
    ref = json.loads(reference_path.read_text())
    tree = json.loads(native_path.read_text())
    evidence = f"{reference_path.name} / {native_path.name} with same-stem PNG and accessibility artifacts"
    slots = unknown(evidence, "No independent full-role measurement for this slot; no credit inferred from a settled screenshot.")
    frame = next(item for item in ref["anchors"] if item["tag"] == "SECTION" and item["label"] == "Set up Aiden")
    source, actual = rect(frame), node(tree, "onboarding-window")["rect"]
    assert tree["viewport"] == ref["viewport"]
    profile = native_state.startswith("profile")
    slots["layout.regions"] = observation("within" if profile else "major", evidence + " wizard body", "Profile retains sidebar/header/body/footer order." if profile else "Shell regions remain, but source provider grid or tour gallery is replaced by a native vertical list. This deduction belongs to regions, not density.")
    reference_header = next(item for item in ref["anchors"] if item["tag"] == "HEADER" and item["y"] == frame["y"])
    reference_footer = next(item for item in ref["anchors"] if item["tag"] == "FOOTER")
    native_next = node(tree, "onboarding-next")
    native_footer = next(item for item in tree["elements"] if item["path"] == native_next["path"].rsplit("/",1)[0])
    step_label = next(item for item in tree["elements"] if item.get("text","").startswith("Step "))
    native_header = next(item for item in tree["elements"] if item["path"] == step_label["path"].rsplit("/",1)[0])
    rh, rf = rect(reference_header), rect(reference_footer)
    nh, nf = native_header["rect"], native_footer["rect"]
    regions = {"dialog": [source, actual], "header": [rh,nh], "footer": [rf,nf], "body": [[rh[0],rh[1]+rh[3],rh[2],rf[1]-rh[1]-rh[3]],node(tree,"onboarding-scroll")["rect"]]}
    # Electron's Linux custom titlebar takes28px. Compare each dialog's placement relative
    # to its own client-area center, then its major regions relative to that dialog.
    reference_chrome = 28.0
    rcenter = [ref["viewport"][0]/2,(ref["viewport"][1]+reference_chrome)/2]
    ncenter = [tree["viewport"][0]/2,tree["viewport"][1]/2]
    edge_errors = [abs((source[i]+source[i+2]/2-rcenter[i])-(actual[i]+actual[i+2]/2-ncenter[i])) for i in (0,1)]
    for name,(rr,nn) in regions.items():
        if name=="dialog": continue
        edge_errors.append(abs((rr[0]-source[0])-(nn[0]-actual[0])))
        # Footer bottom is the independent anchor. Its top moves only because its height
        # differs, which is already charged once under dimensions.
        if name=="footer":
            edge_errors.append(abs((rr[1]+rr[3]-source[1]-source[3])-(nn[1]+nn[3]-actual[1]-actual[3])))
        else:
            edge_errors.append(abs((rr[1]-source[1])-(nn[1]-actual[1])))
    align = "within" if max(edge_errors) <= 2 else "minor" if max(edge_errors) <= 4 else "major"
    slots["layout.alignment"] = observation(align, evidence + " normalized independent shell anchors", f"Reference xy={source[:2]}, native xy={actual[:2]}; reference28px custom chrome and native headless0px chrome are normalized by each client-area center. Header/body starts and footer bottom are compared relative to the dialog. Worst independent anchor error={max(edge_errors):g}px. The dependent3px footer-top/body-bottom offset is charged only to dimensions. No native padding is added.")
    bands = [measurement_anchor("dimension", rr[i], nn[i], RUBRIC) for rr,nn in regions.values() for i in (2, 3)]
    dimension = max(bands, key=("within", "minor", "major").index)
    slots["layout.dimensions"] = observation(dimension, evidence + " all shell region dimensions", f"Measured dialog/header/body/footer, both axes. Footer heights reference={rf[3]:g}, native={nf[3]:g}; body heights reference={regions['body'][0][3]:g}, native={regions['body'][1][3]:g}. Worst disjoint dimension band is {dimension}; outer dialog match alone does not earn the slot.")
    # Reflow requires the same state at both widths. Only these explicit reference pairs exist.
    if state in ("profile-filled-focus", "profile-minimum"):
        slots["layout.reflow"] = observation("within", evidence + " Avery profile default/minimum pair", "Reference filled-focus/default and filled/minimum both show Avery; paired native profile-filled1200/720 also show Avery. Both remove the220px sidebar at720px and retain one content column plus a reachable footer; default frame860x600 and minimum688x500. Focus feedback and text wrapping are not credited here.")
    source_png, native_png = Image.open(reference_path.with_suffix(".png")).convert("RGB"), Image.open(native_path.with_suffix(".png")).convert("RGB")
    samples = {}
    for label, rp, np in [
        ("page", [8, ref["viewport"][1] // 2], [8, tree["viewport"][1] // 2]),
        ("main", [int(source[0]+source[2]-16), int(source[1]+70)], [int(actual[0]+actual[2]-16), int(actual[1]+70)]),
    ]:
        samples[label] = {"reference_point": rp, "native_point": np, "reference_rgb": source_png.getpixel(tuple(rp)), "native_rgb": native_png.getpixel(tuple(np))}
    if ref["viewport"][0] > 760:
        rp, np = [int(source[0]+10), int(source[1]+250)], [int(actual[0]+10), int(actual[1]+250)]
        samples["sidebar"] = {"reference_point": rp, "native_point": np, "reference_rgb": source_png.getpixel(tuple(rp)), "native_rgb": native_png.getpixel(tuple(np))}
    worst = max(abs(a-b) for sample in samples.values() for a,b in zip(sample["reference_rgb"],sample["native_rgb"]))
    # These are useful diagnostics, but do not award an entire palette slot from only backgrounds.
    slots["surfaces.palette"] = observation("unmeasured", evidence + " sampled interiors", f"Structural interior RGB worst-channel error={worst}; samples are recorded. Full text, icon, selected, disabled and focus-state palette has not been sampled, so this slot receives zero credit.")
    slots["surfaces.elevation"] = observation("missing", evidence + " outside dialog", "Reference modal has a visible cast shadow; native modal has no shadow treatment. The elevation slot is the primary deduction for this difference.")
    slots["controls.glyphs"] = observation("missing", evidence + " sidebar and footer", "Required forward chevrons are absent at both sizes. The wide app mark is replaced by A and the minimum app mark is absent. This required missing treatment earns zero; semantic body icons cannot offset the worst missing glyph anchor.")
    reference_next = [item for item in ref["anchors"] if item["tag"] == "BUTTON"][-1]
    control_error = max(abs(reference_next[key]-native_next["rect"][i]) for i,key in ((2,"width"),(3,"height")))
    geometry = "within" if control_error <= 2 else "minor" if control_error <= 4 else "major"
    slots["controls.geometry"] = observation("unmeasured", evidence + " incomplete control sampling", f"Forward action alone has reference wh={[reference_next['width'],reference_next['height']]}, native wh={native_next['rect'][2:]}, size error={control_error:g}px ({geometry}). Back, inputs and provider choices are not fully sampled, so the whole control geometry slot earns zero.")
    if profile:
        slots["state_motion.content"] = observation("minor", evidence + " profile copy", "Heading, name preference and private-device storage copy are present. Model-context personalization and future name-edit promises are intentionally corrected to supported native behavior; required state text is not an exact copy.")
        if state in ("profile-error", "profile-saving", "profile-filled-focus"):
            slots["state_motion.feedback"] = observation("unmeasured", evidence + " state feedback", "Fault/saving feedback is presented inline rather than at the reference location; focused reference has no exactly focused native counterpart. These proxy fixtures do not establish equivalent feedback; zero credit.")
    else:
        slots["state_motion.content"] = observation("unmeasured", evidence + " proxy body", "Native provider inventory/capabilities or filtered gallery differs from the reference fixture. Shell measurements are valid, but exact per-state body/content equivalence has not been established.")
    gates = {gate: "unknown" for gate in RUBRIC["hard_gates"]}
    assessment = {"state": state, "theme": theme, "comparison_scope": "profile presentation" if profile else "wizard shell proxy only", "reference_artifact": str(reference_path), "native_artifact": str(native_path), "measurements": {"reference_dialog": source, "native_dialog": actual, "shell_regions":regions,"coordinate_normalization":{"reference_chrome_top":28,"native_chrome_top":0,"method":"client-center placement then dialog-relative regions"},"interior_samples": samples}, "slots": slots, "hard_gates": gates, "independent_reviewer": None}
    return {"assessment": assessment, "result": score(assessment, RUBRIC)}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--native", type=Path, required=True)
    parser.add_argument("--source-head", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.source_head != BASELINE_SOURCE_HEAD:
        parser.error("This anchored assessment is calibrated only for baseline5393ec896; changed markup requires a new assessment.")
    reference, native = args.reference.resolve(), args.native.resolve()
    rr, nr = verify_run(reference), verify_run(native)
    assert rr["reference"] == "f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc"
    sources = {}
    for name in ("src/ui.rs", "src/ui_onboarding.rs", "src/theme.rs", "examples/ui-parity.rs"):
        relative = "packages/rune-macos/" + name
        at_head = subprocess.check_output(["git", "rev-parse", f"{args.source_head}:{relative}"], cwd=ROOT,text=True).strip()
        current = subprocess.check_output(["git", "hash-object", relative],cwd=ROOT,text=True).strip()
        assert at_head == current, relative
        sources[relative] = current
    cases = {}
    for theme in rr["themes"]:
        for state in rr["states"]:
            ref = next((reference/"extracted/test-results").glob(f"**/*-{theme}/{state}.json"))
            native_state = SHELLS.get(state)
            if native_state:
                width = json.loads(ref.read_text())["viewport"][0]
                record = assess(ref,native/f"{native_state}-{width}-{theme}.json",state,theme,native_state)
            else:
                assessment = {"state":state,"theme":theme,"comparison_scope":"unmeasured exact state","reference_artifact":str(ref),"native_artifact":None,"slots":unknown(str(ref),"No corresponding exact native capture for this reference state. Functional intent tests or a different presentation cannot supply visual credit."),"hard_gates":{gate:"unknown" for gate in RUBRIC["hard_gates"]},"independent_reviewer":None}
                record = {"assessment":assessment,"result":score(assessment,RUBRIC)}
            cases[f"{state}-{theme}"] = record
    report = {"claim":"Provisional accounted credit only; unknown slots earn zero. No state is accepted and no average is an acceptance score.","source_head":args.source_head,"source_git_blobs":sources,"reference_run":rr["run_id"],"native_run":nr["run_id"],"reference_receipt_sha256":digest(reference/"capture-run.json"),"native_receipt_sha256":digest(native/"capture-run.json"),"native_binary_sha256":nr["binary_sha256"],"rubric":RUBRIC["id"],"rubric_status":RUBRIC["status"],"case_count":len(cases),"cases":cases}
    args.output.parent.mkdir(parents=True,exist_ok=True)
    args.output.write_text(json.dumps(report,indent=2)+"\n")
    print(json.dumps({"cases":len(cases),"scores":{name:case["result"]["score"] for name,case in cases.items()},"accepted":any(case["result"]["accepted"] for case in cases.values())},indent=2))


if __name__ == "__main__":
    main()
