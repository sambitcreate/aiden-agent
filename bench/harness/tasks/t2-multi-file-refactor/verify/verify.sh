set -euo pipefail
node --test test/pipeline.test.js hidden.test.js
if grep -rnE "maxSteps|ABORTED" src/ test/; then
  echo "Found legacy maxSteps or ABORTED reference" >&2
  exit 1
fi
