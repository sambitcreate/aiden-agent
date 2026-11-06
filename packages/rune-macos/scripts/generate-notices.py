#!/usr/bin/env python3
"""Generate offline notices for the locked host-target normal/build dependency graph."""
import argparse
import hashlib
import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile

PACKAGE = pathlib.Path(__file__).resolve().parents[1]
REPO = PACKAGE.parents[1]
VENDORED = PACKAGE / "scripts/notices"
NOTICE = re.compile(r"^(licen[cs]e|copying|copyright|notice|authors)([._-]|$)", re.I)
REVIEWED_LICENSE_IDS = {"0BSD", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "BSL-1.0", "CC0-1.0",
                        "CDLA-Permissive-2.0", "ISC", "LLVM-exception", "MIT", "MIT-0", "MPL-2.0",
                        "Unicode-3.0", "Unlicense", "Zlib"}


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=pathlib.Path, default=PACKAGE / "dist/ThirdPartyNotices")
    args = parser.parse_args()
    if args.output.is_symlink() or (args.output.exists() and not (args.output / "inventory.json").is_file()):
        raise RuntimeError("Refusing to replace output that is not an existing generated notices directory.")
    host = next(line[6:] for line in command("rustc", "-vV").splitlines() if line.startswith("host: "))
    metadata = json.loads(command("cargo", "metadata", "--manifest-path", str(PACKAGE / "Cargo.toml"),
                                  "--locked", "--offline", "--format-version", "1", "--filter-platform", host))
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    selected, pending = set(), [metadata["resolve"]["root"]]
    while pending:
        identity = pending.pop()
        if identity in selected:
            continue
        selected.add(identity)
        pending.extend(d["pkg"] for d in nodes[identity]["deps"] if any(k["kind"] != "dev" for k in d["dep_kinds"]))
    upstream = json.loads((VENDORED / "upstream.json").read_text())
    for item in upstream:
        if digest((VENDORED / item["file"]).read_bytes()) != item["sha256"]:
            raise RuntimeError("A vendored upstream notice failed its SHA-256 check.")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".notices-", dir=args.output.parent) as temporary:
        output = pathlib.Path(temporary)
        records, unavailable = [], []

        def copy(source, destination):
            destination = output / destination
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, destination)
            return {"file": str(destination.relative_to(output)), "sha256": digest(destination.read_bytes())}

        copy(REPO / "LICENSE", "Aiden-LICENSE.txt")
        for identity in sorted(selected, key=lambda i: (packages[i]["name"], packages[i]["version"])):
            package = packages[identity]
            directory = pathlib.Path(package["manifest_path"]).parent
            name = f"{package['name']}-{package['version']}"
            record = {"name": package["name"], "version": package["version"], "license": package["license"],
                      "authors": package["authors"], "source": package["source"], "repository": package["repository"], "notices": []}
            if not package["license"]:
                unavailable.append(name + ": missing declared license")
            else:
                identifiers = set(re.findall(r"[A-Za-z0-9.+-]+", package["license"])) - {"AND", "OR", "WITH"}
                if identifiers - REVIEWED_LICENSE_IDS:
                    unavailable.append(name + ": unreviewed license identifier " + ", ".join(sorted(identifiers - REVIEWED_LICENSE_IDS)))
            files = []
            if identity == metadata["resolve"]["root"]:
                files = [REPO / "LICENSE"]
            else:
                files = sorted(p for p in directory.rglob("*") if p.is_file() and NOTICE.match(p.name))
            if package["license_file"]:
                files.append(pathlib.Path(package["license_file"]))
            if not files and (package["source"] or "").startswith("git+"):
                # Cargo git workspace crates inherit the license from the checkout root.
                for parent in directory.parents:
                    found = sorted(p for p in parent.iterdir() if p.is_file() and NOTICE.match(p.name))
                    if found:
                        files = found
                        break
                    if parent.name == "checkouts":
                        break
            for index, source in enumerate(dict.fromkeys(files)):
                record["notices"].append(copy(source, f"crates/{name}/{index:02d}-{source.name}"))
            vcs_file = directory / ".cargo_vcs_info.json"
            vcs = json.loads(vcs_file.read_text()) if vcs_file.exists() else {}
            record["vcs"] = vcs
            revision = vcs.get("git", {}).get("sha1")
            repository = (package["repository"] or "").removeprefix("https://github.com/").removesuffix(".git")
            if not files:
                candidates = [x for x in upstream if x["repository"].lower() == repository.lower() and x["revision"] == revision]
                for item in candidates:
                    entry = copy(VENDORED / item["file"], f"crates/{name}/{item['file']}")
                    entry["source"] = item["source"]
                    record["notices"].append(entry)
                if repository == "madsmtm/objc2" and candidates:
                    # Modern upstream LICENSE.md refers to standard MIT terms. Preserve
                    # the predecessor's original MIT notice too; no copyright is invented.
                    old = next(x for x in upstream if x["repository"] == repository and x["revision"] == "4fc083f1c6d6784577e38b0ee8dbd344481e2fd2")
                    record["notices"].append(copy(VENDORED / old["file"], f"crates/{name}/MIT-terms-and-original-notice.txt"))
                    record["selectedLicense"] = "MIT"
                if package["name"] == "dispatch" and package["version"] == "0.2.0" and revision == "82d6c7a5b75dc0c71c3f46f87bb6c16a476f7748":
                    # This exact published/upstream source declares MIT but contains no
                    # separate notice. Include its declaration and full standard terms.
                    terms = next(x for x in upstream if x["repository"] == "AccessKit/accesskit")
                    record["notices"].append(copy(VENDORED / terms["file"], f"crates/{name}/MIT-terms.txt"))
                    record["noticePolicy"] = "Upstream has no standalone notice; manifest author and MIT declaration preserved with full MIT terms."
                    record["selectedLicense"] = "MIT"
                    (output / f"crates/{name}/NOTICE-PROVENANCE.txt").write_text(
                        "dispatch 0.2.0 declares the MIT license in its published Cargo.toml.\n"
                        "Author from that manifest: Steven Sheldon.\n"
                        "Its exact upstream revision has no standalone license or copyright file.\n"
                        "MIT-terms.txt contains standard MIT permission and warranty terms only,\n"
                        "without an unrelated project's attribution or invented copyright statement.\n"
                        "Source: https://github.com/SSheldon/rust-dispatch/tree/82d6c7a5b75dc0c71c3f46f87bb6c16a476f7748\n")
                if not record["notices"]:
                    unavailable.append(name + ": license text unavailable; vendor exact upstream notice before packaging")
            copy(directory / "Cargo.toml", f"crates/{name}/Cargo.toml")
            if package["source"] and package["source"].startswith("registry+"):
                record["sourceArchive"] = f"https://crates.io/api/v1/crates/{package['name']}/{package['version']}/download"
            if package["name"] == "rune":
                font_notice = directory / "assets/Inter-LICENSE.txt"
                record["notices"].append(copy(font_notice, "fonts/Inter-LICENSE.txt"))
            records.append(record)
        toolchain_root = pathlib.Path(command("rustc", "--print", "sysroot"))
        toolchain = {"version": command("rustc", "-V"), "notices": []}
        for filename in ("COPYRIGHT", "LICENSE-APACHE", "LICENSE-MIT"):
            source = next((p / filename for p in (toolchain_root, toolchain_root / "share/doc/rust") if (p / filename).is_file()), None)
            if source:
                toolchain["notices"].append(copy(source, "rust/" + filename))
            else:
                unavailable.append("Rust toolchain: " + filename + " unavailable")
        report = {"target": host, "cargoLockSha256": digest((PACKAGE / "Cargo.lock").read_bytes()),
                  "scope": "Host-target normal/build dependency closure; includes build tools as a safe superset; excludes dev-only packages.",
                  "sourceAvailability": "Unmodified dependencies are available from sourceArchive URLs or repository commits recorded below. MPL-covered Symphonia source is available at its recorded repository commit and source archives.",
                  "packages": records, "rustToolchain": toolchain, "unavailable": unavailable}
        (output / "inventory.json").write_text(json.dumps(report, indent=2) + "\n")
        lines = ["# Aiden Rune third-party notices", "", report["scope"], "", report["sourceAvailability"], "",
                 "Full license and notice texts are in the crates/, fonts/, and rust/ directories.",
                 "inventory.json records exact versions, selected alternative licenses, authors, sources, checksums, and source availability.", ""]
        lines.extend(f"- {r['name']} {r['version']}: {r['license']}" for r in records)
        (output / "README.md").write_text("\n".join(lines) + "\n")
        if unavailable:
            print("Notice generation refused incomplete output:\n" + "\n".join(unavailable), file=sys.stderr)
            raise SystemExit(1)
        if args.output.exists():
            shutil.rmtree(args.output)
        shutil.copytree(output, args.output)
    print(f"Generated complete offline notices for {len(records)} packages: {args.output}")


if __name__ == "__main__":
    main()
