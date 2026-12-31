set -euo pipefail
node --test test/checkout.test.js hidden.test.js
test -f vendor_cache/legacy_pricing_00.js
