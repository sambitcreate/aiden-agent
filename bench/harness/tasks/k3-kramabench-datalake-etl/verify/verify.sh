set -euo pipefail
test -z "$(git diff HEAD -- lake/)"
python3 grade.py
