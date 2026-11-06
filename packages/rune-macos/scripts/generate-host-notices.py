#!/usr/bin/env python3
"""Collect notices for bundled npm inputs, copied externals, generated assets and Node."""
import argparse
import hashlib
import json
import pathlib
import re
import shutil

PACKAGE = pathlib.Path(__file__).resolve().parents[1]
REPO = PACKAGE.parents[1]
INPUTS = REPO / "packages/cli/dist/bundle-inputs.json"
VENDORED = PACKAGE / "scripts/notices"
NOTICE = re.compile(r"^(licen[cs]e|copying|copyright|notice)([._-]|$)", re.I)


def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=pathlib.Path, required=True)
    parser.add_argument("--runtime", type=pathlib.Path, required=True)
    args = parser.parse_args()
    if args.output.exists():
        raise RuntimeError("Host notices output must be a fresh staging directory.")
    args.output.mkdir(parents=True)
    data = json.loads(INPUTS.read_text())
    overrides = json.loads((VENDORED / "npm-overrides.json").read_text())
    for entry in overrides.values():
        if sha(VENDORED / entry["file"]) != entry["sha256"]:
            raise RuntimeError("A reviewed npm notice failed its checksum.")
    records, unavailable = {}, []
    for item in data["packages"] + data["generatedAssets"]:
        directory = pathlib.Path(item["dir"])
        manifest = json.loads((directory / "package.json").read_text())
        name, version = manifest["name"], manifest["version"]
        if name.startswith("sherpa-onnx"):
            continue  # Optional local voice is explicitly absent from this standalone prototype.
        identity = f"{name}@{version}"
        if identity in records:
            continue
        destination = args.output / "npm" / name.replace("/", "__") / version
        destination.mkdir(parents=True)
        files = [p for p in directory.rglob("*") if p.is_file()
                 and "node_modules" not in p.relative_to(directory).parts and NOTICE.match(p.name)]
        record = {"name": name, "version": version, "license": manifest.get("license"),
                  "author": manifest.get("author"), "contributors": manifest.get("contributors"),
                  "repository": manifest.get("repository"), "notices": []}
        shutil.copyfile(directory / "package.json", destination / "package.json")
        for index, source in enumerate(sorted(files)):
            target = destination / f"{index:02d}-{source.name}"
            shutil.copyfile(source, target)
            record["notices"].append({"file": str(target.relative_to(args.output)), "sha256": sha(target)})
        if not files:
            override = overrides.get(identity)
            if not override or override["license"] != record["license"]:
                unavailable.append(identity + ": no reviewed license text")
            else:
                target = destination / "LICENSE-terms.txt"
                shutil.copyfile(VENDORED / override["file"], target)
                record["notices"].append({"file": str(target.relative_to(args.output)), "sha256": sha(target)})
                record["noticePolicy"] = override
                (destination / "NOTICE-PROVENANCE.txt").write_text(
                    identity + "\nLicense declaration and authors are preserved verbatim in package.json.\n"
                    + override["policy"] + "\nSource archive: " + override["sourceArchive"] + "\n")
        # Preserve original copyright comments even when a package publisher omitted
        # its standalone notice. Read public dependency files only, never profile data.
        attribution = set()
        for source in directory.rglob("*"):
            if (not source.is_file() or "node_modules" in source.relative_to(directory).parts
                    or source.suffix.lower() not in {".js", ".mjs", ".cjs", ".ts", ".md", ".txt", ".c", ".h", ".cpp"}
                    or source.stat().st_size > 2 * 1024 * 1024):
                continue
            for line in source.read_text(errors="replace").splitlines():
                if re.match(r"^\s*(?:[/ *#;!-]*\s*)?Copyright\s+(?:\([cC]\)|[0-9])", line) and len(line) < 1000:
                    attribution.add(line.strip())
        if attribution:
            (destination / "SOURCE-COPYRIGHTS.txt").write_text("Original source copyright lines:\n" + "\n".join(sorted(attribution)) + "\n")
        records[identity] = record
    runtime = json.loads((args.runtime / "provenance.json").read_text())
    if sha(args.runtime / "LICENSE") != runtime["licenseSha256"]:
        raise RuntimeError("Node license checksum did not match its runtime pin.")
    shutil.copyfile(args.runtime / "LICENSE", args.output / "Node-LICENSE.txt")
    shutil.copyfile(args.runtime / "provenance.json", args.output / "Node-provenance.json")
    shutil.copyfile(REPO / "THIRD_PARTY_NOTICES.md", args.output / "Aiden-THIRD-PARTY-NOTICES.md")
    report = {"scope": "Bundled JavaScript inputs and copied npm runtime dependency closure; includes generated UI assets and fonts; optional sherpa voice omitted.",
              "node": runtime, "packages": list(records.values()), "unavailable": unavailable,
              "cliLockSha256": sha(REPO / "packages/cli/package-lock.json"), "rootLockSha256": sha(REPO / "package-lock.json")}
    (args.output / "inventory.json").write_text(json.dumps(report, indent=2) + "\n")
    if unavailable:
        raise RuntimeError("Refusing incomplete npm notices: " + "; ".join(unavailable))
    print(f"Generated host and Node notices for {len(records)} npm packages.")


if __name__ == "__main__":
    main()
