/* global process */
// Reference shots (master plan 5.3, design.md 3.9): renders the React component sink and
// per-package stories in headless Playwright Chromium (never a window) through Vite on
// 127.0.0.1, under the golden render contract, and writes for every story and variant
//   rust/parity/reference/<shard>/<story>/<variant>/{reference.png, rects.json, tree.json}
//
//   node rust/tools/reference-shots/run.mjs [--shard design] [--story KEY] [--variant aiden-light-14] [--milestone v0.2]
//
// The design shard captures cases of `component-sink.html` (one long page) in every contract
// variant (lib/design-sink.mjs). Every other shard serves
// `/__reference-story.html?shard=&story=&path=` (lib/story-host.tsx) once per story, size and
// variant: Aiden light and dark at UI size 14, named `aiden-<light|dark>-14[-<W>x<H>]` (the size
// suffix only when the story's manifest lists `sizes`), the variant names `aiden-rune-test`
// goldens read (lib/stories.mjs). A story capture fails on an unhandled IPC channel, a React or
// route error, an error view or alert the story does not expect, a zero-size story root, or any
// request off 127.0.0.1.
//
// Run from the repo root. Never downloads anything: Playwright's Chromium must already be
// installed (`npx playwright install chromium` is the developer's call, not this tool's).

import { parseArgs } from "node:util";

import { runDesignShard } from "./lib/design-sink.mjs";
import { runStoryShard } from "./lib/stories.mjs";

const { values: args } = parseArgs({
  options: {
    shard: { type: "string", default: "design" },
    story: { type: "string" },
    variant: { type: "string" },
    milestone: { type: "string", default: "v0.2" },
  },
});

if (args.shard === "design") await runDesignShard(args);
else await runStoryShard(args);
process.exitCode = 0;
