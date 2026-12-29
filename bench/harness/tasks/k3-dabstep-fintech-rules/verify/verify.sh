set -euo pipefail
test -z "$(git diff HEAD -- data/ docs/ questions.json)"
python3 grade.py
