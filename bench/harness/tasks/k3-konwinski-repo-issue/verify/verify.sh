set -euo pipefail
test -z "$(git diff HEAD -- tests/)"
python3 -m unittest discover -s tests -v
python3 test_hidden_konwinski.py
