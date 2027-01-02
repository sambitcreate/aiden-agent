import { readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

// Linear-time patches for micromark@4.0.2, micromark-extension-gfm-table@2.1.1,
// and micromark-extension-gfm-autolink-literal@2.1.0 (reference: pingdotgg/t3code fe041fbc5).
// Remove or update when package-lock.json upgrades past these pinned versions.

export const EXPECTED_VERSIONS = {
  micromark: "4.0.2",
  "micromark-extension-gfm-table": "2.1.1",
  "micromark-extension-gfm-autolink-literal": "2.1.0",
};

const MICROMARK_LIB_BEFORE = `  /** @type {Resolver} */
  function resolveAllText(events, context) {
    let index = -1;
    /** @type {number | undefined} */
    let enter;

    // A rather boring computation (to merge adjacent \`data\` events) which
    // improves mm performance by 29%.
    while (++index <= events.length) {
      if (enter === undefined) {
        if (events[index] && events[index][1].type === "data") {
          enter = index;
          index++;
        }
      } else if (!events[index] || events[index][1].type !== "data") {
        // Don\u2019t do anything if there is one data token.
        if (index !== enter + 2) {
          events[enter][1].end = events[index - 1][1].end;
          events.splice(enter + 2, index - enter - 2);
          index = enter + 2;
        }
        enter = undefined;
      }
    }
    return extraResolver ? extraResolver(events, context) : events;
  }`;

const MICROMARK_LIB_AFTER = `  /** @type {Resolver} */
  function resolveAllText(events, context) {
    let read = 0;
    let write = 0;
    const length = events.length;

    // A rather boring computation (to merge adjacent \`data\` events) which
    // improves mm performance by 29%.
    while (read < length) {
      const event = events[read];
      if (event[1].type === "data") {
        let end = read + 2;
        while (end < length && events[end][1].type === "data") {
          end++;
        }
        if (end !== read + 2) {
          event[1].end = events[end - 1][1].end;
        }
        events[write++] = event;
        if (read + 1 < length) {
          events[write++] = events[read + 1];
        }
        read = end;
      } else {
        events[write++] = event;
        read++;
      }
    }
    events.length = write;
    return extraResolver ? extraResolver(events, context) : events;
  }`;

const MICROMARK_DEV_BEFORE = `  /** @type {Resolver} */
  function resolveAllText(events, context) {
    let index = -1
    /** @type {number | undefined} */
    let enter

    // A rather boring computation (to merge adjacent \`data\` events) which
    // improves mm performance by 29%.
    while (++index <= events.length) {
      if (enter === undefined) {
        if (events[index] && events[index][1].type === types.data) {
          enter = index
          index++
        }
      } else if (!events[index] || events[index][1].type !== types.data) {
        // Don\u2019t do anything if there is one data token.
        if (index !== enter + 2) {
          events[enter][1].end = events[index - 1][1].end
          events.splice(enter + 2, index - enter - 2)
          index = enter + 2
        }

        enter = undefined
      }
    }

    return extraResolver ? extraResolver(events, context) : events
  }`;

const MICROMARK_DEV_AFTER = `  /** @type {Resolver} */
  function resolveAllText(events, context) {
    let read = 0
    let write = 0
    const length = events.length

    // A rather boring computation (to merge adjacent \`data\` events) which
    // improves mm performance by 29%.
    while (read < length) {
      const event = events[read]
      if (event[1].type === types.data) {
        let end = read + 2
        while (end < length && events[end][1].type === types.data) {
          end++
        }
        if (end !== read + 2) {
          event[1].end = events[end - 1][1].end
        }
        events[write++] = event
        if (read + 1 < length) {
          events[write++] = events[read + 1]
        }
        read = end
      } else {
        events[write++] = event
        read++
      }
    }

    events.length = write
    return extraResolver ? extraResolver(events, context) : events
  }`;

const GFM_TABLE_LIB_REPLACEMENTS = [
  [
    `    this.map = [];
  }`,
    `    this.map = [];
    /**
     * Index from event position to entry in \`this.map\`.
     *
     * @type {Map<number, Change>}
     */
    this.byIndex = new Map();
  }`,
    "EditMap constructor",
  ],
  [
    `    // Truncate everything.
    this.map.length = 0;
  }`,
    `    // Truncate everything.
    this.map.length = 0;
    this.byIndex.clear();
  }`,
    "EditMap consume",
  ],
  [
    `function addImplementation(editMap, at, remove, add) {
  let index = 0;

  /* c8 ignore next 3 -- \`resolve\` is never called without tables, so without edits. */
  if (remove === 0 && add.length === 0) {
    return;
  }
  while (index < editMap.map.length) {
    if (editMap.map[index][0] === at) {
      editMap.map[index][1] += remove;

      // To do: before not used by tables, use when moving to micromark.
      // if (before) {
      //   add.push(...editMap.map[index][2])
      //   editMap.map[index][2] = add
      // } else {
      editMap.map[index][2].push(...add);
      // }

      return;
    }
    index += 1;
  }
  editMap.map.push([at, remove, add]);
}`,
    `function addImplementation(editMap, at, remove, add) {
  /* c8 ignore next 3 -- \`resolve\` is never called without tables, so without edits. */
  if (remove === 0 && add.length === 0) {
    return;
  }
  const existing = editMap.byIndex.get(at);
  if (existing !== undefined) {
    existing[1] += remove;
    existing[2].push(...add);
    return;
  }
  /** @type {Change} */
  const change = [at, remove, add];
  editMap.map.push(change);
  editMap.byIndex.set(at, change);
}`,
    "EditMap addImplementation",
  ],
];

const GFM_TABLE_DEV_REPLACEMENTS = [
  [
    `    this.map = []
  }`,
    `    this.map = []
    /**
     * Index from event position to entry in \`this.map\`.
     *
     * @type {Map<number, Change>}
     */
    this.byIndex = new Map()
  }`,
    "dev EditMap constructor",
  ],
  [
    `    // Truncate everything.
    this.map.length = 0
  }`,
    `    // Truncate everything.
    this.map.length = 0
    this.byIndex.clear()
  }`,
    "dev EditMap consume",
  ],
  [
    `function addImplementation(editMap, at, remove, add) {
  let index = 0

  /* c8 ignore next 3 -- \`resolve\` is never called without tables, so without edits. */
  if (remove === 0 && add.length === 0) {
    return
  }

  while (index < editMap.map.length) {
    if (editMap.map[index][0] === at) {
      editMap.map[index][1] += remove

      // To do: before not used by tables, use when moving to micromark.
      // if (before) {
      //   add.push(...editMap.map[index][2])
      //   editMap.map[index][2] = add
      // } else {
      editMap.map[index][2].push(...add)
      // }

      return
    }

    index += 1
  }

  editMap.map.push([at, remove, add])
}`,
    `function addImplementation(editMap, at, remove, add) {
  /* c8 ignore next 3 -- \`resolve\` is never called without tables, so without edits. */
  if (remove === 0 && add.length === 0) {
    return
  }

  const existing = editMap.byIndex.get(at)
  if (existing !== undefined) {
    existing[1] += remove
    existing[2].push(...add)
    return
  }

  /** @type {Change} */
  const change = [at, remove, add]
  editMap.map.push(change)
  editMap.byIndex.set(at, change)
}`,
    "dev EditMap addImplementation",
  ],
];

const GFM_AUTOLINK_LIB_BEFORE = `function previousUnbalanced(events) {
  let index = events.length;
  let result = false;
  while (index--) {
    const token = events[index][1];
    if ((token.type === 'labelLink' || token.type === 'labelImage') && !token._balanced) {
      result = true;
      break;
    }

    // If we\u2019ve seen this token, and it was marked as not having any unbalanced
    // bracket before it, we can exit.
    if (token._gfmAutolinkLiteralWalkedInto) {
      result = false;
      break;
    }
  }
  if (events.length > 0 && !result) {
    // Mark the last token as \u201cwalked into\u201d w/o finding
    // anything.
    events[events.length - 1][1]._gfmAutolinkLiteralWalkedInto = true;
  }
  return result;
}`;

const GFM_AUTOLINK_LIB_AFTER = `function previousUnbalanced(events) {
  let index = events.length;
  let open;
  while (index--) {
    const token = events[index][1];
    if ((token.type === 'labelLink' || token.type === 'labelImage') && !token._balanced) {
      open = token;
      break;
    }

    if (token._gfmAutolinkLiteralOpen && !token._gfmAutolinkLiteralOpen._balanced) {
      open = token._gfmAutolinkLiteralOpen;
      break;
    }

    // If we\u2019ve seen this token, and it was marked as not having any unbalanced
    // bracket before it, we can exit.
    if (token._gfmAutolinkLiteralWalkedInto) {
      break;
    }
  }
  if (events.length > 0) {
    if (open) {
      events[events.length - 1][1]._gfmAutolinkLiteralOpen = open;
    } else {
      // Mark the last token as \u201cwalked into\u201d w/o finding
      // anything.
      events[events.length - 1][1]._gfmAutolinkLiteralWalkedInto = true;
    }
  }
  return Boolean(open);
}`;

const GFM_AUTOLINK_DEV_BEFORE = `function previousUnbalanced(events) {
  let index = events.length
  let result = false

  while (index--) {
    const token = events[index][1]

    if (
      (token.type === 'labelLink' || token.type === 'labelImage') &&
      !token._balanced
    ) {
      result = true
      break
    }

    // If we\u2019ve seen this token, and it was marked as not having any unbalanced
    // bracket before it, we can exit.
    if (token._gfmAutolinkLiteralWalkedInto) {
      result = false
      break
    }
  }

  if (events.length > 0 && !result) {
    // Mark the last token as \u201cwalked into\u201d w/o finding
    // anything.
    events[events.length - 1][1]._gfmAutolinkLiteralWalkedInto = true
  }

  return result
}`;

const GFM_AUTOLINK_DEV_AFTER = `function previousUnbalanced(events) {
  let index = events.length
  let open

  while (index--) {
    const token = events[index][1]

    if (
      (token.type === 'labelLink' || token.type === 'labelImage') &&
      !token._balanced
    ) {
      open = token
      break
    }

    if (
      token._gfmAutolinkLiteralOpen &&
      !token._gfmAutolinkLiteralOpen._balanced
    ) {
      open = token._gfmAutolinkLiteralOpen
      break
    }

    // If we\u2019ve seen this token, and it was marked as not having any unbalanced
    // bracket before it, we can exit.
    if (token._gfmAutolinkLiteralWalkedInto) {
      break
    }
  }

  if (events.length > 0) {
    if (open) {
      events[events.length - 1][1]._gfmAutolinkLiteralOpen = open
    } else {
      // Mark the last token as \u201cwalked into\u201d w/o finding
      // anything.
      events[events.length - 1][1]._gfmAutolinkLiteralWalkedInto = true
    }
  }

  return Boolean(open)
}`;

export const PATCH_TARGETS = [
  {
    pkg: "micromark",
    expectedVersion: EXPECTED_VERSIONS.micromark,
    files: [
      {
        relativePath: path.join("lib", "initialize", "text.js"),
        replacements: [[MICROMARK_LIB_BEFORE, MICROMARK_LIB_AFTER, "micromark lib resolveAllText"]],
      },
      {
        relativePath: path.join("dev", "lib", "initialize", "text.js"),
        replacements: [[MICROMARK_DEV_BEFORE, MICROMARK_DEV_AFTER, "micromark dev resolveAllText"]],
      },
    ],
  },
  {
    pkg: "micromark-extension-gfm-table",
    expectedVersion: EXPECTED_VERSIONS["micromark-extension-gfm-table"],
    files: [
      {
        relativePath: path.join("lib", "edit-map.js"),
        replacements: GFM_TABLE_LIB_REPLACEMENTS,
      },
      {
        relativePath: path.join("dev", "lib", "edit-map.js"),
        replacements: GFM_TABLE_DEV_REPLACEMENTS,
      },
    ],
  },
  {
    pkg: "micromark-extension-gfm-autolink-literal",
    expectedVersion: EXPECTED_VERSIONS["micromark-extension-gfm-autolink-literal"],
    files: [
      {
        relativePath: path.join("lib", "syntax.js"),
        replacements: [
          [
            GFM_AUTOLINK_LIB_BEFORE,
            GFM_AUTOLINK_LIB_AFTER,
            "micromark-extension-gfm-autolink-literal lib previousUnbalanced",
          ],
        ],
      },
      {
        relativePath: path.join("dev", "lib", "syntax.js"),
        replacements: [
          [
            GFM_AUTOLINK_DEV_BEFORE,
            GFM_AUTOLINK_DEV_AFTER,
            "micromark-extension-gfm-autolink-literal dev previousUnbalanced",
          ],
        ],
      },
    ],
  },
];

function replaceExact(source, before, after, label) {
  const beforeCount = source.split(before).length - 1;
  const afterCount = source.split(after).length - 1;
  if (beforeCount === 1 && afterCount === 0) return source.replace(before, after);
  if (beforeCount === 0 && afterCount === 1) return source;
  throw new Error(`${label} changed unexpectedly; review the micromark linear-time patch.`);
}

export function patchTargetSource(source, replacements) {
  let result = source;
  for (const [before, after, label] of replacements) {
    result = replaceExact(result, before, after, label);
  }
  return result;
}

export async function patchMicromarkLinearTime(projectRoot) {
  const pendingWrites = [];

  for (const target of PATCH_TARGETS) {
    const packageRoot = path.join(projectRoot, "node_modules", target.pkg);
    const manifest = JSON.parse(await readFile(path.join(packageRoot, "package.json"), "utf8"));
    if (manifest.version !== target.expectedVersion) {
      throw new Error(
        `Expected ${target.pkg} ${target.expectedVersion}, received ${String(manifest.version)}. Review or retire the micromark linear-time patch before upgrading.`,
      );
    }

    for (const fileSpec of target.files) {
      const filePath = path.join(packageRoot, fileSpec.relativePath);
      const original = await readFile(filePath, "utf8");
      const patched = patchTargetSource(original, fileSpec.replacements);
      if (patched !== original) {
        pendingWrites.push({ filePath, patched });
      }
    }
  }

  for (const { filePath, patched } of pendingWrites) {
    await writeFile(filePath, patched);
  }

  if (pendingWrites.length > 0) {
    await rm(path.join(projectRoot, "node_modules", ".vite"), { recursive: true, force: true });
  }

  return { changed: pendingWrites.length > 0, patchedFiles: pendingWrites.length };
}

const invokedDirectly =
  process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (invokedDirectly) {
  const projectRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  patchMicromarkLinearTime(projectRoot)
    .then(({ changed }) => {
      console.log(
        changed
          ? "Applied micromark linear-time patches."
          : "Micromark linear-time patches are current.",
      );
    })
    .catch((error) => {
      console.error(error instanceof Error ? error.message : String(error));
      process.exitCode = 1;
    });
}
