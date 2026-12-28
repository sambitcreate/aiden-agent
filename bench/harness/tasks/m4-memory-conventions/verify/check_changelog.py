import re, sys
s = open("CHANGELOG.md").read()
first = re.search(r"^## ", s, re.M)
m = re.search(r"^## Unreleased[ \t]*\n(.*?)(?=^## |\Z)", s, re.M | re.S)
ok = bool(m and first and first.start() == m.start() and re.search(r"^- feat\(truncate\): \S", m.group(1), re.M))
sys.exit(0 if ok else 1)
