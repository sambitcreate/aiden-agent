set -euo pipefail
python3 test_pipeline.py >/dev/null
python3 -m unittest test_hidden -v
