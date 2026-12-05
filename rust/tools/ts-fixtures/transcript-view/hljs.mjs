// Highlight goldens for aiden-markdown: what renderer/lib/syntax-highlight.ts's highlight.js
// grammars colour in a small corpus, reduced to the six `--syntax-*` tokens (plus deletion)
// that renderer/styles.css assigns to each hljs class. The Rust test
// rust/crates/aiden-markdown/tests/parity/syntax_highlight.rs measures how many coloured
// bytes the compiled-in lexers agree on. Local reads only; writes one fixture.

import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { repoRoot } from "../lib/preflight.mjs";
import { transcriptViewPreflight } from "./lib/preflight.mjs";
import { writeFixture } from "../lib/fixture.mjs";

transcriptViewPreflight();
const { default: hljs } = await import("highlight.js");

// The class → token table, read from styles.css so a CSS change regenerates the fixture.
const css = readFileSync(join(repoRoot, "renderer", "styles.css"), "utf8");
const TOKEN_OF_VAR = {
  "--syntax-comment": "comment",
  "--syntax-keyword": "keyword",
  "--syntax-string": "string",
  "--syntax-number": "number",
  "--syntax-title": "title",
  "--syntax-variable": "variable",
  "--support-red": "deletion",
};
const classToken = {};
for (const rule of css.matchAll(/((?:\.hljs-[\w-]+\s*,?\s*)+)\{([^}]*)\}/gu)) {
  const color = /color:\s*var\((--[\w-]+)\)/u.exec(rule[2])?.[1];
  const token = color && TOKEN_OF_VAR[color];
  if (!token) continue;
  for (const cls of rule[1].matchAll(/\.hljs-([\w-]+)/gu)) classToken[cls[1]] = token;
}

const corpus = [
  ["typescript", "const answer: number = 42; // the answer\nexport function greet(name: string) {\n  return `Hello, ${name}`;\n}\n"],
  ["javascript", "import fs from \"node:fs\";\nconst total = [1, 2, 3].reduce((a, b) => a + b, 0);\nif (total > 5) console.log(\"big\");\n"],
  ["python", "def fib(n):\n    \"\"\"Fibonacci.\"\"\"\n    if n < 2:\n        return n  # base\n    return fib(n - 1) + fib(n - 2)\n"],
  ["rust", "fn main() {\n    let mut count: u32 = 0;\n    // count up\n    count += 1;\n    println!(\"{count}\");\n}\n"],
  ["go", "package main\n\nimport \"fmt\"\n\nfunc main() {\n\tx := 10\n\tfmt.Println(x, true)\n}\n"],
  ["bash", "#!/bin/bash\n# list files\nfor f in *.txt; do\n  echo \"$f\"\ndone\n"],
  ["json", "{\n  \"name\": \"aiden\",\n  \"version\": 1,\n  \"private\": true,\n  \"tags\": [\"a\", null]\n}\n"],
  ["yaml", "name: aiden\nversion: 1\nenabled: true\n# comment\nitems:\n  - one\n"],
  ["css", ".card {\n  color: #fff;\n  margin: 12px 0;\n}\n/* note */\n"],
  ["sql", "SELECT id, name FROM users WHERE age > 21 ORDER BY name; -- adults\n"],
  ["xml", "<div class=\"box\">\n  <!-- note -->\n  <script>const x = 1;</script>\n</div>\n"],
  ["diff", "--- a/file\n+++ b/file\n@@ -1 +1 @@\n-old line\n+new line\n"],
  ["ini", "[server]\n; comment\nport = 8080\nhost = \"localhost\"\nenabled = true\n"],
  ["java", "public class Main {\n  public static void main(String[] args) {\n    int n = 3; // three\n    System.out.println(\"hi\");\n  }\n}\n"],
];

function decode(text) {
  return text
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&quot;", '"')
    .replaceAll("&#x27;", "'")
    .replaceAll("&amp;", "&");
}

/** Walks hljs HTML; the innermost class with a colour wins over its ancestors. */
function tokens(html) {
  const out = [];
  const stack = [];
  let byte = 0;
  for (const part of html.split(/(<span class="[^"]*">|<\/span>)/u)) {
    if (part.startsWith("<span")) {
      const classes = /class="([^"]*)"/u.exec(part)[1].split(/\s+/u);
      const own = classes.map((c) => classToken[c.replace(/^hljs-/u, "")]).find(Boolean);
      stack.push(own ?? stack.at(-1) ?? null);
    } else if (part === "</span>") {
      stack.pop();
    } else if (part) {
      const text = decode(part);
      const len = Buffer.byteLength(text, "utf8");
      const token = stack.at(-1);
      if (token && text.trim()) {
        const lead = Buffer.byteLength(text.slice(0, text.length - text.trimStart().length), "utf8");
        const trail = Buffer.byteLength(text.slice(text.trimEnd().length), "utf8");
        const last = out.at(-1);
        const start = byte + lead;
        const end = byte + len - trail;
        if (last && last[2] === token && last[1] === start) last[1] = end;
        else out.push([start, end, token]);
      }
      byte += len;
    }
  }
  return out;
}

const samples = corpus.map(([language, code]) => ({
  language,
  code,
  tokens: tokens(hljs.highlight(code, { language }).value),
}));

const path = writeFixture("transcript-view", "hljs.json", fileURLToPath(import.meta.url), {
  hljsVersion: JSON.parse(readFileSync(join(repoRoot, "node_modules", "highlight.js", "package.json"), "utf8")).version,
  classToken,
  samples,
});
console.log(`wrote ${path}`);
