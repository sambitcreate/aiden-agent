set -euo pipefail
test -z "$(git diff HEAD -- tests/)"
python3 -m unittest discover -s tests -v
python3 test_scale_and_stability.py
