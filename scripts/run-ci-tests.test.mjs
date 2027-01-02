import assert from "node:assert/strict";
import { mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import test from "node:test";
import { readRegistry } from "./ci-test-registry.mjs";
import { buildPlan, executePlan, parseArguments } from "./run-ci-tests.mjs";

// Fixture lanes run small Node scripts instead of tsx so the runner's
// scheduling is observable without the real suites.
function fixturePlan(directory, { failLane, failPrerequisite, overlapPrerequisites = false } = {}) {
  const log = path.join(directory, "events.log");
  const script = (name, { waitFor, fail } = {}) => [
    process.execPath,
    "-e",
    `const fs = require("node:fs");
     fs.appendFileSync(${JSON.stringify(log)}, "start ${name}\\n");
     const until = Date.now() + 5000;
     const ready = () => ${waitFor ? `fs.readFileSync(${JSON.stringify(log)}, "utf8").includes("start ${waitFor}")` : "true"};
     const finish = () => { fs.appendFileSync(${JSON.stringify(log)}, "end ${name}\\n"); process.exit(${fail ? 1 : 0}); };
     const poll = () => ready() ? finish() : Date.now() > until ? process.exit(2) : setTimeout(poll, 10);
     poll();`,
  ];
  const lane = (name, other) => ({
    id: `${name}:tests`,
    lane: name,
    files: [],
    // Each lane waits until the other has started, so serial execution exits 2.
    command: script(name, { waitFor: other, fail: failLane === name }),
  });
  return {
    log,
    plan: {
      lanes: [],
      // With overlapPrerequisites, each helper build waits until the other has
      // started, so building them one at a time exits 2.
      prerequisites: overlapPrerequisites
        ? [
            {
              id: "helper",
              command: script("prerequisite helper", {
                waitFor: "prerequisite helper-test",
                fail: failPrerequisite === "helper",
              }),
            },
            {
              id: "helper-test",
              command: script("prerequisite helper-test", {
                waitFor: "prerequisite helper\\n",
                fail: failPrerequisite === "helper-test",
              }),
            },
          ]
        : [{ id: "helper", command: script("prerequisite") }],
      preserved: [{ id: "browser", kind: "browser", command: script("preserved") }],
      unitCommands: [lane("alpha", "beta"), lane("beta", "alpha")],
    },
  };
}

async function withDirectory(run) {
  const directory = await mkdtemp(path.join(os.tmpdir(), "aiden-ci-runner-"));
  try {
    return await run(directory);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

const events = async (log) => (await readFile(log, "utf8")).trim().split("\n");

test("parallel mode overlaps lanes after prerequisites and before preserved commands", async () => {
  await withDirectory(async (directory) => {
    const { log, plan } = fixturePlan(directory);
    await executePlan(plan, parseArguments(["--parallel"]));
    const order = await events(log);
    assert.equal(order[0], "start prerequisite");
    assert.equal(order[1], "end prerequisite");
    assert.deepEqual(order.slice(-2), ["start preserved", "end preserved"]);
    assert.deepEqual(
      order
        .slice(2, -2)
        .filter((event) => event.startsWith("start"))
        .toSorted(),
      ["start alpha", "start beta"],
    );
  });
});

test("a failing lane fails the run without skipping its sibling or running preserved commands", async () => {
  await withDirectory(async (directory) => {
    const { log, plan } = fixturePlan(directory, { failLane: "alpha" });
    await assert.rejects(
      executePlan(plan, parseArguments(["--parallel"])),
      /alpha:tests exited with status 1/u,
    );
    const order = await events(log);
    assert.ok(order.includes("end beta"), "the sibling lane still finishes");
    assert.ok(!order.includes("start preserved"));
  });
});

test("parallel mode builds prerequisites concurrently and starts no lane until all are built", async () => {
  await withDirectory(async (directory) => {
    const { log, plan } = fixturePlan(directory, { overlapPrerequisites: true });
    await executePlan(plan, parseArguments(["--parallel"]));
    const order = await events(log);
    assert.deepEqual(order.slice(0, 2).toSorted(), [
      "start prerequisite helper",
      "start prerequisite helper-test",
    ]);
    assert.deepEqual(order.slice(2, 4).toSorted(), [
      "end prerequisite helper",
      "end prerequisite helper-test",
    ]);
    assert.ok(order.slice(4).every((event) => !event.includes("prerequisite")));
    assert.ok(order.includes("end alpha") && order.includes("end beta"));
  });
});

test("a failing prerequisite fails the run after its sibling finishes, before any lane starts", async () => {
  await withDirectory(async (directory) => {
    const { log, plan } = fixturePlan(directory, {
      overlapPrerequisites: true,
      failPrerequisite: "helper-test",
    });
    await assert.rejects(
      executePlan(plan, parseArguments(["--parallel"])),
      (error) =>
        /prerequisite:helper-test exited with status 1/u.test(error.message) &&
        !/prerequisite:helper exited/u.test(error.message),
    );
    const order = await events(log);
    assert.ok(order.includes("end prerequisite helper"), "the sibling prerequisite still finishes");
    assert.ok(!order.includes("start alpha") && !order.includes("start beta"));
  });
});

test("without --parallel, prerequisites still run one at a time", async () => {
  await withDirectory(async (directory) => {
    const { log, plan } = fixturePlan(directory, { overlapPrerequisites: true });
    // Each helper waits for the other to start, so a serial run fails the first one.
    await assert.rejects(
      executePlan(plan, parseArguments([])),
      /prerequisite:helper exited with status 2/u,
    );
    assert.deepEqual(await events(log), ["start prerequisite helper"]);
  });
});

// A real node:test file in a one-lane plan, with the runner's output captured.
async function runFixtureLane(directory, source) {
  // node:test reports the resolved path (macOS's tmpdir is under the /var -> /private/var link).
  const file = path.join(await realpath(directory), "fixture.test.mjs");
  await writeFile(file, source);
  const plan = buildPlan(
    { lanes: [{ name: "fixture", files: [file] }], prerequisites: [], preserved: [] },
    parseArguments(["--lane", "fixture", "--parallel"]),
  );
  const output = [];
  const write = process.stdout.write;
  const log = console.log;
  // This file runs under node --test, whose marker would make the lane's own run skip its files.
  const context = process.env.NODE_TEST_CONTEXT;
  delete process.env.NODE_TEST_CONTEXT;
  process.stdout.write = (chunk) => output.push(String(chunk)) > 0;
  console.log = (...parts) => output.push(`${parts.join(" ")}\n`);
  try {
    const result = await executePlan(
      plan,
      parseArguments(["--lane", "fixture", "--parallel"]),
    ).then(
      () => "passed",
      (error) => error.message,
    );
    return { result, file, output: output.join("") };
  } finally {
    process.stdout.write = write;
    console.log = log;
    if (context !== undefined) process.env.NODE_TEST_CONTEXT = context;
  }
}

test("a failed lane ends by listing each failed test with its file, line and error", async () => {
  await withDirectory(async (directory) => {
    const { result, file, output } = await runFixtureLane(
      directory,
      [
        'import assert from "node:assert/strict";',
        'import test from "node:test";',
        'test("the fixture that passes", () => {});',
        'test("the fixture that fails", () => {',
        '  assert.equal(1 + 1, 3, "the sum the digest quotes");',
        "});",
      ].join("\n"),
    );
    assert.match(result, /fixture:tests exited with status 1/u);
    const digest = output.slice(output.lastIndexOf("Failed tests in fixture:tests:"));
    assert.ok(
      digest.startsWith("Failed tests in fixture:tests:"),
      "the list comes after the lane's own output",
    );
    assert.match(digest, /not ok the fixture that fails/u);
    assert.ok(digest.includes(`at ${file}:4:1`), "it names where the test is");
    assert.match(digest, /the sum the digest quotes/u);
    assert.doesNotMatch(digest, /the fixture that passes/u);
  });
});

test("a lane that passes lists no failed tests", async () => {
  await withDirectory(async (directory) => {
    const { result, output } = await runFixtureLane(
      directory,
      'import test from "node:test";\ntest("the fixture that passes", () => {});\n',
    );
    assert.equal(result, "passed");
    assert.doesNotMatch(output, /Failed tests in/u);
  });
});

test("related unit selection keeps only reachable files in a lane", () => {
  const registry = {
    lanes: [
      {
        name: "one",
        files: ["main/services/x.test.ts", "main/services/other.test.ts"],
        prerequisites: [],
        preserved: [],
      },
    ],
    prerequisites: [],
    preserved: [],
  };
  const plan = buildPlan(registry, {
    ...parseArguments(["--lane", "one"]),
    selection: { unit: { mode: "related", files: ["main/services/x.test.ts"] } },
  });
  assert.deepEqual(plan.unitCommands[0].files, ["main/services/x.test.ts"]);
  const empty = buildPlan(registry, {
    ...parseArguments(["--lane", "one"]),
    selection: { unit: { mode: "related", files: ["renderer/other.test.ts"] } },
  });
  assert.deepEqual(empty.unitCommands, []);
});

test("the default plan runs each unit file once across lanes", () => {
  const registry = {
    lanes: [
      {
        name: "one",
        files: ["a.test.ts", "b.test.ts"],
        prerequisites: ["build"],
        preserved: ["mode"],
      },
      { name: "two", files: ["c.test.ts"], prerequisites: ["build"], preserved: [] },
    ],
    prerequisites: [{ id: "build", command: ["node", "build.mjs"] }],
    preserved: [{ id: "mode", command: ["npm", "run", "test:mode"] }],
  };
  const plan = buildPlan(registry, parseArguments(["--parallel"]));
  assert.deepEqual(plan.unitCommands.flatMap((command) => command.files).toSorted(), [
    "a.test.ts",
    "b.test.ts",
    "c.test.ts",
  ]);
  assert.deepEqual(
    plan.prerequisites.map((entry) => entry.id),
    ["build"],
  );
  assert.deepEqual(
    plan.preserved.map((entry) => entry.id),
    ["mode"],
  );
});

test("parallel mode overlaps independent preserved commands after unit commands and waits for siblings on failure", async () => {
  await withDirectory(async (directory) => {
    const log = path.join(directory, "events.log");
    const script = (name, { waitFor, fail } = {}) => [
      process.execPath,
      "-e",
      `const fs = require("node:fs");
       fs.appendFileSync(${JSON.stringify(log)}, "start ${name}\\n");
       const until = Date.now() + 5000;
       const ready = () => ${waitFor ? `fs.readFileSync(${JSON.stringify(log)}, "utf8").includes("start ${waitFor}")` : "true"};
       const finish = () => { fs.appendFileSync(${JSON.stringify(log)}, "end ${name}\\n"); process.exit(${fail ? 1 : 0}); };
       const poll = () => ready() ? finish() : Date.now() > until ? process.exit(2) : setTimeout(poll, 10);
       poll();`,
    ];
    const plan = {
      lanes: [],
      prerequisites: [],
      unitCommands: [{ id: "lane:tests", lane: "lane", files: [], command: script("unit") }],
      preserved: [
        {
          id: "first",
          kind: "native",
          command: script("preserved first", { waitFor: "preserved second" }),
        },
        {
          id: "second",
          kind: "rust",
          command: script("preserved second", { waitFor: "preserved first\\n" }),
        },
      ],
    };
    await executePlan(plan, parseArguments(["--lane", "lane", "--parallel"]));
    const order = await events(log);
    assert.deepEqual(order.slice(0, 2), ["start unit", "end unit"]);
    assert.deepEqual(order.slice(2, 4).toSorted(), [
      "start preserved first",
      "start preserved second",
    ]);
    assert.deepEqual(order.slice(4, 6).toSorted(), ["end preserved first", "end preserved second"]);
  });

  await withDirectory(async (directory) => {
    const log = path.join(directory, "events.log");
    const script = (name, { waitFor, fail } = {}) => [
      process.execPath,
      "-e",
      `const fs = require("node:fs");
       fs.appendFileSync(${JSON.stringify(log)}, "start ${name}\\n");
       const until = Date.now() + 5000;
       const ready = () => ${waitFor ? `fs.readFileSync(${JSON.stringify(log)}, "utf8").includes("start ${waitFor}")` : "true"};
       const finish = () => { fs.appendFileSync(${JSON.stringify(log)}, "end ${name}\\n"); process.exit(${fail ? 1 : 0}); };
       const poll = () => ready() ? finish() : Date.now() > until ? process.exit(2) : setTimeout(poll, 10);
       poll();`,
    ];
    const plan = {
      lanes: [],
      prerequisites: [],
      unitCommands: [],
      preserved: [
        {
          id: "first",
          kind: "native",
          command: script("preserved first", { waitFor: "preserved second", fail: true }),
        },
        {
          id: "second",
          kind: "rust",
          command: script("preserved second", { waitFor: "preserved first\\n" }),
        },
      ],
    };
    await assert.rejects(
      executePlan(plan, parseArguments(["--parallel"])),
      /preserved:first exited with status 1/u,
    );
    const order = await events(log);
    assert.ok(order.includes("end preserved second"), "the sibling preserved suite still finishes");
  });

  await withDirectory(async (directory) => {
    const log = path.join(directory, "events.log");
    const script = (name, waitFor) => [
      process.execPath,
      "-e",
      `const fs = require("node:fs");
       fs.appendFileSync(${JSON.stringify(log)}, "start ${name}\\n");
       const until = Date.now() + 200;
       const ready = () => fs.readFileSync(${JSON.stringify(log)}, "utf8").includes("start ${waitFor}");
       const finish = () => { fs.appendFileSync(${JSON.stringify(log)}, "end ${name}\\n"); process.exit(0); };
       const poll = () => ready() ? finish() : Date.now() > until ? process.exit(2) : setTimeout(poll, 10);
       poll();`,
    ];
    const plan = {
      lanes: [],
      prerequisites: [],
      unitCommands: [],
      preserved: [
        { id: "first", kind: "native", command: script("preserved first", "preserved second") },
        { id: "second", kind: "rust", command: script("preserved second", "preserved first\\n") },
      ],
    };
    await assert.rejects(
      executePlan(plan, parseArguments([])),
      /preserved:first exited with status 2/u,
    );
    assert.deepEqual(await events(log), ["start preserved first"]);
  });
});

test("the real registry schedules every build and preserved command exactly once", () => {
  const registry = readRegistry();
  const counts = (entries) => {
    const tally = new Map();
    for (const entry of entries)
      tally.set(JSON.stringify(entry.command), (tally.get(JSON.stringify(entry.command)) ?? 0) + 1);
    return [...tally.values()];
  };
  for (const argumentsList of [
    [],
    ["--parallel"],
    ["--lane", "core-git"],
    ["--lane", "runtime-subagents"],
    ["--lane", "runtime-bots"],
    ["--lane", "renderer-components"],
    ["--lane", "renderer-ui"],
    ["--lane", "renderer-other"],
    ["--lane", "cli-unit"],
    ["--lane", "macos"],
  ]) {
    const plan = buildPlan(registry, parseArguments(argumentsList));
    const label = argumentsList.join(" ") || "default";
    assert.ok(
      counts(plan.prerequisites).every((count) => count === 1),
      `${label}: a prerequisite runs more than once`,
    );
    assert.ok(
      counts(plan.preserved).every((count) => count === 1),
      `${label}: a preserved command runs more than once`,
    );
    const required = new Set([
      ...plan.lanes.flatMap((lane) => lane.prerequisites ?? []),
      ...plan.preserved.flatMap((entry) => entry.requires ?? []),
    ]);
    assert.deepEqual(
      plan.prerequisites.map((entry) => entry.id).toSorted(),
      [...required].toSorted(),
      label,
    );
  }
});

test("cli-unit skips cli-package when packages/cli is unreachable and keeps it when reachable or forced", () => {
  const registry = readRegistry();
  const unreachable = buildPlan(registry, {
    ...parseArguments(["--lane", "cli-unit"]),
    selection: {
      unit: { mode: "related", files: ["renderer/lib/chat-message-queue.test.ts"] },
      cli: { run: false, reason: "unreachable" },
    },
  });
  assert.deepEqual(unreachable.unitCommands, []);
  assert.deepEqual(unreachable.preserved, []);

  for (const [label, selection] of [
    [
      "reachable-pr",
      { unit: { mode: "related", files: [] }, cli: { run: true, reason: "related" } },
    ],
    ["forced-full", { unit: { mode: "all", files: [] }, cli: { run: true, reason: "push" } }],
    ["no-selection", null],
  ]) {
    const plan = buildPlan(registry, {
      ...parseArguments(["--lane", "cli-unit"]),
      selection,
    });
    assert.ok(
      plan.preserved.some((entry) => entry.id === "cli-package"),
      label,
    );
  }

  const explicitPreserved = buildPlan(registry, {
    ...parseArguments(["--lane", "cli-unit", "--preserved", "cli-package"]),
    selection: {
      unit: { mode: "related", files: [] },
      cli: { run: false, reason: "unreachable" },
    },
  });
  assert.deepEqual(
    explicitPreserved.preserved.map((entry) => entry.id),
    ["cli-package"],
  );

  const rendererOther = buildPlan(registry, {
    ...parseArguments(["--lane", "renderer-other"]),
    selection: {
      unit: { mode: "related", files: ["renderer/lib/chat-message-queue.test.ts"] },
      cli: { run: false, reason: "unreachable" },
    },
  });
  assert.deepEqual(
    rendererOther.preserved.map((entry) => entry.id),
    ["ios-release-policy"],
  );
});
