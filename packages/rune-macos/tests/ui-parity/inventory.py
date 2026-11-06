"""Source inventory only. A listed path is not behavioral or visual parity evidence."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[4]
REFS = {
    "prototype_reference": "bc663001f5efe88e94d26be8d2e7828ed92cfec4",
    "observed_main": "f7dc35c01b4c1e3d88a878d4f099cebaa6aca4cc",
}


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True)


def classify(path):
    if "/settings/" in path or path.endswith("settings-view.tsx"):
        return "UI-SETTINGS"
    if "/onboarding" in path:
        return "UI-ONBOARDING"
    if "/bots/" in path or "/bot-" in path or path.endswith("bots-view.tsx"):
        return "UI-BOTS"
    if "/design/" in path:
        return "UI-DESIGN"
    if "/images/" in path or "/image-" in path:
        return "UI-IMAGES"
    for needle, family in [
        ("approval", "UI-CONSENT"), ("question", "UI-CONSENT"),
        ("browser", "UI-BROWSER"), ("terminal", "UI-TERMINAL"),
        ("workspace", "UI-WORKSPACE"), ("file", "UI-FILES"),
        ("git", "UI-GIT"), ("diff", "UI-GIT"), ("review", "UI-GIT"),
        ("scheduled", "UI-SCHEDULES"), ("profile", "UI-PROFILE"),
        ("live", "UI-LIVE"), ("voice", "UI-VOICE"), ("dictation", "UI-VOICE"),
        ("simulator", "UI-DEVICES"), ("device", "UI-DEVICES"),
        ("computer", "UI-COMPUTER"), ("remote", "UI-REMOTE"),
        ("chat", "UI-CHAT"), ("composer", "UI-CHAT"), ("message", "UI-CHAT"),
        ("sidebar", "UI-SHELL"), ("root-view", "UI-SHELL"),
    ]:
        if needle in Path(path).name:
            return family
    # Shared controls and decorative art are explicitly inventoried too.
    # This is an assignment for manual review, not a declaration of reachability.
    return "UI-SHARED"


def inspect(ref):
    files = git("ls-tree", "-r", "--name-only", ref, "renderer").splitlines()
    components = []
    for path in files:
        if not path.endswith(".tsx") or any(x in path for x in (".test.", "/test-", "/__tests__/")):
            continue
        body = git("show", f"{ref}:{path}")
        components.append({
            "path": path, "family": classify(path),
            "blob": git("rev-parse", f"{ref}:{path}").strip(),
            "exports": re.findall(r"export\s+(?:default\s+)?(?:function|const|class)\s+([A-Z]\w*)", body),
            "source": f"https://github.com/sambitcreate/aiden-agent/blob/{ref}/{path}",
            "status": "source-inventoried; interaction-state expansion and capture pending",
        })
    router = git("show", f"{ref}:renderer/main/router.tsx")
    settings = git("show", f"{ref}:renderer/shared/settings-section.ts")
    gallery = git("show", f"{ref}:renderer/components/onboarding-feature-gallery.tsx")
    bot_pages = git("show", f"{ref}:renderer/main/bots/bot-page-search.ts")
    section_body = settings.split("export const SETTINGS_SECTIONS = [", 1)[1].split("] as const", 1)[0]
    return {
        "ref": ref,
        "routes": re.findall(r'\bpath:\s*"([^"]+)"', router),
        "settings_sections": re.findall(r'"([^"]+)"', section_body),
        "settings_page_groups": re.findall(r'\bid:\s*"([^"]+)"', settings.split("export const SETTINGS_PAGES", 1)[-1]) if "export const SETTINGS_PAGES" in settings else [],
        "onboarding_feature_ids": re.findall(r'\bid:\s*"([^"]+)"', gallery.split("export const onboardingFeatures", 1)[1].split("];", 1)[0]),
        "bot_subpages": re.findall(r'"([^"]+)"', bot_pages.split("export type BotSubpage =", 1)[1].split(";", 1)[0]),
        "components": components,
    }


def build():
    refs = {key: inspect(ref) for key, ref in REFS.items()}
    delta = []
    for line in git("diff", "--name-status", *REFS.values(), "--", "renderer").splitlines():
        status, *paths = line.split("\t")
        delta.append({"change": status, "paths": paths,
                      "families": sorted({classify(p) for p in paths}),
                      "evidence": "invalidated pending outcome review"})
    return {"schema": 1, "claim": "source enumeration, no completeness or parity certification",
            "refs": refs, "renderer_delta": delta}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    payload = json.dumps(build(), indent=2) + "\n"
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(payload)
    print(f"Wrote {args.output}, sha256={hashlib.sha256(payload.encode()).hexdigest()}")
