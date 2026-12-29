#!/usr/bin/env bash
set -euo pipefail

python3 - <<'PY'
lines = [
    '"""Rule evaluation engine with 24 specialized rule handlers."""',
    "",
    "class BaseRuleHandler:",
    "    name = 'base'",
    "    threshold = 10",
    "    default_tags = ['core']",
    "",
    "    def normalize_weight(self, weight):",
    "        return weight if weight > 0 else 0",
    "",
    "    def evaluate(self, items, threshold=None, weighted=False):",
    "        limit = self.threshold if threshold is None else threshold",
    "        passed = [item for item in items if item.get('score', 0) >= limit]",
    "        tags = list(self.default_tags)",
    "        for item in passed:",
    "            for tag in item.get('tags', []):",
    "                if tag not in tags:",
    "                    tags.append(tag)",
    "        if not passed:",
    "            return {'handler': self.name, 'count': 0, 'average': 0.0, 'tags': tags}",
    "        if weighted:",
    "            total_w = sum(self.normalize_weight(i.get('weight', 1)) for i in passed)",
    "            if total_w == 0:",
    "                avg = 0.0",
    "            else:",
    "                avg = sum(i['score'] * self.normalize_weight(i.get('weight', 1)) for i in passed) / total_w",
    "        else:",
    "            avg = sum(i['score'] for i in passed) / len(passed)",
    "        return {'handler': self.name, 'count': len(passed), 'average': round(avg, 4), 'tags': tags}",
    "",
]

for n in range(1, 25):
    nn = f"{n:02d}"
    lines.append(f"class RuleHandler{nn}(BaseRuleHandler):")
    lines.append(f"    name = 'rule_{nn}'")
    lines.append(f"    threshold = {10 + (n % 5) * 5}")
    lines.append(f"    default_tags = ['core', 'group_{n % 4}']")
    lines.append("")
    lines.append("    def evaluate(self, items, threshold=None, weighted=False):")
    lines.append("        limit = self.threshold if threshold is None else threshold")
    if n == 4:
        # BUG 1: strict > instead of >= AND does not clamp negative weight to 0
        lines.append("        passed = [item for item in items if item.get('score', 0) > limit]")
        lines.append("        tags = list(self.default_tags)")
        lines.append("        for item in passed:")
        lines.append("            for tag in item.get('tags', []):")
        lines.append("                if tag not in tags:")
        lines.append("                    tags.append(tag)")
        lines.append("        if not passed:")
        lines.append("            return {'handler': self.name, 'count': 0, 'average': 0.0, 'tags': tags}")
        lines.append("        if weighted:")
        lines.append("            total_w = sum(i.get('weight', 1) for i in passed)")
        lines.append("            if total_w == 0:")
        lines.append("                avg = 0.0")
        lines.append("            else:")
        lines.append("                avg = sum(i['score'] * i.get('weight', 1) for i in passed) / total_w")
    elif n == 13:
        # BUG 2: mutates class-level default_tags and allows duplicate tags
        lines.append("        passed = [item for item in items if item.get('score', 0) >= limit]")
        lines.append("        tags = self.default_tags")
        lines.append("        for item in passed:")
        lines.append("            for tag in item.get('tags', []):")
        lines.append("                tags.append(tag)")
        lines.append("        if not passed:")
        lines.append("            return {'handler': self.name, 'count': 0, 'average': 0.0, 'tags': tags}")
        lines.append("        if weighted:")
        lines.append("            total_w = sum(self.normalize_weight(i.get('weight', 1)) for i in passed)")
        lines.append("            if total_w == 0:")
        lines.append("                avg = 0.0")
        lines.append("            else:")
        lines.append("                avg = sum(i['score'] * self.normalize_weight(i.get('weight', 1)) for i in passed) / total_w")
    elif n == 22:
        # BUG 3: weighted average divides by len(passed) instead of total_w (and misses total_w == 0 guard)
        lines.append("        passed = [item for item in items if item.get('score', 0) >= limit]")
        lines.append("        tags = list(self.default_tags)")
        lines.append("        for item in passed:")
        lines.append("            for tag in item.get('tags', []):")
        lines.append("                if tag not in tags:")
        lines.append("                    tags.append(tag)")
        lines.append("        if not passed:")
        lines.append("            return {'handler': self.name, 'count': 0, 'average': 0.0, 'tags': tags}")
        lines.append("        if weighted:")
        lines.append("            total_w = sum(self.normalize_weight(i.get('weight', 1)) for i in passed)")
        lines.append("            avg = sum(i['score'] * self.normalize_weight(i.get('weight', 1)) for i in passed) / len(passed)")
    else:
        lines.append("        passed = [item for item in items if item.get('score', 0) >= limit]")
        lines.append("        tags = list(self.default_tags)")
        lines.append("        for item in passed:")
        lines.append("            for tag in item.get('tags', []):")
        lines.append("                if tag not in tags:")
        lines.append("                    tags.append(tag)")
        lines.append("        if not passed:")
        lines.append("            return {'handler': self.name, 'count': 0, 'average': 0.0, 'tags': tags}")
        lines.append("        if weighted:")
        lines.append("            total_w = sum(self.normalize_weight(i.get('weight', 1)) for i in passed)")
        lines.append("            if total_w == 0:")
        lines.append("                avg = 0.0")
        lines.append("            else:")
        lines.append("                avg = sum(i['score'] * self.normalize_weight(i.get('weight', 1)) for i in passed) / total_w")
    lines.append("        else:")
    lines.append("            avg = sum(i['score'] for i in passed) / len(passed)")
    lines.append("        return {'handler': self.name, 'count': len(passed), 'average': round(avg, 4), 'tags': tags}")
    lines.append("")
    lines.append("    def describe(self):")
    lines.append("        return {'handler': self.name, 'threshold': self.threshold, 'defaults': list(self.default_tags)}")
    lines.append("")
    lines.append("    def summary_note(self):")
    lines.append(f"        return f'Handler {nn}: threshold={{self.threshold}}, tags={{len(self.default_tags)}}'")
    lines.append("")
    lines.append("    def check_single(self, score):")
    lines.append("        return score >= self.threshold")
    lines.append("")
    lines.append("    def active_tags(self, extra=None):")
    lines.append("        out = list(self.default_tags)")
    lines.append("        for t in (extra or []):")
    lines.append("            if t not in out:")
    lines.append("                out.append(t)")
    lines.append("        return out")
    lines.append("")

lines.append("REGISTRY = {")
for n in range(1, 25):
    nn = f"{n:02d}"
    lines.append(f"    'rule_{nn}': RuleHandler{nn},")
lines.append("}")
lines.append("")

with open("engine.py", "wb") as f:
    f.write(("\r\n".join(lines)).encode("utf-8"))
PY

cat > test_engine.py <<'PY'
import unittest
from engine import RuleHandler04, RuleHandler13, RuleHandler22


class TestEngine(unittest.TestCase):
    def test_handler04_inclusive_threshold_and_weight_clamp(self):
        h = RuleHandler04()
        res = h.evaluate(
            [
                {"score": 30, "weight": 2},
                {"score": 50, "weight": -5},
            ],
            threshold=30,
            weighted=True,
        )
        self.assertEqual(res["count"], 2)
        self.assertEqual(res["average"], 30.0)

    def test_handler13_no_mutation_and_dedupe(self):
        h = RuleHandler13()
        r1 = h.evaluate([{"score": 30, "tags": ["core", "alpha", "alpha"]}])
        r2 = h.evaluate([{"score": 30, "tags": ["beta"]}])
        self.assertEqual(r1["tags"], ["core", "group_1", "alpha"])
        self.assertEqual(r2["tags"], ["core", "group_1", "beta"])

    def test_handler22_weighted_average(self):
        h = RuleHandler22()
        res = h.evaluate(
            [
                {"score": 20, "weight": 3},
                {"score": 40, "weight": 1},
            ],
            weighted=True,
        )
        self.assertEqual(res["average"], 25.0)
PY

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
