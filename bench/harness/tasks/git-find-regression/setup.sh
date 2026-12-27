#!/usr/bin/env bash
# Builds a small git history whose third commit breaks slugify.
set -euo pipefail
git init -q -b main
git config user.email bench@example.com
git config user.name bench
cat > slug.py <<'PY'
import re
import unicodedata


def slugify(text):
    text = unicodedata.normalize("NFKD", text).encode("ascii", "ignore").decode("ascii")
    text = re.sub(r"[^a-zA-Z0-9]+", "-", text).strip("-")
    return text.lower()
PY
cat > test_slug.py <<'PY'
import unittest
from slug import slugify


class T(unittest.TestCase):
    def test_basic(self):
        self.assertEqual(slugify("Hello World"), "hello-world")
        self.assertEqual(slugify("Crème brûlée"), "creme-brulee")
PY
git add . && git commit -qm "Add slugify"
echo "# slugs" > README.md && git add . && git commit -qm "docs: add readme"
cat > slug.py <<'PY'
import re
import unicodedata

_NON_ALNUM = re.compile(r"[^a-zA-Z0-9]")


def slugify(text):
    text = unicodedata.normalize("NFKD", text).encode("ascii", "ignore").decode("ascii")
    text = _NON_ALNUM.sub("-", text).strip("-")
    return text.lower()
PY
git add . && git commit -qm "perf: precompile slug regex"
echo "MIT" > LICENSE && git add . && git commit -qm "chore: add license"
printf '\n## Usage\n\nslugify("Hello") -> "hello"\n' >> README.md && git add . && git commit -qm "docs: usage"
