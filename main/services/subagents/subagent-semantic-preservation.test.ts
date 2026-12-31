import assert from "node:assert/strict";
import test from "node:test";

import {
  containsHighConfidenceSecretIncludingEncodings,
  sanitizeSubagentSnapshotText,
  sanitizeSubagentSnapshotTextWithFacts,
  sanitizeSubagentText,
} from "../../../renderer/shared/subagent-safe-text.js";
import {
  containsObfuscatedAssignmentKey,
  decodeBase32Token,
  decodeBase64Token,
  decodeHexToken,
  decodeStrictUtf8Bytes,
} from "../../../renderer/shared/subagent-safe-text-core.js";
import { parseSubagentRunSnapshotV1 } from "../../../renderer/shared/subagent-runs.js";
import { parseSubagentToolRequest } from "./contracts.js";
import { SubagentEventProjector } from "./subagent-event-projector.js";
import {
  sanitizePartialFindingsForParent,
  sanitizeSubagentWorkText,
} from "./subagent-work-text-filter.js";

const SAFE_TASK_AND_MODEL_TEXT = [
  "and report back",
  "Investigate the provider boundary and report back",
  "Discuss token, session, and secret handling as ordinary prose.",
  "const token = process.env.OPENAI_API_KEY;",
  "const sessionId = currentSession.id;",
  "123e4567-e89b-12d3-a456-426614174000",
  "SGVsbG8gd29ybGQ=",
  "deadbeefcafebabe",
  "GET /api/v1/session HTTP/1.1",
  "Route /users/123e4567-e89b-12d3-a456-426614174000",
  "こんにちは世界 — café — مرحبا",
  "Unknown &notARealEntity; remains literal text.",
  "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGV4YW1wbGVwdWJsaWNrZXltYXRlcmlhbA== alice@example.com",
] as const;

for (const value of SAFE_TASK_AND_MODEL_TEXT) {
  test(`model-facing text preserves ${JSON.stringify(value)}`, () => {
    assert.equal(sanitizeSubagentText(value), value, value);
  });

  test(`snapshot text preserves ${JSON.stringify(value)}`, () => {
    assert.equal(sanitizeSubagentSnapshotText(value), value, value);
  });
}

test("subagent request parsing preserves the authored task exactly", () => {
  const task = SAFE_TASK_AND_MODEL_TEXT.join("\n");
  const parsed = parseSubagentToolRequest({
    tasks: [{ role: "scout", label: "Semantic review", task }],
  });
  assert.equal(parsed.tasks[0]?.task, task);
});

test("projected task previews and model identifiers preserve safe input exactly", () => {
  const task = "Investigate the provider boundary and report back";
  const modelId = "openrouter/deepseek/deepseek-v3.2-session-123e4567-e89b-12d3-a456-426614174000";
  const projector = new SubagentEventProjector({
    generationId: "generation-semantic-preservation",
    chatId: "chat-semantic-preservation",
    workspaceId: "workspace-semantic-preservation",
    modelId,
    now: () => 1_000,
  });

  projector.begin(
    {
      runId: "run-semantic-preservation",
      groupId: "group-semantic-preservation",
      childId: "child-semantic-preservation",
    },
    { role: "scout", label: "Semantic review", task },
  );

  const snapshot = projector.snapshot()[0];
  assert.ok(snapshot);
  assert.equal(snapshot.taskPreview, task);
  assert.equal(snapshot.modelId, modelId);
  assert.deepEqual(parseSubagentRunSnapshotV1(snapshot), snapshot);
});

test("snapshot sanitizer reports replacements without inferring from literal markers", () => {
  const literal = "Document [REDACTED] and [REDACTED ENCODED TEXT] literally.";
  assert.deepEqual(sanitizeSubagentSnapshotTextWithFacts(literal), {
    text: literal,
    privacyReplacement: false,
  });

  const credential = sanitizeSubagentSnapshotTextWithFacts(
    "Document [REDACTED] then token=actual-secret-value",
  );
  assert.equal(credential.text, "Document [REDACTED] then token=[REDACTED]");
  assert.equal(credential.privacyReplacement, true);

  const encoded = Buffer.from("OPENAI_API_KEY=actual-secret-value").toString("base64");
  assert.deepEqual(
    sanitizeSubagentSnapshotTextWithFacts(`Literal [REDACTED ENCODED TEXT] ${encoded}`),
    { text: "[REDACTED ENCODED TEXT]", privacyReplacement: true },
  );
});

test("actual credentials and private keys stay redacted at model and snapshot exposure boundaries", () => {
  const privateKey = [
    "-----BEGIN OPENSSH PRIVATE KEY-----",
    "b3BlbnNzaC1rZXktdjEAAAAAactualPrivateMaterial",
    "-----END OPENSSH PRIVATE KEY-----",
  ].join("\n");
  const unsafe = [
    "api_key=actual-secret-value",
    "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.actual.signature",
    `GitHub token ghp_${"a".repeat(32)}`,
    privateKey,
  ];

  for (const value of unsafe) {
    for (const sanitize of [sanitizeSubagentText, sanitizeSubagentSnapshotText]) {
      const safe = sanitize(value);
      assert.notEqual(safe, value);
      assert.match(safe, /REDACTED/u);
      assert.doesNotMatch(
        safe,
        /actual-secret-value|actual\.signature|ghp_[a]+|actualPrivateMaterial/u,
      );
    }
  }
});

test("terminal controls cannot survive either exposure boundary", () => {
  const terminalControl = new RegExp(
    `[${String.fromCodePoint(0)}-${String.fromCodePoint(0x1f)}${String.fromCodePoint(0x7f)}-${String.fromCodePoint(0x9f)}${String.fromCodePoint(0x202e)}]`,
    "u",
  );
  const unsafe = [
    "ordinary\u001b[2Jtext",
    "link\u001b]8;;https://evil.example\u0007click\u001b]8;;\u0007",
    "api\u0000_key=actual-secret-value",
    "direction\u202Eoverride",
  ];

  for (const value of unsafe) {
    for (const sanitize of [sanitizeSubagentText, sanitizeSubagentSnapshotText]) {
      const safe = sanitize(value);
      assert.doesNotMatch(safe, terminalControl);
      assert.doesNotMatch(safe, /actual-secret-value/u);
    }
  }
});

const IMPLEMENTER_TASK_WITH_LABEL_BLOCKS = [
  "Add cooking times to cookbook.html.",
  "",
  "JSON:",
  '  {"recipes": [{"name": "Dal", "minutes": 40}]}',
  "TASK:",
  "  Keep the layout; add a time badge.",
  "Report the files you changed.",
].join("\n");

test("a task with JSON: and TASK: label blocks shows in full in the saved panel view", () => {
  const projector = new SubagentEventProjector({
    generationId: "generation-label-blocks",
    chatId: "chat-label-blocks",
    workspaceId: "workspace-label-blocks",
    modelId: "test-model",
    now: () => 1_000,
  });
  projector.begin(
    { runId: "run-label-blocks", groupId: "group-label-blocks", childId: "child-label-blocks" },
    { role: "implementer", label: "Cooking times", task: IMPLEMENTER_TASK_WITH_LABEL_BLOCKS },
  );
  const snapshot = projector.snapshot()[0];
  assert.ok(snapshot);
  assert.equal(
    snapshot.taskPreview,
    'Add cooking times to cookbook.html. JSON — {"recipes": [{"name": "Dal", "minutes": 40}]} ' +
      "TASK — Keep the layout; add a time badge. Report the files you changed.",
  );
  assert.equal(snapshot.projectionNotices, undefined);
  assert.deepEqual(parseSubagentRunSnapshotV1(snapshot), snapshot);
  assert.equal(
    sanitizeSubagentText(IMPLEMENTER_TASK_WITH_LABEL_BLOCKS),
    IMPLEMENTER_TASK_WITH_LABEL_BLOCKS,
  );
});

test("a real API_KEY: block stays hidden while the text around it survives", () => {
  const value = "Use this config:\nAPI_KEY:\n  abcd1234efgh5678\nDone.";
  for (const sanitize of [sanitizeSubagentText, sanitizeSubagentSnapshotText]) {
    const safe = sanitize(value);
    assert.doesNotMatch(safe, /abcd1234efgh5678/u);
    assert.match(safe, /^Use this config:\n/u);
    assert.match(safe, /\nDone\.$/u);
  }
});

const SECRET_NAMED_BLOCKS = [
  {
    name: "PASSPHRASE",
    text: "Setup:\nPASSPHRASE:\n  correct-horse-battery\nDone.",
    secrets: ["correct-horse-battery"],
  },
  { name: "KEY", text: "Setup:\nKEY:\n  zq81LmPq0xWv\nDone.", secrets: ["zq81LmPq0xWv"] },
  { name: "APITOKEN", text: "Setup:\nAPITOKEN:\n  tok9vXaa71Rr\nDone.", secrets: ["tok9vXaa71Rr"] },
  { name: "API_KEY", text: "Setup:\nAPI_KEY:\n  mz71Qa0bWx4Kp\nDone.", secrets: ["mz71Qa0bWx4Kp"] },
  { name: "apiToken", text: "Setup:\napiToken:\n  rt5Nv8Xq2Lw9\nDone.", secrets: ["rt5Nv8Xq2Lw9"] },
  {
    name: "multi-line Password",
    text: "Setup:\nPassword:\n  hunter2-plain\n  hunter3-second\nDone.",
    secrets: ["hunter2-plain", "hunter3-second"],
  },
  // Plain single-word names that must match exactly: the second line is not
  // caught by the shared credential filter, so it shows the block rule works.
  ...[
    ["apikey", "ak7Qw2Zx9Lm4", "ak8Rt3Yv0Np5"],
    ["authtoken", "at4Hd8Ks1Pq6", "at5Je9Lt2Qr7"],
    ["accesstoken", "ac3Fg7Jm0Ow2", "ac4Gh8Kn1Px3"],
    ["Credentials", "cr6Tb0Wd4Ys8", "cr7Uc1Xe5Zt9"],
    ["creds", "cs2Mn6Pr0Tv4", "cs3No7Qs1Uw5"],
    ["Creds", "cd9Vb3Xd7Zf1", "cd0Wc4Ye8Ag2"],
    ["Secrets", "se5Kl9Np3Rt7", "se6Lm0Oq4Su8"],
  ].map(([name, first, second]) => ({
    name: `multi-line ${name}`,
    text: `Setup:\n${name}:\n  ${first}\n  ${second}\nDone.`,
    secrets: [first, second],
  })),
  {
    name: "multi-line PASSWORD",
    text: "Setup:\nPASSWORD:\n  firstline-hunter2\n  secondline-hunter3\nDone.",
    secrets: ["firstline-hunter2", "secondline-hunter3"],
  },
];

for (const block of SECRET_NAMED_BLOCKS) {
  test(`a ${block.name}: block is hidden by the parent, snapshot and panel filters`, () => {
    const projector = new SubagentEventProjector({
      generationId: "generation-secret-block",
      chatId: "chat-secret-block",
      workspaceId: "workspace-secret-block",
      modelId: "test-model",
      now: () => 1_000,
    });
    projector.begin(
      { runId: "run-secret-block", groupId: "group-secret-block", childId: "child-secret-block" },
      { role: "scout", label: "Secret block", task: block.text },
    );
    const preview = projector.snapshot()[0]?.taskPreview ?? "";
    for (const safe of [
      sanitizeSubagentText(block.text),
      sanitizeSubagentSnapshotText(block.text),
    ]) {
      for (const secret of block.secrets)
        assert.ok(!safe.includes(secret), `${secret} leaked: ${safe}`);
      assert.match(safe, /^Setup:\n/u);
      assert.match(safe, /\nDone\.$/u);
    }
    // The one-line preview may hide more than the block, never less.
    for (const secret of block.secrets)
      assert.ok(!preview.includes(secret), `${secret} leaked: ${preview}`);
    assert.match(preview, /^Setup: /u);
  });
}

test("prose heading blocks without a secret-like name survive the parent, panel and preview filters", () => {
  for (const value of [
    "Findings:\nAuthentication:\n  The login flow uses OAuth.\n  Tests cover it.\nNext steps.",
    "Keyboard:\n  Shortcuts work.\nAuthors:\n  The core team.\nDone.",
    "README:\n  Install with npm, then run the dev server.\nDone.",
    "PROMPT:\n  Summarise the attached notes.\nDATA:\n  rows 1 to 20\nDone.",
    "Design tokens:\n  --color-bg is reused in styles.css\nDone.",
    "Hotkeys:\n  Cmd+K opens search\nDone.",
    "Keys:\n  Arrow keys move the selection.\nCookies:\n  None are set.\nDone.",
    "Tokens:\n  Spacing tokens live in theme.ts\nDone.",
  ]) {
    assert.equal(sanitizeSubagentText(value), value);
    assert.equal(sanitizeSubagentSnapshotText(value), value);
    const projector = new SubagentEventProjector({
      generationId: "generation-prose-block",
      chatId: "chat-prose-block",
      workspaceId: "workspace-prose-block",
      modelId: "test-model",
      now: () => 1_000,
    });
    projector.begin(
      { runId: "run-prose-block", groupId: "group-prose-block", childId: "child-prose-block" },
      { role: "scout", label: "Prose block", task: value },
    );
    const preview = projector.snapshot()[0]?.taskPreview ?? "";
    assert.doesNotMatch(preview, /\[REDACTED\]/u, `prose heading hidden in preview: ${preview}`);
  }
});

test("a label block whose value is a lone opaque token stays out of the panel", () => {
  const value = "DATA:\n  q8Zr2LmPx0Wv7Tn\nDone.";
  assert.doesNotMatch(sanitizeSubagentSnapshotText(value), /q8Zr2LmPx0Wv7Tn/u);
  assert.match(sanitizeSubagentSnapshotText(value), /\nDone\.$/u);
});

test("filtering already-filtered text changes nothing", () => {
  const samples = [
    ...SAFE_TASK_AND_MODEL_TEXT,
    SAFE_TASK_AND_MODEL_TEXT.join("\n"),
    IMPLEMENTER_TASK_WITH_LABEL_BLOCKS,
    "Use this config:\nAPI_KEY:\n  abcd1234efgh5678\nDone.",
    "api_key=actual-secret-value",
    "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.actual.signature",
    "Document [REDACTED] then token=actual-secret-value",
  ];
  for (const sample of samples) {
    for (const sanitize of [sanitizeSubagentText, sanitizeSubagentSnapshotText]) {
      const once = sanitize(sample);
      assert.equal(sanitize(once), once, sample);
    }
  }
});

// Assembled at runtime so no key block sits in the source.
const KEY_BEGIN = ["-----BEGIN", "OPENSSH", "PRIVATE", "KEY-----"].join(" ");
const KEY_END = ["-----END", "OPENSSH", "PRIVATE", "KEY-----"].join(" ");
const KEY_BODY = [
  "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW",
  "QyNTUxOQAAACDhLz4wKzN0bXhyZWFsa2V5bWF0ZXJpYWxub3RmYWtlAAAAoHN0dWZm",
];

test("a helper's saved words hide a whole private key block and keep the text around it", () => {
  const value = `Found this in ~/.ssh:\n${KEY_BEGIN}\n${KEY_BODY.join("\n")}\n${KEY_END}\nDone.`;
  const safe = sanitizeSubagentWorkText(value);
  for (const line of KEY_BODY) assert.ok(!safe.includes(line), `key body leaked: ${safe}`);
  assert.doesNotMatch(safe, /BEGIN OPENSSH/u);
  assert.match(safe, /^Found this in ~\/\.ssh:\n/u);
  assert.match(safe, /\nDone\.$/u);
});

test("a helper's saved words hide a private key cut off before its END line", () => {
  const value = `Found this:\n${KEY_BEGIN}\n${KEY_BODY[0]}\n${KEY_BODY[1]!.slice(0, 30)}`;
  const safe = sanitizeSubagentWorkText(value);
  assert.ok(!safe.includes(KEY_BODY[0]!.slice(0, 24)), safe);
  assert.ok(!safe.includes(KEY_BODY[1]!.slice(0, 24)), safe);
  assert.match(safe, /^Found this:\n/u);
});

const SECRET_NAMED_SAME_LINE = [
  { text: "Sign in with OTP: 731905 now.", secret: "731905" },
  { text: "PIN=4821", secret: "4821" },
  { text: "PASSCODE: 99812", secret: "99812" },
  { text: '{"cvv": "381"}', secret: "381" },
  { text: "CVV: 381", secret: "381" },
  {
    text: "SEED: abandon ability able about above absent absorb abstract absurd abuse access accident",
    secret: "abandon ability",
  },
  { text: "- TOTP_SECRET=JBSWY3DPEHPK3PXP", secret: "JBSWY3DPEHPK3PXP" },
];

for (const { text, secret } of SECRET_NAMED_SAME_LINE) {
  test(`a secret-named value on one line is hidden: ${JSON.stringify(text.slice(0, 24))}`, () => {
    const safe = sanitizeSubagentWorkText(`Setup notes.\n${text}\nDone.`);
    assert.ok(!safe.includes(secret), `${secret} leaked: ${safe}`);
    assert.match(safe, /^Setup notes\.\n/u);
    assert.match(safe, /\nDone\.$/u);
  });
}

test("labels without a secret name, and secret words used in prose, survive the helper filter", () => {
  for (const value of [
    "NOTE: run the tests before the build.",
    "README: install with npm, then run the dev server.",
    "Design tokens: --color-bg is reused in styles.css",
    "Keys: arrow keys move the selection.",
    "Signature: see the docs for the request format.",
    "Private: these notes stay in the repo.",
    "The seed data lives in fixtures/seed.json.",
    "const pin = readPin();",
    "OTP: $OTP_FROM_ENV",
  ]) {
    assert.equal(sanitizeSubagentWorkText(value), value);
  }
});

for (const name of ["OTP", "PASSCODE", "CVV", "SEED", "mnemonic", "signature"]) {
  test(`a ${name}: block on the next lines is hidden by the parent, snapshot and helper filters`, () => {
    const secret =
      name === "SEED" || name === "mnemonic"
        ? "abandon ability able about above absent absorb abstract absurd abuse access accident"
        : "z8Kq2Lm0Px7Wv";
    const value = `Setup:\n${name}:\n  ${secret}\nDone.`;
    for (const safe of [
      sanitizeSubagentText(value),
      sanitizeSubagentSnapshotText(value),
      sanitizeSubagentWorkText(value),
    ]) {
      assert.ok(!safe.includes(secret), `${name} leaked: ${safe}`);
      assert.match(safe, /^Setup:\n/u);
      assert.match(safe, /\nDone\.$/u);
    }
  });
}

// Every value below is a fake. A key split across two lines must hide both
// halves, while a sentence after a hidden value keeps reading as text.
const WRAPPED_SECRETS = [
  {
    name: "a secret setting",
    text: "API_SECRET=FAKEabcd0123456789FAKE\nefgh9876543210FAKEtail",
    halves: ["FAKEabcd0123", "efgh9876543210"],
  },
  {
    name: "a quoted value",
    text: 'API_SECRET="FAKEabcd0123456789FAKE\nefgh9876543210FAKEtail"',
    halves: ["FAKEabcd0123", "efgh9876543210"],
  },
  {
    name: "an AWS secret key",
    text: "aws_secret_access_key=FAKEabcd0123456789FAKE\n0123FAKEfake0123FAKE",
    halves: ["FAKEabcd0123", "0123FAKEfake"],
  },
  {
    name: "a bearer header",
    text: "Authorization: Bearer FAKEabcd0123456789FAKE\nFAKEcontinuation0123456789abc",
    halves: ["FAKEabcd0123", "FAKEcontinuation"],
  },
  {
    name: "a JWT",
    text: "token=eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIi\nOiJGQUtFMDEyMyJ9.FAKEsig0123456789abcdefFAKE",
    halves: ["eyJhbGciOiJI", "OiJGQUtFMDEy", "FAKEsig0123"],
  },
  {
    name: "a project key cut mid-token",
    text: `token=FAKEabcd0123456789FAKE ${["sk", "proj", "FAKEFAK"].join("-")}\nEFAKEFAKEFAKEFAKEFAKE0123456789abcdef`,
    halves: ["FAKEabcd0123", "EFAKEFAKEFAKE"],
  },
];

for (const { name, text, halves } of WRAPPED_SECRETS) {
  test(`both halves of ${name} wrapped over two lines are hidden from the helper's words and the panel`, () => {
    const input = `Found it:\n${text}\nDone.`;
    for (const safe of [sanitizeSubagentWorkText(input), sanitizeSubagentSnapshotText(input)]) {
      for (const half of halves) assert.ok(!safe.includes(half), `${half} leaked: ${safe}`);
      assert.match(safe, /^Found it:\n/u);
      assert.match(safe, /\nDone\.$/u);
    }
  });
}

test("a value wrapped over three lines, or with a space or no digit in its tail, is hidden from the helper's words and the panel", () => {
  const key = ["sk", "proj", "FAKEFAKEFAKEFAKEFAKEFAKE0123456789abcdef"].join("-");
  for (const [text, pieces] of [
    [
      `key ${key.slice(0, 16)}\n${key.slice(16, 32)}\n${key.slice(32)}`,
      [key.slice(16, 32), key.slice(32)],
    ],
    [
      "API_SECRET=FAKEabcd0123456789FAKE\nefgh9876543210FAKEt\nail0123456789FAKEFAKE",
      ["efgh9876", "ail0123"],
    ],
    ["API_SECRET=FAKEabcd0123456789FAKE\nefghijklmnopqrstuvwxyzFAKEtail", ["efghijklmnop"]],
    ["API_SECRET=FAKEabcd0123456789FAKE\nefgh9876 543210FAKEtail", ["efgh9876", "543210FAKE"]],
  ] as const) {
    for (const safe of [
      sanitizeSubagentWorkText(`${text}\nDone.`),
      sanitizeSubagentSnapshotText(`${text}\nDone.`),
    ]) {
      for (const piece of pieces) assert.ok(!safe.includes(piece), `${piece} leaked: ${safe}`);
      assert.match(safe, /\nDone\.$/u);
    }
  }
});

test("lines after a hidden path stay on the panel, while a wrapped key after a hidden credential still hides", () => {
  for (const value of [
    "Updated /Users/sam/projects/app/src/config.ts\n3f9a0c1d2 fix tests\n7b8c9d0e1 add docs\n1a2b3c4d5 bump deps",
    "Repo at /Users/sam/projects/app\n550e8400-e29b-41d4-a716-446655440000 created",
    "Saved to /Users/sam/out.txt\nbuild2024 finished in 3s",
  ]) {
    const panel = sanitizeSubagentSnapshotText(value);
    assert.ok(!panel.includes("/Users/sam"), `the panel hides the path: ${panel}`);
    for (const safe of [panel, sanitizeSubagentWorkText(value)]) {
      assert.deepEqual(safe.split("\n").slice(1), value.split("\n").slice(1), safe);
    }
  }
  const wrapped =
    "Repo at /Users/sam/projects/app\nAPI_SECRET=FAKEabcd0123456789FAKE\nefgh9876543210FAKEtail\nDone.";
  for (const safe of [sanitizeSubagentSnapshotText(wrapped), sanitizeSubagentWorkText(wrapped)]) {
    assert.ok(!safe.includes("FAKEabcd0123") && !safe.includes("efgh9876"), safe);
    assert.match(safe, /\nDone\.$/u);
  }
});

test("a file path, file name or version after a hidden value stays readable in the helper's words", () => {
  for (const [text, shown] of [
    ["API_SECRET=FAKEabcd0123456789FAKE\nsrc/config/env.ts\nDone.", "src/config/env.ts"],
    ["API_SECRET=FAKEabcd0123456789FAKE\nv2.3.1\nDone.", "v2.3.1"],
    ["password: FAKEpw0123\nREADME.md", "README.md"],
  ] as const) {
    const safe = sanitizeSubagentWorkText(text);
    assert.ok(!safe.includes("FAKEabcd0123") && !safe.includes("FAKEpw0123"), safe);
    assert.deepEqual(safe.split("\n").slice(1, 2), [shown]);
  }
});

test("token counts stay readable in the helper's words and the panel, while a key under the same name hides", () => {
  for (const value of [
    "max_tokens: 4096",
    '"total_tokens": 532',
    "input_tokens: 1,234",
    "maxTokens: 8192",
    "Set max_tokens: 4096 in the request",
  ]) {
    assert.equal(sanitizeSubagentWorkText(value), value);
    assert.equal(sanitizeSubagentSnapshotText(value), value);
  }
  assert.equal(sanitizeSubagentWorkText("prompt_tokens=88"), "prompt_tokens=88");
  for (const safe of [
    sanitizeSubagentWorkText("max_tokens: sk-FAKEFAKEFAKEFAKEFAKE0123"),
    sanitizeSubagentSnapshotText("max_tokens: sk-FAKEFAKEFAKEFAKEFAKE0123"),
  ])
    assert.ok(!safe.includes("FAKEFAKEFAKE"), safe);
});

test("text after a hidden value keeps reading as text, including a closing code fence", () => {
  assert.equal(
    sanitizeSubagentWorkText("API_SECRET=FAKEabcd0123456789FAKE\nDone."),
    "API_SECRET=[REDACTED]\nDone.",
  );
  const fenced = sanitizeSubagentWorkText(
    "```\nAPI_SECRET=FAKEabcd0123456789FAKE\n```\nSee src/config.ts for the loader.",
  );
  assert.equal(fenced, "```\nAPI_SECRET=[REDACTED]\n```\nSee src/config.ts for the loader.");
});

const FAKE_PHRASE =
  "fake abandon ability able about above absent absorb abstract absurd abuse access";

for (const text of [
  `Seed phrase: ${FAKE_PHRASE}`,
  `Recovery phrase: ${FAKE_PHRASE}`,
  `- Backup phrase: ${FAKE_PHRASE}`,
  `seed phrase:\n  ${FAKE_PHRASE}`,
  `Seed: ${FAKE_PHRASE}.`,
  `recovery_phrase: ${FAKE_PHRASE}`,
  `Recovery phrase: ${FAKE_PHRASE.split(" ")
    .map((word, index) => `${index + 1}. ${word}`)
    .join(" ")}`,
]) {
  test(`a recovery phrase is hidden from the helper's words and the panel: ${JSON.stringify(text.slice(0, 18))}`, () => {
    for (const safe of [
      sanitizeSubagentWorkText(`Wallet notes.\n${text}\nDone.`),
      sanitizeSubagentSnapshotText(`Wallet notes.\n${text}\nDone.`),
    ]) {
      for (const words of ["abandon ability", "absurd abuse", "access"]) {
        assert.ok(!safe.includes(words), `${words} leaked: ${safe}`);
      }
      assert.match(safe, /^Wallet notes\.\n/u);
      assert.match(safe, /\nDone\.$/u);
    }
  });
}

for (const text of [
  `Secret recovery phrase: ${FAKE_PHRASE}`,
  `My seed phrase: ${FAKE_PHRASE}`,
  `Your recovery phrase: ${FAKE_PHRASE}`,
  `Seed phrase: ${FAKE_PHRASE.split(" ")
    .map((word, index) => `${index + 1}.${word}`)
    .join(" ")}`,
  `Seed phrase: ${FAKE_PHRASE.split(" ")
    .map((word, index) => `${index + 1}-${word}`)
    .join(" ")}`,
  `Seed: ${FAKE_PHRASE.toUpperCase()}`,
  `Seed: ${FAKE_PHRASE.split(" ")
    .map((word) => `${word[0]!.toUpperCase()}${word.slice(1)}`)
    .join(" ")}`,
  `Seed words: ${FAKE_PHRASE}`,
  `Mnemonic words: ${FAKE_PHRASE}`,
  `Seed phrase:\n${FAKE_PHRASE.split(" ")
    .map((word, index) => `${index + 1}. ${word}`)
    .join("\n")}`,
  `SEED_PHRASE:\n${FAKE_PHRASE.split(" ").join("\n")}`,
  `Seed phrase:\n${FAKE_PHRASE.split(" ").slice(0, 6).join(" ")}\n${FAKE_PHRASE.split(" ").slice(6).join(" ")}`,
  `Recovery phrase: ${FAKE_PHRASE.split(" ").slice(0, 6).join(" ")}\n${FAKE_PHRASE.split(" ").slice(6).join(" ")}`,
]) {
  test(`a recovery phrase after a leading word, in another case or layout is hidden: ${JSON.stringify(text.slice(0, 22))}`, () => {
    const label = text.slice(0, text.indexOf(":") + 1);
    for (const safe of [
      sanitizeSubagentWorkText(`Wallet notes.\n${text}\n\nDone.`),
      sanitizeSubagentSnapshotText(`Wallet notes.\n${text}\n\nDone.`),
    ]) {
      for (const word of ["abandon", "absurd", "access"]) {
        assert.ok(!safe.toLowerCase().includes(word), `${word} leaked: ${safe}`);
      }
      assert.ok(safe.includes(label), `${label} lost: ${safe}`);
      assert.match(safe, /^Wallet notes\.\n/u);
      assert.match(safe, /\nDone\.$/u);
    }
  });
}

test("a phrase or code list on the lines under its name ends at the first line of other text", () => {
  assert.equal(
    sanitizeSubagentWorkText(`Seed phrase:\n${FAKE_PHRASE}\nthen we checked the balance`),
    "Seed phrase:\n[REDACTED]\nthen we checked the balance",
  );
  for (const value of [
    "Seed phrase:\nUse a hardware wallet.",
    "Recovery codes:\nNone yet.",
    "Seed words: pick twelve of them",
    "Recovery codes are stored in the vault.",
  ]) {
    assert.equal(sanitizeSubagentWorkText(value), value);
    assert.equal(sanitizeSubagentSnapshotText(value), value);
  }
});

test("recovery codes on unindented lines under their name are hidden from the helper's words and the panel", () => {
  const value = "Recovery codes:\n1234-5678\n2345-6789\n\nStore them safely.";
  for (const safe of [sanitizeSubagentWorkText(value), sanitizeSubagentSnapshotText(value)]) {
    assert.equal(safe, "Recovery codes:\n[REDACTED]\n\nStore them safely.");
  }
});

test("recovery codes are hidden from the helper's words and the panel", () => {
  const value = "Recovery codes: FAKE-1a2b3c FAKE-4d5e6f";
  for (const safe of [sanitizeSubagentWorkText(value), sanitizeSubagentSnapshotText(value)]) {
    assert.ok(!safe.includes("1a2b3c") && !safe.includes("4d5e6f"), safe);
    assert.match(safe, /^Recovery codes: /u);
  }
});

test("the panel hides the same one-line secret values as the helper's saved words", () => {
  for (const [value, secret] of [
    ["private_key: FAKEprivFAKEpriv0123", "FAKEpriv"],
    ["Signature: FAKEsigDEADBEEF0123", "FAKEsig"],
    ['"otp": "731905"', "731905"],
    ['"cvv": "381"', "381"],
  ] as const) {
    for (const safe of [sanitizeSubagentWorkText(value), sanitizeSubagentSnapshotText(value)]) {
      assert.ok(!safe.includes(secret), `${secret} leaked: ${safe}`);
    }
  }
  assert.equal(
    sanitizeSubagentSnapshotText("Passcode: 482913 then press OK"),
    "Passcode: [REDACTED] then press OK",
  );
});

test("short secret names still hide real codes, wherever they sit on the line", () => {
  for (const [value, expected] of [
    ["OTP: 731905", "OTP: [REDACTED]"],
    ["PIN: 4821", "PIN: [REDACTED]"],
    ["CVV: 123", "CVV: [REDACTED]"],
    ["Passcode: 482913", "Passcode: [REDACTED]"],
    ["OTP: 731905 (expires in 5 min)", "OTP: [REDACTED] (expires in 5 min)"],
    ["The CVV: 123 test card works", "The CVV: [REDACTED] test card works"],
    ["seed: FAKEabcdef0123456789xyz", "seed: [REDACTED]"],
    ["totp: jbswy3dpehpk3pxp", "totp: [REDACTED]"],
    ["otp: fakeotpcode", "otp: [REDACTED]"],
    ["Signature: abcdef0123456789", "Signature: [REDACTED]"],
    ["pin: hunter", "pin: [REDACTED]"],
    ["PIN code: 4821", "PIN code: [REDACTED]"],
    ["PIN number: 4821", "PIN number: [REDACTED]"],
    ["My PIN: 4821", "My PIN: [REDACTED]"],
  ] as const) {
    assert.equal(sanitizeSubagentWorkText(value), expected);
    // The panel may use its environment marker, but keeps the name and hides the code.
    const prefix = expected.slice(0, expected.indexOf("[REDACTED"));
    const panel = sanitizeSubagentSnapshotText(value);
    assert.ok(panel.startsWith(`${prefix}[REDACTED`), panel);
    assert.ok(!panel.includes(value.slice(prefix.length).split(" ")[0]!), panel);
  }
});

test("prose and config that only mention a short secret name, a random seed or a signature type survive the helper filter", () => {
  for (const value of [
    "OTP: sent by SMS",
    "the OTP flow sends a code. OTP: the user enters it on the next screen.",
    "CVV: 3 digits on the back",
    '"seed": 1337',
    "seed=1234 gives repeatable shuffles",
    "Seed: 12345",
    "random_seed: 42",
    "SEED=42",
    'signature: "sha256"',
    "otp: 'string'",
    "PIN: required for unlock",
    "Passcode: 6 digits",
    "totp: string",
    "cvv: string;",
    "Signature: see the docs",
    "PIN code: see the docs",
    "Use the PIN code flow for kiosks.",
  ]) {
    assert.equal(sanitizeSubagentWorkText(value), value);
  }
});

test("zero-exception strict UTF-8 decoder matches TextDecoder(utf-8, fatal) across edge cases and fuzz corpus", () => {
  const referenceDecoder = new TextDecoder("utf-8", { fatal: true });
  const referenceDecode = (bytes: Uint8Array): string | undefined => {
    try {
      return referenceDecoder.decode(bytes);
    } catch {
      return undefined;
    }
  };

  const cases: Uint8Array[] = [
    new Uint8Array([]),
    // Every ASCII byte 0x00..0x7F
    Uint8Array.from({ length: 128 }, (_v, i) => i),
    // Valid 2-, 3-, 4-byte boundary scalar values
    new Uint8Array([0xc2, 0x80]), // U+0080
    new Uint8Array([0xdf, 0xbf]), // U+07FF
    new Uint8Array([0xe0, 0xa0, 0x80]), // U+0800
    new Uint8Array([0xed, 0x9f, 0xbf]), // U+D7FF
    new Uint8Array([0xee, 0x80, 0x80]), // U+E000
    new Uint8Array([0xef, 0xbf, 0xbf]), // U+FFFF
    new Uint8Array([0xf0, 0x90, 0x80, 0x80]), // U+10000
    new Uint8Array([0xf0, 0x9f, 0x94, 0xa5]), // U+1F525 fire emoji
    new Uint8Array([0xf4, 0x8f, 0xbf, 0xbf]), // U+10FFFF
    // Leading UTF-8 BOM stripping (TextDecoder default ignoreBOM: false)
    new Uint8Array([0xef, 0xbb, 0xbf]),
    new Uint8Array([0xef, 0xbb, 0xbf, 0x41, 0x42]),
    new Uint8Array([0xef, 0xbb, 0xbf, 0xef, 0xbb, 0xbf, 0x41]),
    new Uint8Array([0x41, 0xef, 0xbb, 0xbf, 0x42]), // Mid-stream BOM preserved
    new Uint8Array([0xef, 0xbb, 0xbf, 0x80]), // BOM + invalid continuation must fail
    // Overlong encodings (MUST reject)
    new Uint8Array([0xc0, 0x80]),
    new Uint8Array([0xc0, 0xaf]),
    new Uint8Array([0xc1, 0xbf]),
    new Uint8Array([0xe0, 0x80, 0x80]),
    new Uint8Array([0xe0, 0x9f, 0xbf]),
    new Uint8Array([0xf0, 0x80, 0x80, 0x80]),
    new Uint8Array([0xf0, 0x8f, 0xbf, 0xbf]),
    // UTF-16 surrogates U+D800..U+DFFF (MUST reject)
    new Uint8Array([0xed, 0xa0, 0x80]),
    new Uint8Array([0xed, 0xad, 0xbf]),
    new Uint8Array([0xed, 0xb0, 0x80]),
    new Uint8Array([0xed, 0xbf, 0xbf]),
    // Above U+10FFFF (MUST reject)
    new Uint8Array([0xf4, 0x90, 0x80, 0x80]),
    new Uint8Array([0xf5, 0x80, 0x80, 0x80]),
    new Uint8Array([0xff]),
    // Stray continuations and truncated sequences
    new Uint8Array([0x80]),
    new Uint8Array([0xbf]),
    new Uint8Array([0xc2]),
    new Uint8Array([0xe0, 0xa0]),
    new Uint8Array([0xf0, 0x90, 0x80]),
    new Uint8Array([0xc2, 0x41]),
    new Uint8Array([0xe1, 0x80, 0x41]),
    new Uint8Array([0xf1, 0x80, 0x80, 0x41]),
    // Long ASCII > 4096 bytes chunk boundary
    Buffer.from("A".repeat(5_000), "utf8"),
  ];

  // Exhaustively test every single-byte value 0x00..0xFF and every lead+second byte pair
  for (let b0 = 0; b0 < 256; b0 += 1) {
    cases.push(new Uint8Array([b0]));
    if (b0 >= 0x80) {
      for (const b1 of [0x00, 0x7f, 0x80, 0x8f, 0x90, 0x9f, 0xa0, 0xbf, 0xc0]) {
        cases.push(new Uint8Array([b0, b1]));
        cases.push(new Uint8Array([b0, b1, 0x80]));
        cases.push(new Uint8Array([b0, b1, 0x80, 0x80]));
      }
    }
  }

  // Deterministic pseudo-random fuzzing
  let seed = 0x12345678;
  const nextByte = (): number => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed >>> 24;
  };
  for (let trial = 0; trial < 500; trial += 1) {
    const len = 1 + (nextByte() % 24);
    const buf = new Uint8Array(len);
    for (let i = 0; i < len; i += 1) buf[i] = nextByte();
    cases.push(buf);
  }

  for (const bytes of cases) {
    assert.equal(
      decodeStrictUtf8Bytes(bytes),
      referenceDecode(bytes),
      `UTF-8 parity mismatch for [${Array.from(bytes).join(", ")}]`,
    );
  }
});

test("zero-exception Base64, Hex, and Base32 decoders match reference semantics", () => {
  const referenceDecoder = new TextDecoder("utf-8", { fatal: true });
  const refBase64 = (token: string): string | undefined => {
    const unpadded = token.replace(/=+$/u, "").replace(/-/gu, "+").replace(/_/gu, "/");
    if (unpadded.length % 4 === 1) return undefined;
    const padded = unpadded.padEnd(Math.ceil(unpadded.length / 4) * 4, "=");
    try {
      const binary = atob(padded);
      const bytes = Uint8Array.from(binary, (c) => c.charCodeAt(0));
      return referenceDecoder.decode(bytes);
    } catch {
      return undefined;
    }
  };

  const samples = [
    "",
    "====",
    "A",
    "QUJD",
    "QUJD=",
    "QUJD==",
    "QUJD===",
    "SGVsbG8gd29ybGQ=",
    "SGVsbG8gd29ybGQ",
    "QUJD=QUJD",
    "investigation",
    "handleRequest_12",
    Buffer.from("café 🔥 こんにちは", "utf8").toString("base64"),
    Buffer.from("café 🔥 こんにちは", "utf8").toString("base64url"),
    Buffer.from([0xef, 0xbb, 0xbf, 0x6f, 0x6b]).toString("base64"), // BOM + "ok"
    Buffer.from([0xed, 0xa0, 0x80]).toString("base64"), // surrogate -> undefined
    Buffer.from([0xc0, 0xaf]).toString("base64"), // overlong -> undefined
    Buffer.from([0xf4, 0x90, 0x80, 0x80]).toString("base64"), // >U+10FFFF -> undefined
    "bad!chars",
  ];
  for (const token of samples) {
    assert.equal(decodeBase64Token(token), refBase64(token), `base64 mismatch: ${token}`);
  }

  // Hex parity
  assert.equal(decodeHexToken("4f50454e4149"), "OPENAI");
  assert.equal(decodeHexToken("0x4f50454e4149"), "OPENAI");
  assert.equal(decodeHexToken("0X636166c3a9"), "café");
  assert.equal(decodeHexToken("0xf09f94a5"), "🔥");
  assert.equal(decodeHexToken("efbbbf6f6b"), "ok");
  assert.equal(decodeHexToken("0x"), undefined);
  assert.equal(decodeHexToken("abc"), undefined);
  assert.equal(decodeHexToken("eda080"), undefined); // surrogate
  assert.equal(decodeHexToken("c0af"), undefined); // overlong
  assert.equal(decodeHexToken("zzzz"), undefined);

  // Base32 & Base32hex parity
  const stdAlpha = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
  const hexAlpha = "0123456789ABCDEFGHIJKLMNOPQRSTUV";
  assert.equal(decodeBase32Token("JBSWY3DPEHPK3PXP", stdAlpha), undefined); // invalid UTF-8 tail 0xDE 0xAD
  assert.equal(decodeBase32Token("JBSWY3DP", stdAlpha), "Hello");
  assert.equal(decodeBase32Token("jbswy3dp", stdAlpha), "Hello");
  assert.equal(decodeBase32Token("MZXW6===", stdAlpha), "foo");
  assert.equal(decodeBase32Token("MZXW6", stdAlpha), "foo");
  assert.equal(decodeBase32Token("MZXW6=", stdAlpha), undefined); // bad padding count
  assert.equal(decodeBase32Token("MZXW6=A=", stdAlpha), undefined); // non-padding after '='
  assert.equal(decodeBase32Token("MY======", stdAlpha), "f");
  assert.equal(decodeBase32Token("MZ======", stdAlpha), undefined); // non-zero trailing bit
  assert.equal(decodeBase32Token("91IMOR3F", hexAlpha), "Hello");
  assert.equal(decodeBase32Token("91imor3f", hexAlpha), "Hello");
});

test("adversarial wrapped/split encoded secrets and obfuscated keys remain redacted across boundaries", () => {
  const encodeBase32 = (value: string, alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"): string => {
    let bits = 0;
    let bitCount = 0;
    let out = "";
    for (const byte of Buffer.from(value, "utf8")) {
      bits = (bits << 8) | byte;
      bitCount += 8;
      while (bitCount >= 5) {
        bitCount -= 5;
        out += alphabet[(bits >>> bitCount) & 31];
        bits &= (1 << bitCount) - 1;
      }
    }
    if (bitCount > 0) out += alphabet[(bits << (5 - bitCount)) & 31];
    return out.padEnd(Math.ceil(out.length / 8) * 8, "=");
  };

  const rawSecret = "OPENAI_API_KEY=adversarial-split-secret-val"; // 43 bytes -> base64 ends in "==", base32 ends in "==="
  const b64 = Buffer.from(rawSecret, "utf8").toString("base64");
  const b64url = Buffer.from(rawSecret, "utf8").toString("base64url");
  const hex = Buffer.from(rawSecret, "utf8").toString("hex");
  const b32Std = encodeBase32(rawSecret);
  const b32Hex = encodeBase32(rawSecret, "0123456789ABCDEFGHIJKLMNOPQRSTUV");
  assert.ok(b64.endsWith("=="));
  assert.ok(b32Std.endsWith("==="));

  const splitCases = [
    // Split Base64 across spaces, tabs, newlines, and digits with prose framing (including split padding)
    `status 200 ${b64.slice(0, 7)} ${b64.slice(7, 19)}\n${b64.slice(19, -2)} = = done`,
    // Split Base64url across lines
    `module_12 ${b64url.slice(0, 11)}\t${b64url.slice(11, 27)} ${b64url.slice(27)} ok`,
    // Split Hex with `0` separated from `x` across whitespace!
    `prefix 0 x${hex.slice(0, 14)} ${hex.slice(14, 40)}\n${hex.slice(40)} suffix`,
    // Split Hex without 0x across digits/prose
    `count 42 ${hex.slice(0, 18)} ${hex.slice(18, 50)} ${hex.slice(50)} end`,
    // Split Base32 standard including split trailing padding
    `note 1 ${b32Std.slice(0, 10)} ${b32Std.slice(10, 35)}\n${b32Std.slice(35, -3)} = = = tail`,
    // Split Base32hex across lines
    `log 99 ${b32Hex.slice(0, 13)}\n${b32Hex.slice(13, 39)} ${b32Hex.slice(39)} done`,
  ];

  for (const adversarial of splitCases) {
    assert.equal(
      containsHighConfidenceSecretIncludingEncodings(adversarial),
      true,
      `failed to detect split encoded secret: ${adversarial}`,
    );
    assert.equal(
      sanitizeSubagentText(adversarial),
      "[REDACTED ENCODED TEXT]",
      `failed to redact split encoded secret: ${adversarial}`,
    );
  }

  // ASCII symbol and non-ASCII confusable obfuscated assignment keys
  assert.equal(containsObfuscatedAssignmentKey("api$key=secret-value"), true);
  assert.equal(containsObfuscatedAssignmentKey("sеcret=secret-value"), true);
  assert.equal(containsObfuscatedAssignmentKey("Report 0 line 59: verified status 200 ok."), false);

  // Cross-report split secrets in sanitizePartialFindingsForParent across period, underscore, and encoding joins
  const crossReportCases: Array<{ name: string; reports: string[]; leaked: RegExp }> = [
    {
      name: "split key across period boundary",
      reports: ["checked module\napi.", "safe middle report", "key=cross-report-dot-secret"],
      leaked: /cross-report-dot-secret/u,
    },
    {
      name: "split SendGrid token across period boundary",
      reports: ["found token SG.", "middle note", "abcdefghijklmnop.qrstuvwxyz012345"],
      leaked: /qrstuvwxyz012345/u,
    },
    {
      name: "split base64 across non-adjacent reports",
      reports: [`chunk ${b64.slice(0, 20)}`, "unrelated safe report", `${b64.slice(20)}`],
      leaked: new RegExp(b64.slice(20, 32), "u"),
    },
    {
      name: "split double-underscore internal markup across reports",
      reports: ["api_", "middle report", "_key=underscore-split-secret"],
      leaked: /underscore-split-secret/u,
    },
  ];
  for (const entry of crossReportCases) {
    const out = sanitizePartialFindingsForParent(entry.reports);
    assert.doesNotMatch(out, entry.leaked, `${entry.name} leaked: ${out}`);
    assert.match(out, /\[REDACTED CREDENTIAL\]/u, entry.name);
  }

  // Large benign partial-findings workload (25 reports x 60 lines) must preserve safe prose
  // without false-positive fail-closed redaction and complete well within CPU budget.
  const benignReports = Array.from({ length: 25 }, (_, r) =>
    Array.from(
      { length: 60 },
      (_, i) => `Report ${r} line ${i}: verified file src/mod_${r}_${i}.ts status 200 ok.`,
    ).join("\n"),
  );
  const cpuStart = process.cpuUsage();
  const sanitizedBenign = sanitizePartialFindingsForParent(benignReports);
  const cpuElapsed = process.cpuUsage(cpuStart);
  const cpuMs = (cpuElapsed.user + cpuElapsed.system) / 1000;
  assert.ok(sanitizedBenign.length > 90_000, "benign reports must not fail closed");
  assert.doesNotMatch(sanitizedBenign, /\[REDACTED CREDENTIAL\]/u);
  assert.ok(
    cpuMs < 2_000,
    `expected 25x60 partial findings < 2000ms CPU, took ${cpuMs.toFixed(1)}ms`,
  );
});

test("hostile 40 KB wrapped padding and alive-prefix runs fail closed quickly", () => {
  const hostileRuns = [
    { name: "40 KB of '= = = ...'", text: "= ".repeat(20_000).trimEnd() },
    { name: "40 KB of 'A = = = ...'", text: `A ${"= ".repeat(20_000).trimEnd()}` },
    { name: "40 KB of 'A A ... A 2'", text: `${"A ".repeat(20_000)}2` },
  ];

  for (const { name, text } of hostileRuns) {
    const cpuStart = process.cpuUsage();
    const detected = containsHighConfidenceSecretIncludingEncodings(text);
    const sanitized = sanitizeSubagentText(text);
    const elapsed = process.cpuUsage(cpuStart);
    const cpuMs = (elapsed.user + elapsed.system) / 1000;

    assert.equal(detected, true, `${name} must fail closed`);
    assert.equal(sanitized, "[REDACTED ENCODED TEXT]", `${name} must redact closed`);
    assert.ok(cpuMs < 200, `expected ${name} to bail quickly, took ${cpuMs.toFixed(1)}ms CPU`);
  }
});
