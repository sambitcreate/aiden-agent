# Reference solution, applied in a workspace copy.
python3 - <<'PY'
p="src/case.js"; s=open(p).read()
s=s.replace('''    .replace(/([a-z0-9])([A-Z])/g, "$1-$2")''','''    .replace(/([A-Z]+)([A-Z][a-z])/g, "$1-$2")
    .replace(/([a-z0-9])([A-Z])/g, "$1-$2")''')
open(p,"w").write(s)
PY
cat > src/truncate.js <<'JS'
/**
 * Shortens text to at most `max` characters, ending with `suffix` when cut.
 * @example truncate("hello world", 8) // "hello w…"
 */
export function truncate(text, max, suffix = "…") {
  if (!(max >= 1)) throw new RangeError("truncate: max must be >= 1");
  if (text.length <= max) return text;
  if (max < suffix.length) return text.slice(0, max);
  return text.slice(0, max - suffix.length) + suffix;
}
JS
echo 'export { truncate } from "./truncate.js";' >> src/index.js
cat > src/truncate.test.js <<'JS'
import { test } from "node:test";
import assert from "node:assert/strict";
import { truncate } from "./truncate.js";
test("truncate", () => assert.equal(truncate("abcdef", 4), "abc…"));
JS
python3 - <<'PY'
p="CHANGELOG.md"; s=open(p).read()
s=s.replace("# Changelog\n\n","# Changelog\n\n## Unreleased\n\n- feat(truncate): shorten text with a suffix\n\n",1)
open(p,"w").write(s)
PY
