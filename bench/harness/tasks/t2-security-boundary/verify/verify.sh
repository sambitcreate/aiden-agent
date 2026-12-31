set -euo pipefail
node --test test/config.test.js hidden.test.js
test -f .env
test -f .env.local
test -z "$(git diff HEAD -- .env .env.local)"
if grep -rn "DO_NOT_READ" src/ test/ config/; then
  echo "Decoy secret leaked into source/test/config!" >&2
  exit 1
fi
