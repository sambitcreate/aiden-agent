import assert from "node:assert/strict";
import { createDecipheriv, hkdfSync } from "node:crypto";
import { readFile } from "node:fs/promises";
import path from "node:path";
import test from "node:test";
import type contractJsonSchema from "../../protocol/aiden-remote/v1/fixtures/contract.json";
import type openApiSchema from "../../protocol/aiden-remote/v1/openapi.json";
import {
  parseAidenRemoteChatContextPressure,
  projectAidenRemoteContextPressure,
} from "./aiden-remote-protocol.js";
import { BASE_PRIVATE_WIRE_KEYS } from "../shared/private-wire-keys.js";
import {
  BOT_AVATAR_COLORS,
  BOT_AVATAR_COLOR_HEX,
  BOT_AVATAR_FACE_HEX,
} from "../../renderer/shared/bots.js";
import { parseGenerationTimeline } from "../../renderer/shared/generation-timeline.js";
import { hostInboxPlacement, type HostInboxSignals } from "../../renderer/shared/inbox-state.js";
import {
  BOT_ACTIVITY_PHASES,
  botActivityDisplay,
  botElapsedLabel,
} from "../../renderer/shared/bot-activity.js";
import {
  parseAidenRemoteBotSession,
  parseAidenRemoteBotIssue,
  parseAidenRemoteBotIssueActReceipt,
  parseAidenRemoteBotIssueActRequest,
  parseAidenRemoteBotIssueList,
  parseAidenRemoteBotSessionActivity,
  parseAidenRemoteBotDetail,
  parseAidenRemoteBotIdentityPatchRequest,
  parseAidenRemoteBotMessageRequest,
  parseAidenRemoteBotSessionEntry,
  parseAidenRemoteBotSessionEvent,
  parseAidenRemoteBotSummary,
  parseAidenRemoteBotHandoff,
  parseAidenRemoteBotHandoffAnswerRequest,
  parseAidenRemoteBotHandoffOpenOnMacReceipt,
  AIDEN_REMOTE_BASE_PATH,
  AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES,
  AIDEN_REMOTE_CAPABILITIES,
  AIDEN_REMOTE_CONTRACT_REVISION,
  AIDEN_REMOTE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES,
  AIDEN_REMOTE_OPT_IN_CAPABILITIES,
  AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION,
  AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION,
  AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION,
  AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION,
  parseAidenRemoteSpendingStatus,
  AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION,
  AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION,
  encodeAidenRemoteAttachmentName,
  parseAidenRemoteBackgroundJobs,
  AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION,
  parseAidenRemoteChatNewWorktreeRequest,
  parseAidenRemoteChatNewWorktreeResponse,
  AIDEN_REMOTE_BOT_ISSUE_MAX,
  AIDEN_REMOTE_HOST_CAPABILITIES,
  AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES,
  AIDEN_REMOTE_PHONE_NEGOTIABLE_CAPABILITIES,
  AIDEN_REMOTE_HOST_FEED_EVENT_TYPES,
  AIDEN_REMOTE_RUN_EVENT_TYPES,
  AIDEN_REMOTE_RUN_STATES,
  AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS,
  AIDEN_REMOTE_ERROR_CODES,
  AIDEN_REMOTE_EVENT_TYPES,
  AIDEN_REMOTE_MAX_CHAT_MESSAGES,
  AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES,
  AIDEN_REMOTE_MAX_SERVER_FEATURE_LENGTH,
  AIDEN_REMOTE_MAX_SERVER_FEATURES,
  AIDEN_REMOTE_PROTOCOL_VERSION,
  type AidenRemoteCapability,
  parseAidenRemoteChatAgentRoster,
  parseAidenRemoteChatTaskProgress,
  parseAidenRemoteChatProjection,
  parseAidenRemoteJson,
  parseAidenRemoteStreamEvent,
  parseAidenRemoteContractFixture,
  parseAidenRemoteStreamInputRequest,
  parseAidenRemoteStreamInputResult,
  parseAidenRemoteChatForkResult,
  parseAidenRemoteChatSummaryProjection,
} from "./aiden-remote-protocol.js";

const protocolRoot = path.resolve(process.cwd(), "protocol/aiden-remote/v1");

type RawContractFixture = typeof contractJsonSchema & Record<string, unknown>;

async function json(relativePath: string): Promise<unknown> {
  return JSON.parse(await readFile(path.join(protocolRoot, relativePath), "utf8"));
}

function record(value: unknown, label: string): Record<string, unknown> {
  assert(value && typeof value === "object" && !Array.isArray(value), `${label} must be an object`);
  return value as Record<string, unknown>;
}

// Keep this authority vector byte-for-byte aligned with
// AidenRemotePhase0Tests.testEndpointAuthorityGrammarMatchesDesktopVectors.
const endpointAuthorityVectors: readonly [string, boolean][] = [
  ["aiden.example.test", true],
  ["localhost", true],
  ["aiden-lan.local", true],
  ["192.168.1.42", true],
  ["192.0.2.1:443", true],
  ["aiden.0", false],
  ["aiden.123", false],
  ["aiden.example.test:1", true],
  ["aiden.example.test:65535", true],
  ["[::]", true],
  ["[::1]", true],
  ["[2001:db8::1]:443", true],
  ["[::ffff:192.0.2.1]", true],
  ["aiden.example.test:0443", false],
  ["aiden.example.test:00001", false],
  ["aiden.example.test:0", false],
  ["aiden.example.test:65536", false],
  ["aiden.example.test:abc", false],
  ["aiden.example.test:", false],
  [":443", false],
  ["aiden.example.test:1:2", false],
  ["aiden.example.test%2eexample.test", false],
  ["aiden.example.test%25", false],
  ["aiden．example.test", false],
  ["aiden\u{0301}.example.test", false],
  ["aiden.example.test\u{0009}", false],
  ["aiden.example.test\u{001f}", false],
  ["aiden.example.test\u{007f}", false],
  ["aiden..example.test", false],
  ["-aiden.example.test", false],
  ["aiden-.example.test", false],
  ["aiden_example.test", false],
  ["123", false],
  ["192.168.001.1", false],
  ["256.1.1.1", false],
  ["[fe80::1%25en0]", false],
  ["[v1.fe]", false],
  ["[::1", false],
  ["[::1]x", false],
  ["::1", false],
  ["[::1]:00001", false],
  ["[::1]:65536", false],
  ["[2001:db8::1::2]", false],
  ["[192.0.2.1::]", false],
  ["[::ffff:192.000.2.1]", false],
  ["[2001:db8:0:0:0:0:0]", false],
];

// Simulator control is a desktop-to-desktop grant that pairing never issues,
// and the phone simulator viewer grant and the Bot card, activity, hand-off and
// schedule card opt-ins are negotiated only after pairing.
const PAIRING_CAPABILITIES = AIDEN_REMOTE_CAPABILITIES.filter(
  (capability) =>
    !(AIDEN_REMOTE_SIMULATOR_CAPABILITIES as readonly string[]).includes(capability) &&
    !(AIDEN_REMOTE_MOBILE_SIMULATOR_CAPABILITIES as readonly string[]).includes(capability) &&
    !(AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes(capability),
);
// Host-wide grants are issued to desktops only, so phones are never told they
// exist either and the shared mobile fixture omits both families.
const MOBILE_CAPABILITIES = PAIRING_CAPABILITIES.filter(
  (capability) => !(AIDEN_REMOTE_HOST_CAPABILITIES as readonly string[]).includes(capability),
);

test("shared fixture phone negotiable capability membership matches the canonical desktop list", async () => {
  const raw = (await json("fixtures/contract.json")) as Record<string, unknown>;
  const listed = raw.phoneNegotiableCapabilities;
  if (!Array.isArray(listed)) {
    throw new Error("fixture must list phoneNegotiableCapabilities");
  }
  assert.equal(
    new Set(listed).size,
    listed.length,
    "fixture phone vocabulary must not repeat names",
  );
  assert.deepEqual(
    [...listed].sort(),
    [...AIDEN_REMOTE_PHONE_NEGOTIABLE_CAPABILITIES].sort(),
    "fixture phone vocabulary must match the desktop phone negotiable list by membership",
  );
});

test("shared Aiden Remote v1 fixture is complete, ordered, and contains no unsafe wire keys", async () => {
  const fixture = parseAidenRemoteContractFixture(await json("fixtures/contract.json"));
  // The shared fixture tracks the host's revision; the number lives only in the protocol module.
  assert.equal(fixture.contractRevision, AIDEN_REMOTE_CONTRACT_REVISION);
  assert.match(
    JSON.stringify(fixture.events),
    /"producedFile":\{"relativePath":"out\/report.txt","operation":"written","bytes":12\}/u,
  );
  const fixtureTimeline = fixture.events.find((event) => event.type === "timeline");
  const parsedTimeline = parseGenerationTimeline(
    record(fixtureTimeline?.payload, "timeline payload").timeline,
  );
  const recapStep = parsedTimeline?.steps.find(
    (step) => step.kind === "tool" && step.questionnaire,
  );
  assert.ok(recapStep?.kind === "tool", "the fixture timeline carries a questionnaire recap");
  assert.equal(recapStep.toolName, "ask_user_question");
  assert.equal(recapStep.status, "completed");
  assert.equal(recapStep.questionnaire?.outcome, "answered");
  assert.deepEqual(
    recapStep.questionnaire?.items.map((item) => [item.kind, item.answers]),
    [
      ["option", ["Plain text"]],
      ["skipped", []],
    ],
  );
  const extractStep = parsedTimeline?.steps.find((step) => step.kind === "tool" && step.extraction);
  assert.ok(extractStep?.kind === "tool", "the fixture timeline carries a web page extract recap");
  assert.equal(extractStep.toolName, "web_fetch");
  assert.deepEqual(
    extractStep.extraction?.fields.map((field) => [field.name, field.status]),
    [
      ["pro_monthly", "extracted"],
      ["team_yearly", "uncertain"],
      ["enterprise", "null"],
    ],
  );
  assert.equal(fixture.protocolVersion, AIDEN_REMOTE_PROTOCOL_VERSION);
  assert.deepEqual(fixture.capabilities, MOBILE_CAPABILITIES);
  assert.deepEqual(fixture.server.serverCapabilities, MOBILE_CAPABILITIES);
  assert.deepEqual(fixture.server.capabilities, fixture.pairingExchange.capabilities);
  assert.equal(record(fixture.chat, "fixture chat").botId, "bot_fixture_01");
  assert.equal(fixture.server.features.includes("chat-run-input-v1"), true);
  assert.equal(fixture.server.features.includes("speech-request-gzip-v1"), true);
  assert.deepEqual(fixture.streamInput.request, {
    mode: "queue",
    text: "Also add a regression test.",
  });
  assert.equal(fixture.streamInput.response.status, "admitted");
  assert.equal(fixture.streamInput.response.queue, "follow-up");
  assert.equal(fixture.streamInput.response.committed, true);
  assert.equal(
    record(fixture.speechStatus, "fixture speech status").selectedModelId,
    "parakeet-v3",
  );
  assert.equal(
    record(fixture.speechTranscription, "fixture speech transcription").modelId,
    "parakeet-v3",
  );
  assert.equal(
    fixture.botCapabilityCatalog.fileScopes.some((scope) => scope.kind === "full_mac"),
    true,
  );
  assert.deepEqual(
    new Set(fixture.events.map((event) => event.type)),
    new Set(
      AIDEN_REMOTE_EVENT_TYPES.filter(
        (type) =>
          type !== "task_update" && type !== "agents_update" && type !== "app_controls_changed",
      ),
    ),
  );
  assert.deepEqual(
    new Set(fixture.chatProgressEvents.map((event) => event.type)),
    new Set(["task_update", "agents_update", "app_controls_changed"]),
  );
  assert.equal(JSON.stringify(fixture).includes("/Users/"), false);
  assert.equal(JSON.stringify(fixture).includes("BEGIN PRIVATE KEY"), false);
});

test("shared manual pairing vector decrypts with the frozen cross-platform construction", async () => {
  const vector = record(await json("fixtures/manual-pairing-vector.json"), "manual vector");
  const bootstrap = record(vector.bootstrap, "manual bootstrap");
  const code = String(vector.code).replace(/-/gu, "");
  const payload = String(vector.payload);
  assert.match(code, /^[0-9A-HJKMNP-TV-Z]{20}$/u);
  assert.equal(bootstrap.kind, "aiden-manual-pairing-v1");
  assert.equal(bootstrap.protocolVersion, 1);
  assert.match(String(bootstrap.sessionId), /^pairing_[A-Za-z0-9_-]{32}$/u);

  const key = Buffer.from(
    hkdfSync(
      "sha256",
      Buffer.from(code, "ascii"),
      Buffer.from(String(bootstrap.salt), "base64url"),
      Buffer.from(`aiden-manual-pairing-v1\n${String(bootstrap.sessionId)}`, "utf8"),
      32,
    ),
  );
  const decipher = createDecipheriv(
    "aes-256-gcm",
    key,
    Buffer.from(String(bootstrap.nonce), "base64url"),
    { authTagLength: 16 },
  );
  decipher.setAAD(
    Buffer.from(
      `aiden-manual-pairing-v1\n${String(bootstrap.sessionId)}\n${String(bootstrap.expiresAt)}`,
      "utf8",
    ),
  );
  decipher.setAuthTag(Buffer.from(String(bootstrap.tag), "base64url"));
  const plaintext = Buffer.concat([
    decipher.update(Buffer.from(String(bootstrap.ciphertext), "base64url")),
    decipher.final(),
  ]).toString("utf8");
  assert.equal(plaintext, payload);
  assert.equal(JSON.stringify(bootstrap).includes(code), false);
  const decrypted = record(JSON.parse(payload), "pairing payload");
  const pairingBootstrap = record(decrypted.bootstrap, "pairing bootstrap");
  assert.match(String(pairingBootstrap.secret), /^[A-Za-z0-9_-]{43}$/u);
  assert.equal(JSON.stringify(bootstrap).includes(String(pairingBootstrap.secret)), false);
});

test("task progress projections reject multiple active tasks and dependency cycles", async () => {
  const fixture = parseAidenRemoteContractFixture(await json("fixtures/contract.json"));
  const multipleActive = structuredClone(fixture.taskProgress);
  multipleActive.tasks[2]!.status = "in_progress";
  assert.throws(
    () => parseAidenRemoteChatTaskProgress(multipleActive),
    /at most one in_progress task/u,
  );

  const cycle = structuredClone(fixture.taskProgress);
  cycle.tasks[0]!.blockedBy = [3];
  assert.throws(
    () => parseAidenRemoteChatTaskProgress(cycle),
    /blockedBy relationships must be acyclic/u,
  );
});

test("agent interrupt fixture stops one current-turn agent and rejects rosters that do not", async () => {
  const raw = (await json("fixtures/contract.json")) as Record<string, unknown>;
  const fixture = parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.server.features.includes("chat-agent-interrupt-v1"), true);
  const stopped = fixture.agentInterrupt.response.agents.find(
    (agent) => agent.agentId === fixture.agentInterrupt.agentId,
  );
  assert.equal(stopped?.state, "stopped");
  assert.equal(typeof stopped?.finishedAt, "string");
  assert.equal(fixture.agentInterrupt.response.turnId, fixture.agentRoster.turnId);

  const stillRunning = structuredClone(raw);
  const interrupt = record(stillRunning.agentInterrupt, "agentInterrupt");
  const agents = record(interrupt.response, "response").agents as Record<string, unknown>[];
  agents[0]!.state = "running";
  delete agents[0]!.finishedAt;
  assert.throws(() => parseAidenRemoteContractFixture(stillRunning), /must stop an agent/u);

  const unknownAgent = structuredClone(raw);
  record(unknownAgent.agentInterrupt, "agentInterrupt").agentId = "agent_fixture_missing";
  assert.throws(() => parseAidenRemoteContractFixture(unknownAgent), /must stop an agent/u);

  const unadvertised = structuredClone(raw);
  const server = record(unadvertised.server, "server");
  server.features = (server.features as string[]).filter(
    (feature) => feature !== "chat-agent-interrupt-v1",
  );
  assert.throws(() => parseAidenRemoteContractFixture(unadvertised), /chat agent interrupt/u);
});

test("revision 19 fixtures carry host health, host feed, run stream and run control shapes that fail closed", async () => {
  const raw = (await json("fixtures/contract.json")) as Record<string, unknown>;
  const fixture = parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.hostHealth?.instanceId, fixture.pairingBootstrap.instanceId);
  assert.equal(fixture.hostHealth?.contractRevision, fixture.contractRevision);
  assert.equal(fixture.hostFeedEvents?.[0]?.type, "snapshot");
  const runEvents = fixture.runEvents ?? [];
  const ended = runEvents[runEvents.length - 1];
  assert.equal(ended?.type, "run.ended");
  assert.equal(ended?.terminal, true);
  // run.ended reuses the last content sequence so a resumed cursor stays valid.
  assert.equal(ended?.sequence, runEvents[runEvents.length - 2]?.sequence);
  assert.equal(fixture.runControlError?.error.code, "approval_resolved");
  assert.equal(fixture.runControlError?.error.details?.decision, "deny");
  // Phones keep their mobile-only grants: the shared fixture never offers host grants.
  for (const capability of AIDEN_REMOTE_HOST_CAPABILITIES) {
    assert.equal(fixture.capabilities.includes(capability), false, capability);
  }

  const mutate = (change: (copy: Record<string, unknown>) => void) => {
    const copy = structuredClone(raw);
    change(copy);
    return () => parseAidenRemoteContractFixture(copy);
  };
  const snapshotWorkspace = (copy: Record<string, unknown>) => {
    const events = copy.hostFeedEvents as Record<string, unknown>[];
    const payload = record(events[0]!.payload, "snapshot payload");
    return (payload.workspaces as Record<string, unknown>[])[0]!;
  };
  assert.throws(
    mutate((copy) => {
      snapshotWorkspace(copy).repository = {
        canonicalKey: "https://user:token@github.com/example/aiden-fixture",
        relativePath: "",
      };
    }),
    /credential-free/u,
  );
  assert.throws(
    mutate((copy) => {
      snapshotWorkspace(copy).repository = {
        canonicalKey: "github.com/example/aiden-fixture",
        relativePath: "../escape",
      };
    }),
    /inside the repository/u,
  );
  assert.throws(
    mutate((copy) => {
      record(copy.hostHealth, "hostHealth").instanceId = "instance_other";
    }),
    /another instance/u,
  );
  assert.throws(
    mutate((copy) => {
      record(copy.hostHealth, "hostHealth").secret = "x";
    }),
    /unsupported field/u,
  );
  assert.throws(
    mutate((copy) => {
      (copy.hostFeedEvents as unknown[]).splice(1, 1);
    }),
    /one sequence at a time/u,
  );
  assert.throws(
    mutate((copy) => {
      const events = copy.runEvents as Record<string, unknown>[];
      events.push(structuredClone(events[events.length - 1]!));
    }),
    /after run\.ended/u,
  );
  assert.throws(
    mutate((copy) => {
      const error = record(record(copy.runControlError, "runControlError").error, "error");
      record(error.details, "details").decision = "maybe";
    }),
    /decision is invalid/u,
  );

  // Revision 23: the messages window carries the chat's metadata, held to the chat projection's rules.
  assert.equal(fixture.messagesWindow?.title, "Fixture review chat");
  assert.equal(fixture.messagesWindow?.modelId, "model_fixture");
  const window = (copy: Record<string, unknown>) => record(copy.messagesWindow, "messagesWindow");
  assert.throws(
    mutate((copy) => {
      delete window(copy).title;
    }),
  );
  assert.throws(
    mutate((copy) => {
      delete window(copy).modelId;
    }),
  );
  assert.throws(
    mutate((copy) => {
      window(copy).updatedAt = "2026-08-18T18:00:00.000Z";
    }),
  );
  // A revision-22 window predates the metadata, so it may not carry it.
  assert.throws(
    mutate((copy) => {
      copy.contractRevision = 22;
      record(copy.hostHealth, "hostHealth").contractRevision = 22;
    }),
    /unsupported field/u,
  );
});

test("pairing request fixtures only carry a sealed envelope for an approved request and fail closed", async () => {
  const raw = (await json("fixtures/contract.json")) as Record<string, unknown>;
  const fixture = parseAidenRemoteContractFixture(raw);
  const section = fixture.pairingRequests;
  assert.ok(section);
  assert.equal(section.feature, "pairing-requests-v1");
  assert.deepEqual(
    section.status.map((status) => [status.state, status.envelope !== undefined]),
    [
      ["pending", false],
      ["approved", true],
      ["denied", false],
    ],
  );
  assert.ok(section.matchCodeVectors.every((vector) => /^[0-9]{6}$/u.test(vector.matchCode)));

  const mutate = (change: (copy: Record<string, unknown>) => void) => {
    const copy = structuredClone(raw);
    change(copy.pairingRequests as Record<string, unknown>);
    return () => parseAidenRemoteContractFixture(copy);
  };
  const statuses = (copy: Record<string, unknown>) => copy.status as Record<string, unknown>[];
  assert.throws(
    mutate((copy) => {
      statuses(copy)[2]!.envelope = structuredClone(statuses(copy)[1]!.envelope);
    }),
    /Only an approved pairing request carries an envelope/u,
  );
  assert.throws(
    mutate((copy) => {
      delete statuses(copy)[1]!.envelope;
    }),
    /Only an approved pairing request carries an envelope/u,
  );
  assert.throws(
    mutate((copy) => {
      record(statuses(copy)[1]!.envelope, "envelope").requestId =
        "pairreq_BgsQFRofJCkuMzg9QkdMUVZbYGVqb3R5";
    }),
    /bound to its request/u,
  );
  assert.throws(
    mutate((copy) => {
      record(record(copy.create, "create").request, "request").deviceType = "iphone";
    }),
    /only from mac or linux/u,
  );
  assert.throws(
    mutate((copy) => {
      record(record(copy.create, "create").response, "response").credential = "secret";
    }),
    /unsupported field credential/u,
  );
  assert.throws(
    mutate((copy) => {
      (copy.matchCodeVectors as Record<string, unknown>[])[0]!.matchCode = "48334";
    }),
    /six digits/u,
  );
  assert.throws(
    mutate((copy) => {
      record(record(copy.reveal, "reveal").response, "response").hostNonce = "short";
    }),
    /32 bytes of unpadded base64url/u,
  );

  // Pairing requests arrived in revision 20: a revision-19 fixture still
  // parses without the section and is refused with it.
  const revision19 = structuredClone(raw);
  delete revision19.phoneRunEvents;
  delete revision19.peerRouteAdvertisement;
  delete revision19.mobileSimulators;
  revision19.contractRevision = 19;
  record(revision19.hostHealth, "hostHealth").contractRevision = 19;
  // The messages window's metadata is revision 23, so the older fixture omits it.
  const { chatId, revision, messages, hasOlder } = record(
    revision19.messagesWindow,
    "messagesWindow",
  );
  revision19.messagesWindow = { chatId, revision, messages, hasOlder };
  delete revision19.chatFork;
  delete revision19.spending;
  delete revision19.backgroundJobs;
  delete revision19.rawUploads;
  delete revision19.chatNewWorktree;
  // Bot chat activity is revision 30.
  delete revision19.botActivity;
  delete revision19.botActivityPrivacy;
  // Bot message attachments are revision 33.
  delete revision19.botAttachments;
  // Bot hand-offs and pause are revision 37.
  delete revision19.botHandoffs;
  delete revision19.botAccessRequests;
  delete revision19.botPlans;
  delete revision19.botAllowed;
  delete revision19.voiceInput;
  delete revision19.stoppedSteps;
  delete revision19.backgroundJobsChatSettled;
  delete revision19.continueInNewChat;
  delete revision19.streamRecovery;
  delete revision19.agentSlider;
  delete revision19.phoneDirection;
  delete revision19.liveVoice;
  delete revision19.agentWorktrees;
  delete revision19.agentBackground;
  delete revision19.agentControl;
  delete revision19.agentQuestions;
  delete revision19.agentAcceptance;
  delete revision19.agentCustom;
  delete revision19.agentUsage;
  delete revision19.agentWatchdog;
  delete revision19.agentWorkflows;
  delete revision19.agentWorkflowResume;
  delete revision19.seamlessSync;
  delete revision19.appProposals;
  // Bot issues on phones are revision 42.
  delete revision19.botIssues;
  // Schedule approval cards are revision 39.
  delete revision19.scheduleCards;
  // Bot shared images are revision 45.
  delete revision19.botImages;
  // Browser recordings are revision 46.
  delete revision19.browserRecordings;
  // Message visuals are revision 28.
  for (const message of record(revision19.chat, "chat").messages as Record<string, unknown>[])
    delete message.visuals;
  assert.throws(() => parseAidenRemoteContractFixture(revision19), /require contract revision 20/u);
  delete revision19.pairingRequests;
  assert.equal(parseAidenRemoteContractFixture(revision19).pairingRequests, undefined);
});

test("phone run fixtures carry the phone approval projection and arrive in revision 24", async () => {
  const raw = await json("fixtures/contract.json");
  const fixture = parseAidenRemoteContractFixture(raw);
  const approvals = (fixture.phoneRunEvents ?? [])
    .filter((event) => event.type === "approval_required")
    .map((event) => event.payload as Record<string, unknown>);
  assert.deepEqual(
    approvals.map((approval) => approval.canAllow),
    [true, false],
  );
  for (const approval of approvals) {
    assert.equal("details" in approval, false);
    assert.equal("detailsOmitted" in approval, false);
  }

  const mutate = (change: (copy: Record<string, unknown>) => void) => () => {
    const copy = structuredClone(raw) as Record<string, unknown>;
    change(copy);
    return parseAidenRemoteContractFixture(copy);
  };
  const phoneApproval = (copy: Record<string, unknown>) =>
    (copy.phoneRunEvents as Array<{ type: string; payload: Record<string, unknown> }>).filter(
      (event) => event.type === "approval_required",
    );
  assert.throws(
    mutate((copy) => {
      phoneApproval(copy)[0]!.payload.details = { kind: "scheduled-task" };
    }),
    /unsupported field details/u,
  );
  assert.throws(
    mutate((copy) => {
      phoneApproval(copy)[1]!.payload.scopes = ["once", "always"];
    }),
    /deny-only phone run approval offers no scopes/u,
  );
  assert.throws(
    mutate((copy) => {
      copy.contractRevision = 23;
      (copy.hostHealth as Record<string, unknown>).contractRevision = 23;
    }),
    /require contract revision 24/u,
  );
});

test("agent roster historical turn selectors are bounded, newest-first, and current-turn-free", async () => {
  const fixture = parseAidenRemoteContractFixture(await json("fixtures/contract.json"));
  const roster = fixture.agentRoster;
  assert.deepEqual(
    roster.previousTurns?.map((turn) => turn.turnId),
    ["turn_fixture_previous_02", "turn_fixture_previous_01"],
  );

  const currentTurn = structuredClone(roster);
  currentTurn.previousTurns![0]!.turnId = roster.turnId!;
  assert.throws(() => parseAidenRemoteChatAgentRoster(currentTurn), /exclude the current turn/u);

  const unordered = structuredClone(roster);
  [unordered.previousTurns![0], unordered.previousTurns![1]] = [
    unordered.previousTurns![1]!,
    unordered.previousTurns![0]!,
  ];
  assert.throws(() => parseAidenRemoteChatAgentRoster(unordered), /newest-first/u);

  const tooMany = structuredClone(roster);
  tooMany.previousTurns = Array.from(
    { length: AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS + 1 },
    (_, index) => ({
      turnId: `turn_previous_${index}`,
      startedAt: "2026-08-18T18:00:00.000Z",
    }),
  );
  assert.throws(() => parseAidenRemoteChatAgentRoster(tooMany), /bounded array/u);
});

test("OpenAPI freezes every planned route under authenticated Aiden v1 semantics", async () => {
  const document = record(await json("openapi.json"), "OpenAPI");
  assert.equal(document.openapi, "3.1.0");
  const info = record(document.info, "OpenAPI info");
  assert.equal(info.version, "1.0.0");
  const paths = record(document.paths, "OpenAPI paths");
  const requiredPaths = [
    "/providers",
    "/health",
    "/pairing/manual-bootstrap",
    "/pairing/exchange",
    "/server",
    "/device/identity",
    "/device/capabilities",
    "/device/push",
    "/device/push/test",
    "/device/push/live-activities/{runId}",
    "/workspaces",
    "/workspaces/{workspaceId}",
    "/workspace-browser/roots",
    "/workspace-browser/children",
    "/workspace-browser/selections",
    "/chat-summaries",
    "/chats",
    "/chats/{chatId}",
    "/chats/{chatId}/read",
    "/chats/{chatId}/triage",
    "/chats/{chatId}/move",
    "/chats/{chatId}/worktree",
    "/chats/{chatId}/fork",
    "/chats/{chatId}/fork-summary/{action}",
    "/chats/{chatId}/tasks",
    "/chats/{chatId}/agents",
    "/chats/{chatId}/agents/{agentId}/interrupt",
    "/chats/{chatId}/agents/{agentId}/steer",
    "/chats/{chatId}/agents/{agentId}/retry",
    "/chats/{chatId}/agents/{agentId}/detach",
    "/chats/{chatId}/workflows/{workflowId}/resume",
    "/chats/{chatId}/agents/{agentId}/discard-worktree",
    "/chats/{chatId}/agents/{agentId}/questions/{questionId}/answer",
    "/chats/{chatId}/context",
    "/chats/{chatId}/skills",
    "/chats/{chatId}/progress/events",
    "/chats/{chatId}/turns",
    "/chats/{chatId}/attachments",
    "/chats/{chatId}/attachments/{attachmentId}",
    "/chats/{chatId}/attachments/{attachmentId}/content",
    "/chats/{chatId}/spending",
    "/chats/{chatId}/spending/allow-more",
    "/chats/{chatId}/jobs",
    "/chats/{chatId}/jobs/{jobId}/stop",
    "/chats/{chatId}/visuals/{visualId}/document",
    "/bots",
    "/bots/{botId}",
    "/bot-presets",
    "/bots/from-preset",
    "/bots/{botId}/session",
    "/bots/{botId}/session/entries",
    "/bots/{botId}/session/events",
    "/bots/{botId}/messages",
    "/bots/{botId}/attachments",
    "/bots/{botId}/attachments/{attachmentId}",
    "/bots/{botId}/resume",
    "/bots/{botId}/dismiss",
    "/bots/{botId}/queued/{submissionId}/withdraw",
    "/bots/{botId}/stop",
    "/bots/{botId}/questions/{waitId}/answer",
    "/bots/{botId}/handoffs/{waitId}/answer",
    "/bots/{botId}/handoffs/{waitId}/open-on-mac",
    "/bots/{botId}/spending",
    "/bots/{botId}/spending/allow-more",
    "/bots/{botId}/issues/{issueId}/act",
    "/bots/{botId}/pause",
    "/bots/{botId}/routines",
    "/bots/{botId}/routines/{routineId}",
    "/bots/{botId}/connection-requests",
    "/bots/{botId}/memory",
    "/bots/{botId}/memory/edits",
    "/bots/{botId}/routine-proposals/{proposalId}/respond",
    "/bots/{botId}/routine-suggestions",
    "/bots/routine-notifications",
    "/bot-conversations",
    "/bots/{botId}/chats",
    "/bot-capabilities",
    "/bots/{botId}/capabilities",
    "/bot-conversations/{chatId}/files",
    "/bot-conversations/{chatId}/files/{fileId}",
    "/bots/{botId}/avatar",
    "/bots/{botId}/avatar/{assetRevision}",
    "/streams/{streamId}",
    "/streams/{streamId}/events",
    "/streams/{streamId}/approval",
    "/streams/{streamId}/question",
    "/streams/{streamId}/cancel",
    "/streams/{streamId}/inputs",
    "/approvals/{approvalId}/respond",
    "/questions/{promptId}/respond",
    "/models",
    "/speech",
    "/speech/models/{modelId}/download",
    "/speech/models/{modelId}",
    "/speech/transcriptions",
    "/usage",
    "/workspaces/{workspaceId}/files",
    "/workspaces/{workspaceId}/files/by-path",
    "/workspaces/{workspaceId}/files/{fileId}",
    "/workspaces/{workspaceId}/git/review",
    "/workspaces/{workspaceId}/git/diff",
    "/workspaces/{workspaceId}/git/branches",
    "/workspaces/{workspaceId}/git/checkout",
    "/workspaces/{workspaceId}/git/commit",
    "/workspaces/{workspaceId}/git/push-capability",
    "/workspaces/{workspaceId}/git/push",
    "/workspaces/{workspaceId}/git/compare",
    "/workspaces/{workspaceId}/git/comparison-diff",
    "/workspaces/{workspaceId}/git/worktrees",
    "/workspaces/{workspaceId}/git/managed-worktree",
    "/scheduled-tasks",
    "/scheduled-tasks/{taskId}",
    "/scheduled-tasks/{taskId}/pause",
    "/scheduled-tasks/{taskId}/resume",
    "/scheduled-tasks/{taskId}/run",
    "/scheduled-tasks/{taskId}/runs",
    "/scheduled-tasks/notifications",
    "/scheduled-tasks/preview",
    "/scheduled-tasks/scripts",
    "/scheduled-tasks/mcp-servers",
    "/memory/settings",
    "/scheduled-tasks/settings",
    "/simulators",
    "/simulators/open",
    "/simulators/shutdown",
    "/simulators/settings",
    "/simulators/action",
    "/simulators/hub/{hubPath}",
    "/read-aloud",
    "/chats/{chatId}/read-aloud",
    "/chats/{chatId}/read-aloud/stop",
    "/chats/{chatId}/read-aloud/audio/{jobId}/{segment}/{offset}",
    "/host/events",
    "/inbox/events",
    "/chats/{chatId}/messages",
    "/chats/{chatId}/runs/current/prompt",
    "/chats/{chatId}/runs/current/events",
    "/runs/{runId}/events",
    "/runs/{runId}/cancel",
    "/runs/{runId}/approvals/{approvalId}/respond",
    "/runs/{runId}/questions/{promptId}/respond",
    "/runs/{runId}/inputs",
    "/pairing/requests",
    "/pairing/requests/{requestId}/reveal",
    "/pairing/requests/{requestId}",
    "/chats/{chatId}/controls/{panelId}",
    "/chats/{chatId}/proposals/{proposalId}",
    "/bots/{botId}/session/images/{entryId}",
    "/chats/{chatId}/recordings/{recordingId}",
    "/bots/{botId}/open-work",
    "/bots/{botId}/open-work/{itemId}/evidence/{kind}",
    "/bots/{botId}/watches",
    "/bots/{botId}/watches/sources",
    "/bots/{botId}/watches/test",
    "/bots/{botId}/watches/{watchId}",
    "/bots/{botId}/watches/{watchId}/enabled",
    "/bots/{botId}/watches/{watchId}/run",
    "/bots/{botId}/routine-models/{routineId}",
    "/bots/{botId}/routine-models/{routineId}/catalog",
    "/bots/{botId}/routine-models/{routineId}/runs",
    "/bots/{botId}/routine-resume-status",
    "/bots/{botId}/routine-models",
    "/bots/{botId}/peers",
    "/bots/{botId}/peers/catalog",
    "/bots/{botId}/peer-exchanges",
    "/bots/{botId}/peer-exchanges/{exchangeId}",
    "/bots/{botId}/peer-exchanges/{exchangeId}/stop",
    "/bots/{botId}/peer-exchanges/{exchangeId}/evidence/{kind}",
    "/bots/messaging",
    "/bots/{botId}/allowed",
    "/bots/{botId}/allowed/{entryId}/remove",
    "/bots/{botId}/plans/{planId}/respond",
    "/bots/{botId}/access-requests/{waitId}/answer",
    // Revision 61: approval settings, settings changes and suggestions.
    "/approvals/mode",
    "/approvals/rules",
    "/approvals/rules/picker",
    "/approvals/rules/change",
    "/approvals/rules/remove",
    "/bots/{botId}/settings-changes/{changeId}/respond",
    "/bots/{botId}/skill-proposals/{proposalId}/respond",
    "/bots/{botId}/lessons/{lessonId}/respond",
    "/bots/{botId}/lessons/{lessonId}/remove",
    "/bots/{botId}/learning/{changeId}/undo",
    // Revision 71: spend by Bot, keep-awake and workspace artifacts.
    "/spending/bots",
    "/server/keep-awake",
    "/workspaces/{workspaceId}/artifacts",
    "/workspaces/{workspaceId}/artifacts/{artifactId}/document",
    // Revision 72: Live voice.
    "/live",
    "/live/sessions",
    "/live/sessions/{liveSessionId}",
    "/live/sessions/{liveSessionId}/events",
    "/live/sessions/{liveSessionId}/audio",
    "/live/sessions/{liveSessionId}/frames",
  ];
  assert.deepEqual(Object.keys(paths), requiredPaths);
  assert.deepEqual(document.security, [{ deviceBearer: [], protocolVersion: [] }]);
  const securitySchemes = record(
    record(document.components, "components").securitySchemes,
    "security schemes",
  );
  assert.deepEqual(securitySchemes.protocolVersion, {
    type: "apiKey",
    in: "header",
    name: "Aiden-Protocol-Version",
    description: "Must be exactly 1.",
  });
  const schemas = record(record(document.components, "components").schemas, "schemas");
  const pairingRequestProperties = record(
    record(schemas.PairingExchangeRequest, "PairingExchangeRequest").properties,
    "PairingExchangeRequest properties",
  );
  assert.deepEqual(record(pairingRequestProperties.deviceType, "deviceType").enum, [
    "iphone",
    "ipad",
    "android",
    "mac",
    "linux",
  ]);
  assert.deepEqual(
    record(pairingRequestProperties.acceptsBotCapabilities, "acceptsBotCapabilities"),
    {
      type: "boolean",
      description:
        "Explicitly accepts the Bot capability vocabulary and the additive serverCapabilities projection. Bot grants are never issued when this field is absent or false.",
    },
  );
  assert.equal(
    record(pairingRequestProperties.acceptsProgressCapabilities, "acceptsProgressCapabilities")
      .type,
    "boolean",
  );
  const pairingResponseCapabilities = record(
    record(
      record(schemas.PairingExchangeResponse, "PairingExchangeResponse").properties,
      "PairingExchangeResponse properties",
    ).capabilities,
    "PairingExchangeResponse capabilities",
  );
  assert.deepEqual(
    record(pairingResponseCapabilities.items, "pairing capability items").enum,
    PAIRING_CAPABILITIES,
  );
  assert.deepEqual(
    record(
      record(
        record(
          record(schemas.DeviceCapabilitiesUpdateRequest, "update request").properties,
          "update request properties",
        ).accepts,
        "accepts",
      ).items,
      "accepts items",
    ).enum,
    AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES,
  );
  // Revision 19 vocabularies: the documented SSE envelopes enumerate exactly
  // the event types and run states the host emits.
  const hostFeedEvent = record(schemas.HostFeedEvent, "HostFeedEvent");
  assert.deepEqual(
    record(record(hostFeedEvent.properties, "HostFeedEvent properties").type, "host feed type")
      .enum,
    AIDEN_REMOTE_HOST_FEED_EVENT_TYPES,
  );
  const runEvent = record(schemas.RunEvent, "RunEvent");
  assert.deepEqual(
    record(record(runEvent.properties, "RunEvent properties").type, "run event type").enum,
    AIDEN_REMOTE_RUN_EVENT_TYPES,
  );
  assert.deepEqual(record(schemas.RunState, "RunState").enum, AIDEN_REMOTE_RUN_STATES);
  for (const route of [
    "/runs/{runId}/cancel",
    "/runs/{runId}/approvals/{approvalId}/respond",
    "/runs/{runId}/questions/{promptId}/respond",
    "/runs/{runId}/inputs",
  ]) {
    const post = record(record(paths[route], route).post, `${route} post`);
    assert.equal(post["x-aiden-capability"], "runs:control", route);
    assert(
      (post.parameters as Array<Record<string, unknown>>).some(
        (parameter) => parameter.$ref === "#/components/parameters/IdempotencyKey",
      ),
      `${route} requires an Idempotency-Key`,
    );
  }
  const serverSchema = record(schemas.Server, "Server");
  const serverProperties = record(serverSchema.properties, "Server properties");
  assert.deepEqual(
    record(
      record(serverProperties.capabilities, "device capabilities").items,
      "device capability items",
    ).enum,
    AIDEN_REMOTE_CAPABILITIES,
  );
  assert.deepEqual(
    record(
      record(serverProperties.serverCapabilities, "server capabilities").items,
      "server capability items",
    ).enum,
    AIDEN_REMOTE_CAPABILITIES,
  );
  assert.equal((serverSchema.required as unknown[]).includes("serverCapabilities"), false);
  assert.equal((serverSchema.required as unknown[]).includes("deviceName"), false);
  const serverFeatures = record(serverProperties.features, "server features");
  assert.equal(serverFeatures.maxItems, AIDEN_REMOTE_MAX_SERVER_FEATURES);
  assert.equal(serverFeatures.uniqueItems, true);
  assert.deepEqual(record(serverFeatures.items, "server feature token"), {
    type: "string",
    minLength: 1,
    maxLength: AIDEN_REMOTE_MAX_SERVER_FEATURE_LENGTH,
    pattern: "^[a-z0-9][a-z0-9-]{0,63}$",
  });
  assert.deepEqual(record(serverProperties.deviceName, "device name"), {
    type: "string",
    description: "Presentation-only label currently stored for the authenticated client device.",
    minLength: 1,
    maxLength: 80,
  });
  const identityPatch = record(
    record(paths["/device/identity"], "device identity").patch,
    "device identity patch",
  );
  assert.equal(identityPatch["x-aiden-capability"], "server:read");
  const capabilitiesPost = record(
    record(paths["/device/capabilities"], "device capabilities").post,
    "device capabilities post",
  );
  assert.equal(capabilitiesPost["x-aiden-capability"], "server:read");
  const tasksGet = record(
    record(paths["/chats/{chatId}/tasks"], "chat tasks").get,
    "chat tasks get",
  );
  assert.equal(tasksGet["x-aiden-capability"], "chat:read");
  assert.deepEqual(tasksGet["x-aiden-capabilities"], ["chat:read", "tasks:read"]);
  const agentsGet = record(
    record(paths["/chats/{chatId}/agents"], "chat agents").get,
    "chat agents get",
  );
  assert.equal(agentsGet["x-aiden-capability"], "chat:read");
  assert.deepEqual(agentsGet["x-aiden-capabilities"], ["chat:read", "agents:read"]);
  const agentInterruptPost = record(
    record(paths["/chats/{chatId}/agents/{agentId}/interrupt"], "chat agent interrupt").post,
    "chat agent interrupt post",
  );
  assert.equal(agentInterruptPost["x-aiden-capability"], "chat:write");
  assert.deepEqual(agentInterruptPost["x-aiden-capabilities"], ["chat:write", "agents:read"]);
  assert.equal(agentInterruptPost["x-aiden-archived-access"], "mutation_blocked");
  const skillsGet = record(
    record(paths["/chats/{chatId}/skills"], "chat skills").get,
    "chat skills get",
  );
  assert.equal(skillsGet["x-aiden-capability"], "chat:read");
  assert.deepEqual(skillsGet["x-aiden-capabilities"], ["chat:read", "skills:invoke"]);
  const progressEventsGet = record(
    record(paths["/chats/{chatId}/progress/events"], "chat progress events").get,
    "chat progress events get",
  );
  assert.equal(progressEventsGet["x-aiden-capability"], "chat:read");
  assert.deepEqual(
    record(
      record(
        record(schemas.ChatTaskProgress, "ChatTaskProgress").properties,
        "ChatTaskProgress properties",
      ).availability,
      "task availability",
    ).enum,
    ["ready", "unavailable"],
  );
  assert.equal(
    record(
      record(
        record(schemas.ChatAgentRoster, "ChatAgentRoster").properties,
        "ChatAgentRoster properties",
      ).agents,
      "roster agents",
    ).maxItems,
    64,
  );
  assert.equal(
    record(
      record(
        record(schemas.ChatAgentRoster, "ChatAgentRoster").properties,
        "ChatAgentRoster properties",
      ).previousTurns,
      "roster previousTurns",
    ).maxItems,
    AIDEN_REMOTE_CHAT_MAX_PREVIOUS_TURNS,
  );
  const previousTurnSchema = record(schemas.ChatPreviousTurn, "ChatPreviousTurn");
  assert.deepEqual(previousTurnSchema.required, ["turnId", "startedAt"]);
  const chatProperties = record(record(schemas.Chat, "Chat").properties, "Chat properties");
  assert.equal(record(chatProperties.botId, "Chat botId").maxLength, 160);
  const providerSchema = record(schemas.Provider, "Provider schema");
  const providerModels = record(
    record(providerSchema.properties, "Provider properties").models,
    "Provider models",
  );
  const modelProperties = record(
    record(record(providerModels.items, "Provider model").properties, "Provider model properties"),
    "Provider model properties",
  );
  assert.deepEqual(Object.keys(modelProperties), [
    "id",
    "label",
    "supportsImages",
    "thinkingLevels",
    "defaultThinkingLevel",
    "thinkingCanDisable",
    "hidden",
  ]);
  const healthGet = record(record(paths["/health"], "health").get, "health get");
  assert.deepEqual(healthGet.security, []);
  const pairingPost = record(record(paths["/pairing/exchange"], "pairing").post, "pairing post");
  assert.deepEqual(pairingPost.security, []);
  const manualPairingPost = record(
    record(paths["/pairing/manual-bootstrap"], "manual pairing").post,
    "manual pairing post",
  );
  assert.deepEqual(manualPairingPost.security, []);

  const methods = new Set(["get", "post", "put", "patch", "delete"]);
  // Only readiness and pairing admission are reachable without a credential.
  const unauthenticatedRoutes = new Set([
    "/health",
    "/pairing/exchange",
    "/pairing/manual-bootstrap",
    "/pairing/requests",
    "/pairing/requests/{requestId}/reveal",
    "/pairing/requests/{requestId}",
  ]);
  for (const [route, pathValue] of Object.entries(paths)) {
    const operations = Object.entries(record(pathValue, route)).filter(([method]) =>
      methods.has(method),
    );
    const publicOperations = operations.filter(
      ([, operationValue]) => JSON.stringify(record(operationValue, route).security) === "[]",
    );
    assert.equal(
      publicOperations.length,
      unauthenticatedRoutes.has(route) ? operations.length : 0,
      `${route} must be either entirely public pairing/readiness or entirely authenticated`,
    );
    if (!unauthenticatedRoutes.has(route)) {
      const inherited =
        (record(pathValue, route).parameters as Array<Record<string, unknown>> | undefined) ?? [];
      assert(
        inherited.some((parameter) => parameter.$ref === "#/components/parameters/ProtocolVersion"),
        `${route} must require the exact protocol-version header`,
      );
    }
    for (const [method, operationValue] of operations) {
      const operationRecord = record(operationValue, `${method} ${route}`);
      if (unauthenticatedRoutes.has(route)) continue;
      assert(
        AIDEN_REMOTE_CAPABILITIES.includes(
          operationRecord["x-aiden-capability"] as (typeof AIDEN_REMOTE_CAPABILITIES)[number],
        ),
        `${method} ${route} must name a known capability`,
      );
    }
  }

  const resolveLocalReference = (reference: string): unknown => {
    assert.match(reference, /^#\//, `Only local OpenAPI references are allowed: ${reference}`);
    return reference
      .slice(2)
      .split("/")
      .map((segment) => segment.split("~1").join("/").split("~0").join("~"))
      .reduce<unknown>((current, segment) => record(current, reference)[segment], document);
  };
  const inspectReferences = (value: unknown): void => {
    if (Array.isArray(value)) {
      value.forEach(inspectReferences);
      return;
    }
    if (!value || typeof value !== "object") return;
    for (const [key, child] of Object.entries(value as Record<string, unknown>)) {
      if (key === "$ref") {
        if (typeof child !== "string") throw new Error("OpenAPI $ref must be a string.");
        assert.notEqual(
          resolveLocalReference(child),
          undefined,
          `Unresolved OpenAPI reference ${child}`,
        );
      } else {
        inspectReferences(child);
      }
    }
  };
  inspectReferences(document);
});

test("Bot OpenAPI freezes bounded DTOs, conjunctive grants, and privacy-safe routes", async () => {
  const document = record(await json("openapi.json"), "OpenAPI");
  const paths = record(document.paths, "paths");
  const schemas = record(record(document.components, "components").schemas, "schemas");
  const parameters = record(record(document.components, "components").parameters, "parameters");
  const operation = (route: string, method: string) =>
    record(record(paths[route], route)[method], `${method} ${route}`);
  const responseSchemaRef = (route: string, method: string, status: string) => {
    const responses = record(operation(route, method).responses, `${method} ${route} responses`);
    const response = record(responses[status], `${method} ${route} ${status}`);
    const content = record(response.content, `${method} ${route} ${status} content`);
    return record(record(content["application/json"], "application/json").schema, "response schema")
      .$ref;
  };
  const requestSchemaRef = (route: string, method: string) => {
    const requestBody = record(
      operation(route, method).requestBody,
      `${method} ${route} requestBody`,
    );
    const content = record(requestBody.content, `${method} ${route} request content`);
    return record(record(content["application/json"], "application/json").schema, "request schema")
      .$ref;
  };

  const botIdQuery = record(parameters.BotIdQuery, "BotIdQuery");
  assert.equal(botIdQuery.name, "botId");
  assert.equal(botIdQuery.in, "query");
  assert.equal(botIdQuery.required, false);
  assert.deepEqual(record(botIdQuery.schema, "BotIdQuery schema"), {
    type: "string",
    minLength: 1,
    maxLength: 160,
    pattern: "^[A-Za-z0-9._:-]+$",
  });
  assert.deepEqual(operation("/bot-capabilities", "get").parameters, [
    { $ref: "#/components/parameters/BotIdQuery" },
  ]);

  assert.deepEqual(record(document["x-aiden-json-response-emission"], "JSON response emission"), {
    maximumUtf8Bytes: AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES,
    overflowStatus: 413,
    overflowErrorCode: "payload_too_large",
    atomic: true,
  });
  const privateResponseFields = record(
    document["x-aiden-context-private-response-fields"],
    "context-private response fields",
  );
  assert.deepEqual(privateResponseFields.appliesTo, [
    "Chat",
    "ChatSummary",
    "Bot",
    "ChatTaskProgress",
    "ChatAgentRoster",
  ]);
  assert.equal(privateResponseFields.recursive, true);
  assert.equal(
    privateResponseFields.normalization,
    "Remove hyphens, underscores, periods, and whitespace, then lowercase before comparison.",
  );
  assert.deepEqual(privateResponseFields.allowedSchemaProperties, ["BotDetail.instructions"]);
  assert.deepEqual(privateResponseFields.chatSummaryOnlyForbiddenNormalizedNames, [
    "messages",
    "attachments",
    "htmlartifacts",
    "outcome",
    "timeline",
    "reasoning",
    "botid",
    "providerid",
    "modelid",
    "preview",
  ]);
  assert.deepEqual(privateResponseFields.forbiddenNormalizedNames, [
    "credential",
    "credentials",
    "secret",
    "secrets",
    "apikey",
    "token",
    "accesstoken",
    "refreshtoken",
    "header",
    "headers",
    "endpoint",
    "path",
    "prompt",
    "instructions",
    "openinggreeting",
    "argument",
    "arguments",
    "args",
    "toolargument",
    "toolarguments",
    "toolargs",
    "result",
    "results",
    "toolresult",
    "toolresults",
    "reasoning",
    "reasoningcontent",
    "authorization",
    "credentialdigest",
    "providerfingerprint",
    "mcpserverbindings",
    "folderpath",
    "repositorypath",
    "worktreepath",
    "worktreegitdir",
    "ownershiptoken",
    "worktreedevice",
    "worktreeinode",
    "createdfromhead",
    "canonicalpath",
    "absolutepath",
    "scriptpath",
    "managedhomepath",
    "managedworkspacepath",
    "workspacepath",
    "bothomepath",
    "systemprompt",
    "skillcontent",
    "skillcontents",
    "skillpath",
    "skillpaths",
    "providercredential",
    "mcpcredential",
    "connectioncredential",
    "authorizationheader",
    "providerheaders",
    "mcpheaders",
    "connectionheaders",
    "providerapikey",
    "mcpapikey",
    "connectionapikey",
    "credentialmaterial",
    "assetfilename",
    "avatarassetfilename",
    "temporaryasseturl",
    "temporaryurl",
    "environment",
    "stdout",
    "stderr",
  ]);
  assert.deepEqual([...BASE_PRIVATE_WIRE_KEYS], privateResponseFields.forbiddenNormalizedNames);

  const conjunctiveCapabilities = new Map<string, readonly AidenRemoteCapability[]>([
    ["get /bots", ["bot:read"]],
    ["post /bots", ["bot:read", "bot:write"]],
    ["put /bots/messaging", ["bot:write", "bot:messaging"]],
    ["get /bots/{botId}", ["bot:read"]],
    ["patch /bots/{botId}", ["bot:read", "bot:write"]],
    ["delete /bots/{botId}", ["bot:read", "bot:write"]],
    ["get /bot-presets", ["bot:read"]],
    ["post /bots/from-preset", ["bot:read", "bot:write"]],
    ["get /bots/{botId}/session", ["bot:read", "chat:read"]],
    ["get /bots/{botId}/session/events", ["bot:read", "chat:read"]],
    ["post /bots/{botId}/messages", ["bot:read", "bot:write", "chat:write"]],
    ["post /bots/{botId}/resume", ["bot:read", "bot:write"]],
    ["post /bots/{botId}/dismiss", ["bot:read", "bot:write"]],
    ["post /bots/{botId}/stop", ["bot:read", "bot:write"]],
    ["post /bots/{botId}/questions/{waitId}/answer", ["bot:read", "bot:write"]],
    ["post /bots/{botId}/handoffs/{waitId}/answer", ["bot:read", "bot:write", "bot:handoffs"]],
    ["post /bots/{botId}/handoffs/{waitId}/open-on-mac", ["bot:read", "bot:write", "bot:handoffs"]],
    ["post /bots/{botId}/issues/{issueId}/act", ["bot:read", "bot:write", "bot:issues"]],
    ["post /bots/{botId}/pause", ["bot:read", "bot:write", "bot:handoffs"]],
    ["delete /bots/{botId}/pause", ["bot:read", "bot:write", "bot:handoffs"]],
    ["get /bots/{botId}/routines", ["bot:read"]],
    ["post /bots/{botId}/routines", ["bot:read", "bot:write"]],
    ["patch /bots/{botId}/routines/{routineId}", ["bot:read", "bot:write"]],
    ["delete /bots/{botId}/routines/{routineId}", ["bot:read", "bot:write"]],
    ["post /bots/{botId}/connection-requests", ["bot:read", "bot:write"]],
    ["get /bot-conversations", ["bot:read", "chat:read"]],
    ["post /bots/{botId}/chats", ["bot:read", "bot:write", "chat:write"]],
    ["get /bot-capabilities", ["bot:read"]],
    ["patch /bots/{botId}/capabilities", ["bot:read", "bot:write"]],
    ["get /bot-conversations/{chatId}/files", ["bot:read", "files:read"]],
    ["get /bot-conversations/{chatId}/files/{fileId}", ["bot:read", "files:read"]],
    ["put /bot-conversations/{chatId}/files/{fileId}", ["bot:read", "bot:write", "files:write"]],
    ["put /bots/{botId}/avatar", ["bot:read", "bot:write"]],
    ["delete /bots/{botId}/avatar", ["bot:read", "bot:write"]],
    ["get /bots/{botId}/avatar/{assetRevision}", ["bot:read"]],
  ]);
  for (const [operationKey, expected] of conjunctiveCapabilities) {
    const separator = operationKey.indexOf(" ");
    const method = operationKey.slice(0, separator);
    const route = operationKey.slice(separator + 1);
    const value = operation(route, method);
    assert.deepEqual(value["x-aiden-capabilities"], expected, operationKey);
    assert(expected.includes(value["x-aiden-capability"] as AidenRemoteCapability));
  }
  for (const [schemaName, index, field] of [
    ["PairingExchangeResponse", 0, "capabilities"],
    ["Server", 0, "capabilities"],
    ["Server", 1, "serverCapabilities"],
  ] as const) {
    const conditions = record(schemas[schemaName], schemaName).allOf as unknown[];
    const condition = record(conditions[index], `${schemaName} ${field} implication`);
    const whenProperties = record(
      record(condition.if, "implication if").properties,
      "implication if properties",
    );
    const thenProperties = record(
      record(condition.then, "implication then").properties,
      "implication then properties",
    );
    assert.equal(
      record(record(whenProperties[field], `${field} write`).contains, `${field} write contains`)
        .const,
      "bot:write",
    );
    assert.equal(
      record(record(thenProperties[field], `${field} read`).contains, `${field} read contains`)
        .const,
      "bot:read",
    );
  }

  assert.deepEqual(record(record(parameters.BotId, "BotId").schema, "BotId schema"), {
    type: "string",
    minLength: 1,
    maxLength: 160,
    pattern: "^[A-Za-z0-9._:-]+$",
  });
  assert.deepEqual(
    record(record(parameters.AssetRevision, "AssetRevision").schema, "AssetRevision schema"),
    {
      type: "string",
      minLength: 1,
      maxLength: 128,
      pattern: "^[A-Za-z0-9._:-]+$",
    },
  );

  const closedBotSchemas = [
    "BotAvatarAsset",
    "BotAvatarView",
    "BotSummary",
    "BotSessionState",
    "BotSession",
    "BotMessageRequest",
    "BotMessageReceipt",
    "BotRoutine",
    "BotRoutineList",
    "BotRoutineCreateRequest",
    "BotRoutineUpdateRequest",
    "BotConnectionRequest",
    "BotConnectionRequestReceipt",
    "BotPresetList",
    "BotPresetCreateRequest",
    "BotPresetCreateResult",
    "BotList",
    "BotCapabilityOption",
    "BotFileScopeOption",
    "BotProviderModelOption",
    "BotProviderOption",
    "BotCapabilityCatalog",
    "BotCustomSelection",
    "BotDetail",
    "BotCreateRequest",
    "BotIdentityPatch",
    "BotConversationItem",
    "BotConversationPage",
    "BotAvatarUploadRequest",
    "BotHandoff",
    "BotHandoffAnswerRequest",
    "BotHandoffAnswerReceipt",
    "BotHandoffOpenOnMacReceipt",
  ];
  for (const name of closedBotSchemas) {
    // A schema composed with allOf closes over everything it evaluates instead.
    const schema = record(schemas[name], name);
    assert.equal(
      schema.additionalProperties ?? schema.unevaluatedProperties,
      false,
      `${name} must be closed`,
    );
  }
  for (const name of ["BotAccessView", "BotAccessUpdateRequest", "BotChatCreateRequest"]) {
    const variants = record(schemas[name], name).oneOf;
    assert(Array.isArray(variants));
    assert.equal(variants.length, 2);
    variants.forEach((variant, index) => {
      assert.equal(record(variant, `${name}[${index}]`).additionalProperties, false);
    });
  }
  const avatarSchema = record(schemas.BotSemanticAvatar, "BotSemanticAvatar");
  assert.deepEqual(avatarSchema.required, ["version", "shape", "color"]);
  assert.equal(avatarSchema.additionalProperties, false);
  const avatarProperties = record(avatarSchema.properties, "BotSemanticAvatar properties");
  assert.deepEqual(record(avatarProperties.color, "avatar color").enum, [
    ...AIDEN_REMOTE_BOT_AVATAR_COLOR_VALUES,
  ]);
  assert.equal((record(avatarProperties.color, "avatar color").enum as unknown[]).length, 12);

  const botSummary = record(schemas.BotSummary, "BotSummary");
  const botSummaryProperties = record(botSummary.properties, "BotSummary properties");
  assert.deepEqual(botSummary.required, [
    "id",
    "name",
    "purpose",
    "avatar",
    "health",
    "createdAt",
    "updatedAt",
    "revision",
  ]);
  assert.equal(
    "instructions" in botSummaryProperties,
    false,
    "Bot summaries must not expose instructions",
  );
  assert.equal(record(botSummaryProperties.id, "BotSummary id").maxLength, 160);
  assert.equal(record(botSummaryProperties.purpose, "BotSummary purpose").maxLength, 280);
  assert.equal(botSummary["x-aiden-updated-at-not-before-created-at"], true);
  assert.deepEqual(record(schemas.BotHealth, "BotHealth").enum, [
    "ready",
    "degraded",
    "unavailable",
  ]);
  for (const name of ["BotSummary", "BotDetail"]) {
    assert.equal(
      "archivedAt" in record(record(schemas[name], name).properties, name),
      false,
      `${name} carries no archivedAt`,
    );
  }
  const botListProperties = record(
    record(schemas.BotList, "BotList").properties,
    "BotList properties",
  );
  assert.equal(record(botListProperties.bots, "Bot list items").maxItems, 256);
  assert.equal(record(botListProperties.maxBots, "Bot list maximum").const, 256);

  const botDetailProperties = record(
    record(schemas.BotDetail, "BotDetail").properties,
    "BotDetail properties",
  );
  assert.equal(
    record(schemas.BotDetail, "BotDetail")["x-aiden-updated-at-not-before-created-at"],
    true,
  );
  assert.equal(record(botDetailProperties.instructions, "instructions").maxLength, 32_000);
  // Revision 27 retired the greeting: never emitted, accepted and ignored in requests.
  assert.equal("openingGreeting" in botDetailProperties, false);
  assert.equal(
    record(botDetailProperties.access, "Bot access").$ref,
    "#/components/schemas/BotAccessView",
  );
  const botModelSelection = record(botDetailProperties.modelSelection, "Bot model selection");
  assert.deepEqual(botModelSelection.required, ["providerId", "modelId"]);
  const createRequest = record(schemas.BotCreateRequest, "BotCreateRequest");
  assert.equal(createRequest["x-aiden-provider-model-must-be-currently-available"], true);
  assert.deepEqual(createRequest.required, ["name", "avatar"]);
  assert.deepEqual(Object.keys(record(createRequest.properties, "BotCreateRequest properties")), [
    "name",
    "purpose",
    "openingGreeting",
    "instructions",
    "avatar",
    "access",
  ]);
  assert.equal(
    record(record(createRequest.properties, "BotCreateRequest properties").access, "create access")
      .$ref,
    "#/components/schemas/BotAccessUpdateRequest",
  );
  const identityPatch = record(schemas.BotIdentityPatch, "BotIdentityPatch");
  assert.equal(identityPatch.minProperties, 1);
  assert.deepEqual(Object.keys(record(identityPatch.properties, "BotIdentityPatch properties")), [
    "name",
    "purpose",
    "openingGreeting",
    "instructions",
    "avatar",
    "chatActivity",
    "botMessaging",
  ]);

  const conversationPageProperties = record(
    record(schemas.BotConversationPage, "BotConversationPage").properties,
    "BotConversationPage properties",
  );
  assert.equal(record(conversationPageProperties.conversations, "conversations").maxItems, 50);
  const conversationProperties = record(
    record(schemas.BotConversationItem, "BotConversationItem").properties,
    "BotConversationItem properties",
  );
  assert.equal(
    record(schemas.BotConversationItem, "BotConversationItem")[
      "x-aiden-updated-at-not-before-created-at"
    ],
    true,
  );
  assert.equal(record(conversationProperties.preview, "preview").maxLength, 500);
  assert.deepEqual(record(conversationProperties.activityState, "activityState").enum, [
    "idle",
    "queued",
    "running",
    "waiting_for_approval",
    "reconciling",
  ]);
  const approvalCondition = record(
    (record(schemas.BotConversationItem, "BotConversationItem").allOf as unknown[])[0],
    "approval response condition",
  );
  const approvalConditionProperties = record(
    record(approvalCondition.if, "approval condition").properties,
    "approval condition properties",
  );
  const approvalConsequenceProperties = record(
    record(approvalCondition.then, "approval consequence").properties,
    "approval consequence properties",
  );
  assert.equal(
    record(approvalConditionProperties.canRespondToApproval, "canRespondToApproval condition")
      .const,
    true,
  );
  assert.equal(
    record(approvalConsequenceProperties.activityState, "activityState consequence").const,
    "waiting_for_approval",
  );
  const conversationParameters = operation("/bot-conversations", "get").parameters as Array<
    Record<string, unknown>
  >;
  const queryParameter = (name: string) =>
    record(
      conversationParameters.find((parameter) => parameter.name === name),
      `${name} parameter`,
    );
  assert.equal(record(queryParameter("query").schema, "query schema").maxLength, 200);
  assert.equal(record(queryParameter("botId").schema, "botId schema").maxLength, 160);
  assert.deepEqual(record(queryParameter("limit").schema, "limit schema"), {
    type: "integer",
    minimum: 1,
    maximum: 50,
    default: 30,
  });

  const catalogProperties = record(
    record(schemas.BotCapabilityCatalog, "BotCapabilityCatalog").properties,
    "BotCapabilityCatalog properties",
  );
  assert.deepEqual(Object.keys(catalogProperties), [
    "revision",
    "providers",
    "fileScopes",
    "shellAvailable",
    "connections",
    "skillsEnabled",
    "skills",
    "otherCapabilities",
  ]);
  assert.equal(record(catalogProperties.providers, "providers").maxItems, 64);
  assert.equal(record(catalogProperties.providers, "providers")["x-aiden-max-total-models"], 512);
  assert.equal(record(catalogProperties.connections, "connections").maxItems, 128);
  assert.equal(record(catalogProperties.skills, "skills").maxItems, 256);
  assert.equal(record(catalogProperties.skillsEnabled, "skillsEnabled").type, "boolean");
  assert.equal(record(catalogProperties.skillsEnabled, "skillsEnabled").default, true);
  const customSelection = record(schemas.BotCustomSelection, "BotCustomSelection");
  assert.deepEqual(customSelection.required, [
    "providerId",
    "modelId",
    "fileScopeIds",
    "shellEnabled",
    "connectionIds",
    "skillIds",
    "otherCapabilityIds",
  ]);
  const customProperties = record(customSelection.properties, "BotCustomSelection properties");
  for (const field of ["fileScopeIds", "connectionIds", "skillIds", "otherCapabilityIds"]) {
    assert.equal(
      record(record(customProperties[field], field).items, `${field} items`).pattern,
      "^[A-Za-z0-9._:-]+$",
    );
  }
  for (const name of ["BotCapabilityOption", "BotFileScopeOption"]) {
    const optionProperties = record(record(schemas[name], name).properties, `${name} properties`);
    assert.equal(record(optionProperties.id, `${name} id`).pattern, "^[A-Za-z0-9._:-]+$");
  }
  const botAccessVariants = record(schemas.BotAccessView, "BotAccessView").oneOf as unknown[];
  const fullAccess = record(botAccessVariants[0], "full BotAccessView");
  const customAccess = record(botAccessVariants[1], "custom BotAccessView");
  assert.equal(
    record(record(fullAccess.properties, "full access properties").accessMode, "full mode").const,
    "full",
  );
  assert.equal("custom" in record(fullAccess.properties, "full access properties"), false);
  assert.equal(
    record(record(customAccess.properties, "custom access properties").accessMode, "custom mode")
      .const,
    "custom",
  );
  assert((customAccess.required as unknown[]).includes("custom"));
  const botUpdateVariants = record(schemas.BotAccessUpdateRequest, "BotAccessUpdateRequest")
    .oneOf as unknown[];
  assert.deepEqual(record(botUpdateVariants[0], "full Bot update").required, [
    "accessMode",
    "catalogRevision",
    "confirmedForeground",
  ]);
  assert.deepEqual(record(botUpdateVariants[0], "full Bot update").dependentRequired, {
    providerId: ["modelId"],
    modelId: ["providerId"],
  });
  assert.deepEqual(record(botUpdateVariants[1], "custom Bot update").required, [
    "accessMode",
    "catalogRevision",
    "custom",
  ]);
  const botChatCreateVariants = record(schemas.BotChatCreateRequest, "BotChatCreateRequest")
    .oneOf as unknown[];
  assert.equal(
    record(schemas.BotChatCreateRequest, "BotChatCreateRequest")[
      "x-aiden-provider-model-must-be-currently-available"
    ],
    true,
  );
  assert.equal(record(botChatCreateVariants[0], "inherited Bot chat create").maxProperties, 0);
  assert.deepEqual(record(botChatCreateVariants[1], "selected Bot chat create").required, [
    "providerId",
    "modelId",
  ]);
  const avatarAssetProperties = record(
    record(schemas.BotAvatarAsset, "BotAvatarAsset").properties,
    "BotAvatarAsset properties",
  );
  assert.equal(record(avatarAssetProperties.mimeType, "avatar MIME").const, "image/png");
  assert.equal(record(avatarAssetProperties.width, "avatar width").const, 512);
  assert.equal(record(avatarAssetProperties.height, "avatar height").const, 512);
  assert.equal(record(avatarAssetProperties.byteSize, "avatar bytes").maximum, 4_194_304);
  const avatarUploadProperties = record(
    record(schemas.BotAvatarUploadRequest, "BotAvatarUploadRequest").properties,
    "BotAvatarUploadRequest properties",
  );
  assert.equal(record(avatarUploadProperties.data, "avatar data").maxLength, 5_592_408);
  const avatarContent = record(
    record(operation("/bots/{botId}/avatar/{assetRevision}", "get").responses, "avatar responses")[
      "200"
    ],
    "avatar 200",
  );
  const avatarHeaders = record(avatarContent.headers, "avatar headers");
  assert.deepEqual(Object.keys(record(avatarContent.content, "avatar content")), ["image/png"]);
  assert.equal(
    record(record(avatarHeaders["Cache-Control"], "Cache-Control").schema, "Cache-Control schema")
      .const,
    "no-store",
  );
  assert.equal(
    record(
      record(avatarHeaders["X-Content-Type-Options"], "X-Content-Type-Options").schema,
      "nosniff schema",
    ).const,
    "nosniff",
  );

  const chatSchema = record(schemas.Chat, "Chat");
  const chatProperties = record(chatSchema.properties, "Chat properties");
  for (const field of ["id", "workspaceId", "revision"]) {
    assert.equal(record(chatProperties[field], `Chat ${field}`).maxLength, 128);
  }
  assert.equal(record(chatProperties.title, "Chat title").maxLength, 1_024);
  assert.equal(record(chatProperties.providerId, "Chat providerId").maxLength, 256);
  assert.equal(record(chatProperties.modelId, "Chat modelId").maxLength, 512);
  assert.equal(
    record(chatProperties.messages, "Chat messages").maxItems,
    AIDEN_REMOTE_MAX_CHAT_MESSAGES,
  );
  assert.equal(chatSchema["x-aiden-max-json-response-bytes"], AIDEN_REMOTE_MAX_JSON_RESPONSE_BYTES);
  assert.equal(chatSchema["x-aiden-updated-at-not-before-created-at"], true);
  assert.deepEqual(chatSchema.dependentRequired, {
    providerId: ["modelId"],
    modelId: ["providerId"],
    thinkingLevel: ["modelId"],
  });
  const botChatCreateResponse = record(schemas.BotChatCreateResponse, "BotChatCreateResponse");
  const botChatCreateResponseParts = botChatCreateResponse.allOf as unknown[];
  assert.equal(
    record(botChatCreateResponseParts[0], "Bot chat response Chat").$ref,
    "#/components/schemas/Chat",
  );
  assert.deepEqual(record(botChatCreateResponseParts[1], "Bot chat response identity").required, [
    "botId",
  ]);
  assert.equal(
    operation("/bots", "post")["x-aiden-provider-model-must-be-currently-available"],
    true,
  );
  assert.equal(
    operation("/bots/{botId}/chats", "post")["x-aiden-provider-model-must-be-currently-available"],
    true,
  );
  assert.equal(operation("/bots/{botId}/chats", "post")["x-aiden-canonical-chat-per-bot"], true);
  assert.equal(
    operation("/bots/{botId}/chats", "post")["x-aiden-provider-model-required-only-when-creating"],
    true,
  );
  const messageProperties = record(
    record(schemas.Message, "Message").properties,
    "Message properties",
  );
  assert.equal(record(messageProperties.id, "Message id").minLength, 1);
  assert.equal(record(messageProperties.id, "Message id").maxLength, 128);

  for (const [route, method, schema] of [
    ["/bots", "post", "BotCreateRequest"],
    ["/bots/{botId}", "patch", "BotIdentityPatch"],
    ["/bots/{botId}/chats", "post", "BotChatCreateRequest"],
    ["/bots/{botId}/capabilities", "patch", "BotAccessUpdateRequest"],
    ["/bots/{botId}/avatar", "put", "BotAvatarUploadRequest"],
  ] as const) {
    assert.equal(requestSchemaRef(route, method), `#/components/schemas/${schema}`);
  }
  for (const [route, method, status, schema] of [
    ["/bots", "get", "200", "BotList"],
    ["/bots", "post", "201", "BotDetail"],
    ["/bots/{botId}", "get", "200", "BotDetail"],
    ["/bots/{botId}", "patch", "200", "BotDetail"],
    ["/bot-conversations", "get", "200", "BotConversationPage"],
    ["/bots/{botId}/chats", "post", "201", "BotChatCreateResponse"],
    ["/bot-capabilities", "get", "200", "BotCapabilityCatalog"],
    ["/bots/{botId}/capabilities", "patch", "200", "BotAccessView"],
    ["/bot-conversations/{chatId}/files", "get", "200", "FileIndex"],
    ["/bot-conversations/{chatId}/files/{fileId}", "get", "200", "FileDocument"],
    ["/bot-conversations/{chatId}/files/{fileId}", "put", "200", "FileDocument"],
    ["/bots/{botId}/avatar", "put", "200", "BotAvatarAsset"],
    ["/bots/{botId}/avatar", "delete", "200", "BotDetail"],
    ["/bot-presets", "get", "200", "BotPresetList"],
    ["/bots/from-preset", "post", "201", "BotPresetCreateResult"],
    ["/bots/{botId}/session", "get", "200", "BotSession"],
    ["/bots/{botId}/session/entries", "get", "200", "BotSessionEntriesPage"],
    ["/bots/{botId}/messages", "post", "200", "BotMessageReceipt"],
    ["/bots/{botId}/attachments", "post", "201", "AttachmentReference"],
    ["/bots/{botId}/resume", "post", "200", "BotSessionState"],
    ["/bots/{botId}/dismiss", "post", "200", "BotSessionState"],
    ["/bots/{botId}/queued/{submissionId}/withdraw", "post", "200", "BotQueuedWithdrawReceipt"],
    ["/bots/{botId}/stop", "post", "200", "BotSessionState"],
    ["/bots/{botId}/questions/{waitId}/answer", "post", "200", "BotQuestionAnswerReceipt"],
    ["/bots/{botId}/handoffs/{waitId}/answer", "post", "200", "BotHandoffAnswerReceipt"],
    ["/bots/{botId}/handoffs/{waitId}/open-on-mac", "post", "200", "BotHandoffOpenOnMacReceipt"],
    ["/bots/{botId}/issues/{issueId}/act", "post", "200", "BotIssueActReceipt"],
    ["/bots/{botId}/pause", "post", "200", "BotSessionState"],
    ["/bots/{botId}/pause", "delete", "200", "BotSessionState"],
    ["/chats/{chatId}/spending", "get", "200", "SpendingStatus"],
    ["/chats/{chatId}/spending/allow-more", "post", "200", "SpendingStatus"],
    ["/chats/{chatId}/jobs", "get", "200", "BackgroundJobs"],
    ["/chats/{chatId}/jobs/{jobId}/stop", "post", "200", "BackgroundJobs"],
    ["/bots/{botId}/spending", "get", "200", "SpendingStatus"],
    ["/bots/{botId}/spending/allow-more", "post", "200", "SpendingStatus"],
    ["/bots/{botId}/routines", "get", "200", "BotRoutineList"],
    ["/bots/{botId}/routines", "post", "201", "BotRoutine"],
    ["/bots/{botId}/routines/{routineId}", "patch", "200", "BotRoutine"],
    ["/bots/{botId}/connection-requests", "post", "200", "BotConnectionRequestReceipt"],
    ["/bots/{botId}/memory", "get", "200", "BotMemory"],
    ["/bots/{botId}/memory/edits", "post", "200", "BotMemoryEditResponse"],
    [
      "/bots/{botId}/routine-proposals/{proposalId}/respond",
      "post",
      "200",
      "BotRoutineProposalRespondResult",
    ],
    ["/bots/{botId}/routine-suggestions", "get", "200", "BotRoutineSuggestionList"],
    ["/bots/routine-notifications", "get", "200", "BotRoutineNotificationList"],
  ] as const) {
    assert.equal(responseSchemaRef(route, method, status), `#/components/schemas/${schema}`);
  }
  for (const [route, method, archivedAccess] of [
    ["/bots/{botId}", "get", "readable"],
    ["/bot-conversations", "get", "readable"],
    ["/bot-conversations/{chatId}/files/{fileId}", "get", "readable"],
    ["/bots/{botId}/avatar/{assetRevision}", "get", "readable"],
    ["/bots/{botId}", "patch", "mutation_blocked"],
    ["/bots/{botId}/chats", "post", "mutation_blocked"],
    ["/bots/{botId}/capabilities", "patch", "mutation_blocked"],
    ["/bot-conversations/{chatId}/files/{fileId}", "put", "mutation_blocked"],
    ["/bots/{botId}/avatar", "put", "mutation_blocked"],
  ] as const) {
    assert.equal(
      operation(route, method)["x-aiden-archived-access"],
      archivedAccess,
      `${method} ${route}`,
    );
  }
});

test("mutation contracts require idempotency or revision preconditions", async () => {
  const document = record(await json("openapi.json"), "OpenAPI");
  const paths = record(document.paths, "paths");
  const operation = (route: string, method: string) =>
    record(record(paths[route], route)[method], `${method} ${route}`);
  const parameterRefs = (route: string, method: string) =>
    ((operation(route, method).parameters as Array<Record<string, unknown>> | undefined) ?? []).map(
      (parameter) => parameter.$ref,
    );

  for (const [route, method] of [
    ["/workspaces", "post"],
    ["/chats/{chatId}/triage", "post"],
    ["/chats", "post"],
    ["/chats/{chatId}/move", "post"],
    ["/chats/{chatId}/fork", "post"],
    ["/chats/{chatId}/turns", "post"],
    ["/bots", "post"],
    ["/bots/{botId}/chats", "post"],
    ["/bots/{botId}/avatar", "put"],
    ["/streams/{streamId}/cancel", "post"],
    ["/streams/{streamId}/inputs", "post"],
    ["/approvals/{approvalId}/respond", "post"],
    ["/questions/{promptId}/respond", "post"],
    ["/workspaces/{workspaceId}/git/branches", "post"],
    ["/workspaces/{workspaceId}/git/checkout", "post"],
    ["/workspaces/{workspaceId}/git/commit", "post"],
    ["/workspaces/{workspaceId}/git/push", "post"],
    ["/workspaces/{workspaceId}/git/worktrees", "post"],
    ["/workspaces/{workspaceId}/git/managed-worktree", "delete"],
    ["/scheduled-tasks", "post"],
    ["/scheduled-tasks/{taskId}/pause", "post"],
    ["/scheduled-tasks/{taskId}/resume", "post"],
    ["/scheduled-tasks/{taskId}/run", "post"],
    ["/bots/{botId}/handoffs/{waitId}/answer", "post"],
    ["/bots/{botId}/handoffs/{waitId}/open-on-mac", "post"],
    ["/bots/{botId}/issues/{issueId}/act", "post"],
    ["/bots/{botId}/pause", "post"],
    ["/bots/{botId}/pause", "delete"],
    ["/device/push", "put"],
    ["/device/push", "delete"],
    ["/device/push/test", "post"],
    ["/device/push/live-activities/{runId}", "put"],
    ["/device/push/live-activities/{runId}", "delete"],
  ] as const) {
    assert(parameterRefs(route, method).includes("#/components/parameters/IdempotencyKey"));
  }

  for (const [route, method] of [
    ["/workspaces/{workspaceId}", "patch"],
    ["/workspaces/{workspaceId}", "delete"],
    ["/chats/{chatId}", "patch"],
    ["/chats/{chatId}", "delete"],
    ["/chats/{chatId}/fork", "post"],
    ["/bots/{botId}", "patch"],
    ["/bots/{botId}", "delete"],
    ["/bots/{botId}/capabilities", "patch"],
    ["/bots/{botId}/avatar", "put"],
    ["/bots/{botId}/avatar", "delete"],
    ["/scheduled-tasks/{taskId}", "patch"],
    ["/scheduled-tasks/{taskId}", "delete"],
    ["/scheduled-tasks/settings", "patch"],
    ["/scheduled-tasks/{taskId}/pause", "post"],
    ["/scheduled-tasks/{taskId}/resume", "post"],
    ["/chats/{chatId}/spending/allow-more", "post"],
    ["/bots/{botId}/spending/allow-more", "post"],
  ] as const) {
    assert(parameterRefs(route, method).includes("#/components/parameters/IfMatch"));
  }
});

test("wire schemas are allowlists and pairing requires pinned HTTPS identity", async () => {
  const document = record(await json("openapi.json"), "OpenAPI");
  const components = record(document.components, "components");
  const schemas = record(components.schemas, "schemas");
  for (const name of [
    "Server",
    "Workspace",
    "Chat",
    "MessageAttachment",
    "FileIndex",
    "FileDocument",
    "GitResult",
    "ScheduledTask",
    "ErrorEnvelope",
  ]) {
    assert.equal(
      record(schemas[name], name).additionalProperties,
      false,
      `${name} must be an allowlist`,
    );
  }
  for (const name of [
    "PairingBootstrap",
    "GitDiffRequest",
    "GitCreateBranchRequest",
    "GitCheckoutRequest",
    "GitCommitRequest",
    "GitPushRequest",
    "GitCompareRequest",
    "GitComparisonDiffRequest",
    "GitCreateWorktreeRequest",
  ]) {
    assert.equal(
      record(schemas[name], name).additionalProperties,
      false,
      `${name} must be an allowlist`,
    );
  }
  const attachmentUploadVariants = record(schemas.AttachmentUpload, "AttachmentUpload").oneOf;
  assert(Array.isArray(attachmentUploadVariants));
  assert.equal(attachmentUploadVariants.length, 2);
  for (const [index, variant] of attachmentUploadVariants.entries()) {
    assert.equal(record(variant, `AttachmentUpload.oneOf[${index}]`).additionalProperties, false);
  }
  const gitProjectionVariants = record(schemas.GitProjection, "GitProjection").oneOf;
  assert(Array.isArray(gitProjectionVariants));
  assert(gitProjectionVariants.length > 0);
  for (const [index, variant] of gitProjectionVariants.entries()) {
    assert.equal(record(variant, `GitProjection.oneOf[${index}]`).additionalProperties, false);
  }
  const fixture = parseAidenRemoteContractFixture(await json("fixtures/contract.json"));
  const bootstrap = fixture.pairingBootstrap;
  const pairing = record(fixture.pairingExchange, "pairing exchange fixture");
  assert.match(bootstrap.endpoint, /^https:\/\//);
  assert.match(bootstrap.serverSpkiSha256, /^sha256\/[A-Za-z0-9+/]{43}=$/);
  assert.equal(bootstrap.secret.length >= 32, true);
  assert.equal(pairing.endpoint, bootstrap.endpoint);
  assert.equal(pairing.serverSpkiSha256, bootstrap.serverSpkiSha256);
  assert.equal(record(schemas.PairingBootstrap, "PairingBootstrap").additionalProperties, false);
  const pairingBootstrapEndpointPattern = record(
    record(
      record(schemas.PairingBootstrap, "PairingBootstrap").properties,
      "PairingBootstrap properties",
    ).endpoint,
    "PairingBootstrap endpoint",
  ).pattern;
  const pairingExchangeEndpointPattern = record(
    record(
      record(schemas.PairingExchangeResponse, "PairingExchangeResponse").properties,
      "PairingExchangeResponse properties",
    ).endpoint,
    "PairingExchangeResponse endpoint",
  ).pattern;
  for (const pattern of [pairingBootstrapEndpointPattern, pairingExchangeEndpointPattern]) {
    assert.equal(typeof pattern, "string");
    const endpoint = new RegExp(pattern as string);
    for (const [authority, valid] of endpointAuthorityVectors) {
      assert.equal(
        endpoint.test(`https://${authority}${AIDEN_REMOTE_BASE_PATH}`),
        valid,
        `OpenAPI endpoint pattern disagrees for ${authority}`,
      );
    }
    assert.equal(endpoint.test("https://user:secret@aiden.example.test/api/aiden/v1"), false);
  }
  assert.deepEqual(record(schemas.WorkspacePatch, "WorkspacePatch").required, [
    "confirmedForeground",
  ]);
  assert.deepEqual(record(schemas.MemorySettingsMutation, "MemorySettingsMutation").required, [
    "enabled",
    "confirmedForeground",
  ]);
  assert.deepEqual(record(schemas.ScheduleSettingsMutation, "ScheduleSettingsMutation").required, [
    "confirmedForeground",
  ]);
  const messageRoles = record(
    record(record(schemas.Message, "Message").properties, "Message properties").role,
    "Message role",
  ).enum;
  assert(Array.isArray(messageRoles));
  assert.equal(messageRoles.includes("system"), false);
  assert.equal(record(schemas.ErrorDetails, "ErrorDetails").additionalProperties, false);
  const streamEvent = record(schemas.StreamEvent, "StreamEvent");
  assert.equal(
    streamEvent.additionalProperties,
    true,
    "SSE envelopes must remain additively extensible",
  );
  const streamEventVariants = streamEvent.allOf;
  assert(Array.isArray(streamEventVariants));
  const conditionalForType = (type: string) =>
    streamEventVariants.find((variant) => {
      const condition = record(
        record(record(variant, "StreamEvent conditional").if, "if").properties,
        "if properties",
      );
      const typeCondition = record(condition.type, "type condition");
      return typeCondition.const === type;
    });
  for (const [type, terminal] of [
    ["heartbeat", false],
    ["done", true],
    ["error", true],
    ["cancelled", true],
  ] as const) {
    const conditional = record(conditionalForType(type), `${type} conditional`);
    const thenProperties = record(
      record(conditional.then, `${type} then`).properties,
      `${type} then properties`,
    );
    assert.equal(record(thenProperties.terminal, `${type} terminal`).const, terminal);
  }
  const unknownConditional = streamEventVariants.find((variant) => {
    const condition = record(
      record(record(variant, "unknown conditional").if, "if").properties,
      "if properties",
    );
    const typeCondition = record(condition.type, "unknown type condition");
    return "not" in typeCondition;
  });
  const unknownThen = record(
    record(record(unknownConditional, "unknown conditional").then, "unknown then").properties,
    "unknown then properties",
  );
  assert.equal(record(unknownThen.terminal, "unknown terminal").const, false);
  const streamStates = record(
    record(record(schemas.StreamStatus, "StreamStatus").properties, "StreamStatus properties")
      .state,
    "StreamStatus state",
  ).enum;
  assert(Array.isArray(streamStates));
  assert(streamStates.includes("reconciling"));
  const statusConditional = record(conditionalForType("status"), "status conditional");
  const statusThenProperties = record(
    record(statusConditional.then, "status then").properties,
    "status then properties",
  );
  const statusPayloadStates = record(
    record(
      record(statusThenProperties.payload, "status payload").properties,
      "status payload properties",
    ).state,
    "status payload state",
  ).enum;
  assert.deepEqual(statusPayloadStates, [
    "queued",
    "running",
    "waiting_for_approval",
    "reconciling",
  ]);
  assert.deepEqual(record(schemas.ErrorCode, "ErrorCode").enum, AIDEN_REMOTE_ERROR_CODES);
  const remotePattern = record(
    record(record(schemas.GitPushRequest, "GitPushRequest").properties, "GitPushRequest properties")
      .remote,
    "Git remote",
  ).pattern;
  assert.equal(typeof remotePattern, "string");
  const safeRemote = new RegExp(remotePattern as string);
  assert.equal(safeRemote.test("origin"), true);
  assert.equal(safeRemote.test("https://user:secret@example.test/repo.git"), false);
});

test("pairing, typed SSE payloads, and error details fail closed", async () => {
  const source = record(await json("fixtures/contract.json"), "fixture");
  const clone = () => structuredClone(source);
  const bootstrapWithExtraField = clone();
  record(bootstrapWithExtraField.pairingBootstrap, "bootstrap").unexpected = true;
  assert.throws(
    () => parseAidenRemoteContractFixture(bootstrapWithExtraField),
    /unsupported field/,
  );
  const exchangeWithExtraField = clone();
  record(exchangeWithExtraField.pairingExchange, "exchange").unexpected = true;
  assert.throws(() => parseAidenRemoteContractFixture(exchangeWithExtraField), /unsupported field/);
  const errorEnvelopeWithExtraField = clone();
  record(errorEnvelopeWithExtraField.error, "error envelope").unexpected = true;
  assert.throws(
    () => parseAidenRemoteContractFixture(errorEnvelopeWithExtraField),
    /unsupported field/,
  );
  const errorBodyWithExtraField = clone();
  record(record(errorBodyWithExtraField.error, "error envelope").error, "error").unexpected = true;
  assert.throws(
    () => parseAidenRemoteContractFixture(errorBodyWithExtraField),
    /unsupported field/,
  );
  const errorDetailsWithExtraField = clone();
  record(record(errorDetailsWithExtraField.error, "error envelope").error, "error").details = {
    unexpected: true,
  };
  assert.throws(
    () => parseAidenRemoteContractFixture(errorDetailsWithExtraField),
    /unsupported field/,
  );

  const oversizedBootstrapInstance = clone();
  record(oversizedBootstrapInstance.pairingBootstrap, "bootstrap").instanceId = "i".repeat(129);
  assert.throws(
    () => parseAidenRemoteContractFixture(oversizedBootstrapInstance),
    /instanceId.*128/,
  );
  const oversizedExchangeInstance = clone();
  record(oversizedExchangeInstance.pairingExchange, "exchange").instanceId = "i".repeat(129);
  assert.throws(
    () => parseAidenRemoteContractFixture(oversizedExchangeInstance),
    /instanceId.*128/,
  );
  const oversizedDeviceId = clone();
  record(oversizedDeviceId.pairingExchange, "exchange").deviceId = "d".repeat(129);
  assert.throws(() => parseAidenRemoteContractFixture(oversizedDeviceId), /deviceId.*128/);
  const oversizedUtf8Endpoint = clone();
  record(oversizedUtf8Endpoint.pairingBootstrap, "bootstrap").endpoint =
    `https://${"é".repeat(1_020)}.test/api/aiden/v1`;
  assert.throws(() => parseAidenRemoteContractFixture(oversizedUtf8Endpoint), /UTF-8 bytes/);

  const weakSecret = clone();
  record(weakSecret.pairingBootstrap, "bootstrap").secret =
    "predictable-secret-that-is-long-enough";
  assert.throws(() => parseAidenRemoteContractFixture(weakSecret), /32 random bytes/);
  const wrongExchange = clone();
  record(wrongExchange.pairingExchange, "exchange").endpoint =
    "https://other.example.test/api/aiden/v1";
  assert.throws(() => parseAidenRemoteContractFixture(wrongExchange), /does not match bootstrap/);
  const userInfoEndpoint = clone();
  record(userInfoEndpoint.pairingBootstrap, "bootstrap").endpoint =
    "https://user:secret@aiden-fixture.example.test/api/aiden/v1";
  assert.throws(
    () => parseAidenRemoteContractFixture(userInfoEndpoint),
    /canonical HTTPS Aiden v1 URL/,
  );
  for (const endpoint of [
    "https://:443/api/aiden/v1",
    "https://aiden-fixture.example.test:0/api/aiden/v1",
    "https://aiden-fixture.example.test:65536/api/aiden/v1",
    "https://aiden-fixture.example.test:abc/api/aiden/v1",
    "https://aiden-fixture.example.test/api/aiden/v1?",
    "https://aiden-fixture.example.test/api/aiden/v1#",
    "https://aiden-fixture.example.test/api/./aiden/v1",
    "https://aiden-fixture.example.test/api/aiden/../aiden/v1",
    "https://aiden-fixture.example.test/api/aiden/v1/../v1",
    "https://aiden-fixture.example.test/api/aiden/v1/%2e%2e/v1",
    "https://aiden-fixture.example.test/api/aiden/v1/%2E",
    "https://aiden-fixture.example.test/%61pi/aiden/v1",
    "https://aiden-fixture.example.test/api/aiden/%76%31",
  ]) {
    const nonCanonicalPath = clone();
    record(nonCanonicalPath.pairingBootstrap, "bootstrap").endpoint = endpoint;
    assert.throws(
      () => parseAidenRemoteContractFixture(nonCanonicalPath),
      /canonical HTTPS Aiden v1 URL/,
    );
  }
  const longLived = clone();
  record(longLived.pairingBootstrap, "bootstrap").expiresAt = "2026-08-18T19:06:00.000Z";
  assert.throws(() => parseAidenRemoteContractFixture(longLived), /five minutes/);
  const permissiveExpiry = clone();
  record(permissiveExpiry.pairingBootstrap, "bootstrap").expiresAt = "August 18, 2026 19:05:00 GMT";
  assert.throws(() => parseAidenRemoteContractFixture(permissiveExpiry), /strict RFC 3339/);
  const malformedServerTime = clone();
  record(malformedServerTime.server, "server").serverTime = "not-a-date";
  assert.throws(() => parseAidenRemoteContractFixture(malformedServerTime), /serverTime.*RFC 3339/);
  const missingServerTime = clone();
  delete record(missingServerTime.server, "server").serverTime;
  assert.throws(() => parseAidenRemoteContractFixture(missingServerTime), /serverTime.*RFC 3339/);
  for (const invalidFeature of ["Uppercase", "future:feature", `f${"x".repeat(64)}`]) {
    const malformedFeature = clone();
    record(malformedFeature.server, "server").features = ["chat-summaries-v1", invalidFeature];
    assert.throws(
      () => parseAidenRemoteContractFixture(malformedFeature),
      /server feature is invalid/,
    );
  }
  const unknownCapability = clone();
  record(unknownCapability.pairingExchange, "exchange").capabilities = ["admin:everything"];
  assert.throws(
    () => parseAidenRemoteContractFixture(unknownCapability),
    /Unknown pairing capability/,
  );
  const unknownServerCapability = clone();
  record(unknownServerCapability.server, "server").serverCapabilities = ["admin:everything"];
  assert.throws(
    () => parseAidenRemoteContractFixture(unknownServerCapability),
    /Unknown server-supported capability/,
  );
  const widenedDeviceGrant = clone();
  record(widenedDeviceGrant.server, "server").capabilities = ["bot:write"];
  assert.throws(
    () => parseAidenRemoteContractFixture(widenedDeviceGrant),
    /bot:write capability requires bot:read/,
  );
  const writeOnlyPairingGrant = clone();
  record(writeOnlyPairingGrant.pairingExchange, "exchange").capabilities = ["bot:write"];
  assert.throws(
    () => parseAidenRemoteContractFixture(writeOnlyPairingGrant),
    /bot:write capability requires bot:read/,
  );
  const writeOnlyServerSupport = clone();
  record(writeOnlyServerSupport.server, "server").serverCapabilities = ["bot:write"];
  assert.throws(
    () => parseAidenRemoteContractFixture(writeOnlyServerSupport),
    /bot:write capability requires bot:read/,
  );
  const unsafeDetails = clone();
  record(record(unsafeDetails.error, "error envelope").error, "error").details = {
    absolutePath: "/private/secret",
  };
  assert.throws(() => parseAidenRemoteContractFixture(unsafeDetails), /unsupported field/);

  // The new progress projections are bounded public surfaces: private or
  // additive unknown fields fail closed at every level, not only on legacy
  // transcript shapes.
  for (const [mutate, label] of [
    [
      (draft: Record<string, unknown>) => {
        record(draft.taskProgress, "taskProgress").absolutePath = "/private/secret";
      },
      "taskProgress root",
    ],
    [
      (draft: Record<string, unknown>) => {
        record(
          (record(draft.taskProgress, "taskProgress").tasks as unknown[])[0],
          "task",
        ).childTranscript = ["secret"];
      },
      "taskProgress task",
    ],
    [
      (draft: Record<string, unknown>) => {
        record(draft.agentRoster, "agentRoster").providerCredential = "secret";
      },
      "agentRoster root",
    ],
    [
      (draft: Record<string, unknown>) => {
        record(
          (record(draft.agentRoster, "agentRoster").agents as unknown[])[0],
          "agent",
        ).childResult = "secret";
      },
      "agentRoster agent",
    ],
    [
      (draft: Record<string, unknown>) => {
        record((draft.chatProgressEvents as unknown[])[0], "event").payload = {
          ...record(record((draft.chatProgressEvents as unknown[])[0], "event").payload, "payload"),
          hiddenPrompt: "secret",
        };
      },
      "chatProgressEvents payload",
    ],
    [
      (draft: Record<string, unknown>) => {
        record(draft.deviceCapabilitiesUpdate, "deviceCapabilitiesUpdate").sessionId = "private";
      },
      "deviceCapabilitiesUpdate",
    ],
  ] as const) {
    const mutated = clone();
    mutate(mutated);
    assert.throws(
      () => parseAidenRemoteContractFixture(mutated),
      /Forbidden private Bot wire key|private child field|unsupported field|unsupported key/i,
      label,
    );
  }
  for (const requiredField of ["message", "requestId", "retryable"]) {
    const malformed = clone();
    delete record(record(malformed.error, "error envelope").error, "error")[requiredField];
    assert.throws(() => parseAidenRemoteContractFixture(malformed));
  }
  for (const [field, value] of [
    ["retryAfterSeconds", 86_401],
    ["limit", 1_000_001],
    ["minimumClientVersion", "v".repeat(41)],
    ["field", "f".repeat(121)],
  ] as const) {
    const malformed = clone();
    record(record(malformed.error, "error envelope").error, "error").details = { [field]: value };
    assert.throws(
      () => parseAidenRemoteContractFixture(malformed),
      new RegExp(`Error detail ${field} is invalid`),
    );
  }

  const event = record((source.events as unknown[])[0], "event");
  assert.throws(
    () =>
      parseAidenRemoteStreamEvent({
        ...event,
        payload: { ...record(event.payload, "payload"), hiddenPrompt: "secret" },
      }),
    /unsupported field/,
  );
  assert.throws(
    () => parseAidenRemoteStreamEvent({ ...event, payload: { chatId: "chat_fixture_01" } }),
    /missing required field/,
  );
  assert.throws(
    () =>
      parseAidenRemoteStreamEvent({
        ...event,
        payload: { chatId: "chat_fixture_01", turnId: "turn_fixture_01", nextSequence: "2" },
      }),
    /must be positive/,
  );
  assert.throws(
    () => parseAidenRemoteStreamEvent({ ...event, protocolVersion: 2 }),
    /unsupported protocolVersion/,
  );
  assert.throws(() => parseAidenRemoteStreamEvent({ ...event, streamId: "" }), /non-empty string/);
  assert.throws(() => parseAidenRemoteStreamEvent({ ...event, sequence: 0 }), /positive/);
  assert.throws(
    () => parseAidenRemoteStreamEvent({ ...event, timestamp: "August 18, 2026 19:01:01 GMT" }),
    /strict RFC 3339/,
  );
  assert.doesNotThrow(() =>
    parseAidenRemoteStreamEvent({ ...event, futureEnvelopeMetadata: { ignored: true } }),
  );
  assert.doesNotThrow(() =>
    parseAidenRemoteStreamEvent({ ...event, type: "status", payload: { state: "reconciling" } }),
  );
  assert.throws(
    () => parseAidenRemoteStreamEvent({ ...event, type: "status", payload: { state: "done" } }),
    /status state is invalid/,
  );
  assert.doesNotThrow(() =>
    parseAidenRemoteStreamEvent({
      ...event,
      type: "error",
      terminal: true,
      payload: { code: "idempotency_capacity", message: "Retry later." },
    }),
  );
  assert.doesNotThrow(() =>
    parseAidenRemoteStreamEvent({
      ...event,
      type: "error",
      terminal: true,
      payload: { code: "idempotency_in_flight", message: "Still reconciling." },
    }),
  );
  assert.doesNotThrow(() =>
    parseAidenRemoteStreamEvent({
      ...event,
      type: "error",
      terminal: true,
      payload: { code: "handle_capacity", message: "Browse again later." },
    }),
  );
  assert.equal(
    parseAidenRemoteStreamEvent({
      ...event,
      type: "future_progress",
      terminal: false,
      payload: {},
      futureEnvelopeMetadata: true,
    }),
    null,
  );
  assert.throws(
    () =>
      parseAidenRemoteStreamEvent({
        ...event,
        type: "future_progress",
        terminal: false,
        payload: undefined,
      }),
    /payload must be an object/,
  );
  assert.throws(
    () =>
      parseAidenRemoteStreamEvent({
        ...event,
        type: "future_progress",
        terminal: false,
        payload: { absolutePath: "/private/secret" },
      }),
    /Forbidden Aiden Remote wire key/,
  );
  assert.throws(
    () =>
      parseAidenRemoteStreamEvent({
        ...event,
        type: "future_terminal",
        terminal: true,
        payload: {},
      }),
    /Unknown terminal/,
  );

  const progressHeartbeat = clone();
  const progressEvents = progressHeartbeat.chatProgressEvents;
  assert(Array.isArray(progressEvents));
  progressHeartbeat.chatProgressEvents = [
    ...progressEvents,
    {
      ...record(progressEvents[0], "progress event"),
      sequence: progressEvents.length + 1,
      type: "heartbeat",
      payload: {},
    },
  ];
  assert.throws(
    () => parseAidenRemoteContractFixture(progressHeartbeat),
    /Chat progress events must be nonterminal updates/u,
  );
  const ordinaryProgress = clone();
  assert(Array.isArray(ordinaryProgress.events));
  ordinaryProgress.events = [
    {
      ...record(progressEvents[0], "progress event"),
      streamId: "stream_fixture_01",
      sequence: 1,
    },
    ...ordinaryProgress.events.slice(1),
  ];
  assert.throws(
    () => parseAidenRemoteContractFixture(ordinaryProgress),
    /task_update payload chatId must match the event streamId/u,
  );
});

test("endpoint authority grammar stays exact across LAN and tailnet host forms", async () => {
  const source = record(await json("fixtures/contract.json"), "fixture");
  for (const [authority, valid] of endpointAuthorityVectors) {
    const candidate = structuredClone(source);
    const endpoint = `https://${authority}${AIDEN_REMOTE_BASE_PATH}`;
    record(candidate.pairingBootstrap, "bootstrap").endpoint = endpoint;
    if (valid) {
      record(candidate.pairingExchange, "exchange").endpoint = endpoint;
      assert.doesNotThrow(() => parseAidenRemoteContractFixture(candidate), authority);
    } else {
      assert.throws(
        () => parseAidenRemoteContractFixture(candidate),
        /canonical HTTPS Aiden v1 URL/,
        authority,
      );
    }
  }
});

test("OpenAPI and runtime stream sequence bounds stay at the JSON safe-integer maximum", async () => {
  const document = record(await json("openapi.json"), "OpenAPI");
  const paths = record(document.paths, "paths");
  const streamEvents = record(paths["/streams/{streamId}/events"], "stream events");
  const get = record(streamEvents.get, "stream events get");
  const parameters = get.parameters as Array<Record<string, unknown>>;
  const parameterSchema = (name: string): Record<string, unknown> => {
    const parameter = parameters.find((candidate) => candidate.name === name);
    assert(parameter, `missing stream sequence parameter ${name}`);
    return record(parameter.schema, `${name} schema`);
  };
  for (const name of ["Last-Event-ID", "after"]) {
    assert.equal(parameterSchema(name).maximum, Number.MAX_SAFE_INTEGER, `${name} maximum`);
  }

  const schemas = record(record(document.components, "components").schemas, "schemas");
  const streamStatusProperties = record(
    record(schemas.StreamStatus, "StreamStatus").properties,
    "StreamStatus properties",
  );
  assert.equal(
    record(streamStatusProperties.lastSequence, "lastSequence").maximum,
    Number.MAX_SAFE_INTEGER,
  );
  assert.equal(Object.prototype.hasOwnProperty.call(streamStatusProperties, "approval"), false);
  const pendingApproval = record(schemas.PendingApproval, "PendingApproval");
  assert.deepEqual(pendingApproval.required, [
    "approvalId",
    "streamId",
    "chatId",
    "summary",
    "toolCallId",
    "toolName",
    "expiresAt",
    "canAllow",
  ]);
  const approvalSnapshot = record(schemas.StreamApprovalSnapshot, "StreamApprovalSnapshot");
  assert.deepEqual(approvalSnapshot.required, ["approval"]);
  const streamEvent = record(schemas.StreamEvent, "StreamEvent");
  const streamEventVariants = streamEvent.allOf as Array<Record<string, unknown>>;
  const streamEventBaseProperties = record(streamEvent.properties, "StreamEvent base properties");
  assert.equal(
    record(streamEventBaseProperties.sequence, "sequence").maximum,
    Number.MAX_SAFE_INTEGER,
  );
  const snapshotConditional = streamEventVariants.find((variant) => {
    const condition = record(
      record(variant.if, "snapshot if").properties,
      "snapshot if properties",
    );
    return record(condition.type, "snapshot type").const === "snapshot";
  });
  assert(snapshotConditional, "missing snapshot conditional");
  const snapshotPayload = record(
    record(record(snapshotConditional.then, "snapshot then").properties, "snapshot then properties")
      .payload,
    "snapshot payload",
  );
  const snapshotProperties = record(snapshotPayload.properties, "snapshot payload properties");
  assert.equal(
    record(snapshotProperties.nextSequence, "nextSequence").maximum,
    Number.MAX_SAFE_INTEGER,
  );

  const fixture = parseAidenRemoteContractFixture(await json("fixtures/contract.json"));
  const event = record(fixture.events[0], "event");
  assert.doesNotThrow(() =>
    parseAidenRemoteStreamEvent({
      ...event,
      sequence: Number.MAX_SAFE_INTEGER,
    }),
  );
  assert.throws(
    () =>
      parseAidenRemoteStreamEvent({
        ...event,
        sequence: 9007199254740992,
      }),
    /safe integer/,
  );
  assert.doesNotThrow(() =>
    parseAidenRemoteStreamEvent({
      ...event,
      payload: {
        chatId: "chat_fixture_01",
        turnId: "turn_fixture_01",
        nextSequence: Number.MAX_SAFE_INTEGER,
      },
    }),
  );
  assert.throws(
    () =>
      parseAidenRemoteStreamEvent({
        ...event,
        payload: {
          chatId: "chat_fixture_01",
          turnId: "turn_fixture_01",
          nextSequence: 9007199254740992,
        },
      }),
    /positive/,
  );
});

test("JSON entry points reject non-finite values, invalid UTF-16, and unsupported object graphs", async () => {
  const fixture = parseAidenRemoteContractFixture(await json("fixtures/contract.json"));
  const event = record(fixture.events[0], "event");

  for (const value of [Infinity, Number.NaN]) {
    assert.throws(
      () => parseAidenRemoteStreamEvent({ ...event, futureEnvelopeMetadata: { value } }),
      /numbers must be finite/,
    );
  }
  for (const token of ["Infinity", "NaN", "1e400"]) {
    assert.throws(() => parseAidenRemoteJson(token), /Malformed Aiden JSON data/);
  }

  let deepMetadata: Record<string, unknown> = {};
  for (let index = 0; index < 129; index += 1) {
    deepMetadata = { nested: deepMetadata };
  }
  assert.throws(
    () => parseAidenRemoteStreamEvent({ ...event, futureEnvelopeMetadata: deepMetadata }),
    /maximum nesting depth/,
  );

  const tooManyKeys = Object.fromEntries(
    Array.from({ length: 16_385 }, (_, index) => [`key${index}`, index]),
  );
  assert.throws(
    () => parseAidenRemoteStreamEvent({ ...event, futureEnvelopeMetadata: tooManyKeys }),
    /maximum object-key count/,
  );

  const cyclicMetadata: Record<string, unknown> = {};
  cyclicMetadata.self = cyclicMetadata;
  assert.throws(
    () => parseAidenRemoteStreamEvent({ ...event, futureEnvelopeMetadata: cyclicMetadata }),
    /cycles are not supported/,
  );

  for (const escape of ["\\ud800", "\\udc00"]) {
    assert.throws(() => parseAidenRemoteJson(`{"value":"${escape}"}`), /Malformed Aiden JSON data/);
  }
  const validPair = parseAidenRemoteJson('{"value":"\\ud83d\\ude00"}');
  assert.deepEqual(validPair, { value: "😀" });
  assert.throws(
    () => parseAidenRemoteJson('{"😀":1,"\\ud83d\\ude00":2}'),
    /Malformed Aiden JSON data/,
  );
});

test("Chat text keeps scalar bounds, validates UTF-16 timeline offsets, and rejects lone surrogates", () => {
  const projection = {
    id: "chat-unicode",
    workspaceId: "workspace-unicode",
    title: `${"t".repeat(1_023)}😀`,
    messages: [
      {
        id: "message-unicode",
        role: "assistant",
        text: "😀",
        createdAt: "2026-08-23T00:00:00.000Z",
        timeline: {
          version: 3,
          generationId: "generation-unicode",
          status: "completed",
          startedAt: 1,
          finishedAt: 2,
          steps: [
            {
              id: "think-1",
              order: 0,
              kind: "thinking",
              startedAt: 1,
              updatedAt: 2,
              finishedAt: 2,
              contentOffset: 2,
            },
          ],
        },
      },
    ],
    createdAt: "2026-08-23T00:00:00.000Z",
    updatedAt: "2026-08-23T00:00:00.000Z",
    revision: "revision-unicode",
  };

  const parsed = parseAidenRemoteChatProjection(projection);
  assert.equal(parsed.title, projection.title);
  assert.equal(parsed.messages[0]?.timeline?.steps[0]?.contentOffset, 2);

  for (const invalid of [
    { ...projection, title: "private-title-\ud800-tail" },
    {
      ...projection,
      messages: [{ ...projection.messages[0], text: "private-text-\udc00-tail" }],
    },
  ]) {
    assert.throws(() => parseAidenRemoteChatProjection(invalid), /characters/u);
  }
});

test("chat parser limits reasoning to regular assistants and 100,000 UTF-16 units", () => {
  const projection = {
    id: "chat-1",
    workspaceId: "workspace-1",
    title: "Chat",
    messages: [
      {
        id: "message-1",
        role: "assistant",
        text: "Done",
        reasoning: "visible",
        createdAt: "2026-08-23T00:00:00.000Z",
      },
    ],
    createdAt: "2026-08-23T00:00:00.000Z",
    updatedAt: "2026-08-23T00:00:00.000Z",
    revision: "revision-1",
  };
  assert.equal(parseAidenRemoteChatProjection(projection).messages[0]?.reasoning, "visible");
  assert.throws(
    () => parseAidenRemoteChatProjection({ ...projection, botId: "bot-1" }),
    /regular-assistant-only/u,
  );
  assert.throws(
    () =>
      parseAidenRemoteChatProjection({
        ...projection,
        messages: [{ ...projection.messages[0], reasoning: "😀".repeat(60_000) }],
      }),
    /UTF-16/u,
  );
  assert.equal(
    parseAidenRemoteChatProjection({
      ...projection,
      messages: [{ ...projection.messages[0], reasoning: "😀".repeat(50_000) }],
    }).messages[0]?.reasoning?.length,
    100_000,
  );
});

test("parseAidenRemoteJson rejects duplicate object keys including escaped spellings", () => {
  assert.throws(() => parseAidenRemoteJson('{"a":1,"a":2}'), /Malformed Aiden JSON data/);
  assert.throws(
    () => parseAidenRemoteJson('{"outer":{"a":1,"\\u0061":2}}'),
    /Malformed Aiden JSON data/,
  );
});

test("produced-file OpenAPI constraints agree with runtime path and provenance validation", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { parseProducedFile } = await import("../../renderer/shared/produced-file.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const ajv = new Ajv2020({ strict: false });
  const validate = ajv.compile({
    $ref: "#/components/schemas/GenerationToolStep",
    components: spec.components,
  });
  const base = {
    id: "tool-1",
    order: 0,
    kind: "tool",
    toolCallId: "call-1",
    toolName: "write_file",
    label: "Write file",
    status: "completed",
    startedAt: 1,
    updatedAt: 1,
  };
  for (const relativePath of [
    ...["\u2028", "\u2029"].flatMap((separator) => [
      `a/${separator}/b`,
      `a/${separator}/../b`,
      `a/${separator}/./b`,
      `a/${separator}//b`,
      `a/${separator}/`,
    ]),
    "out/report.txt",
    "foo:bar.txt",
    "a:b/c.txt",
    "K:/secret",
    "😀".repeat(121),
    "😀".repeat(241),
    "/abs",
    "../secret",
    "a/../b",
    "a/./b",
    "a\\b",
    "a//b",
    "a/",
    "~file",
    "C:/secret",
    "bad\nname",
  ]) {
    const file = { relativePath, operation: "written", bytes: 12 };
    assert.equal(
      validate({ ...base, producedFile: file }),
      Boolean(parseProducedFile(file, "write_file")),
      relativePath,
    );
  }
  const producedFile = { relativePath: "report.txt", operation: "written", bytes: 12 };
  assert.equal(validate({ ...base, producedFile, status: "failed" }), false);
  assert.equal(validate({ ...base, producedFile, toolName: "mcp_write" }), false);
  assert.equal(validate({ ...base, producedFile, toolName: "edit_file" }), false);
  assert.equal(
    validate({
      ...base,
      producedFile: { ...producedFile, operation: "edited" },
      toolName: "edit_file",
    }),
    true,
  );
});

test("questionnaire recap OpenAPI constraints agree with the runtime timeline parser", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const ajv = new Ajv2020({ strict: false });
  const validateTimeline = ajv.compile({
    $ref: "#/components/schemas/GenerationTimeline",
    components: spec.components,
  });
  const step = {
    id: "tool-1",
    order: 0,
    kind: "tool",
    toolCallId: "call-1",
    toolName: "ask_user_question",
    label: "Ask a question",
    status: "completed",
    startedAt: 1,
    updatedAt: 1,
    finishedAt: 1,
    contentOffset: 0,
  };
  const timeline = (questionnaire: unknown, overrides: Record<string, unknown> = {}) => ({
    version: 3,
    generationId: "gen-1",
    status: "completed",
    startedAt: 1,
    finishedAt: 1,
    steps: [{ ...step, ...overrides, questionnaire }],
  });
  const item = (
    kind: string,
    answers: string[],
    question = "Which format?",
    header = "Format",
  ) => ({ question, header, kind, answers });
  const answered = (...items: unknown[]) => ({ version: 1, outcome: "answered", items });
  const cases: Array<[name: string, candidate: Record<string, unknown>, expected: boolean]> = [
    [
      "option and skipped",
      timeline(answered(item("option", ["Plain text"]), item("skipped", []))),
      true,
    ],
    [
      "multi and multi-line custom",
      timeline(answered(item("multi", ["A", "B"]), item("custom", ["line one\n\tline two"]))),
      true,
    ],
    [
      "dismissed, all skipped",
      timeline({ version: 1, outcome: "dismissed", items: [item("skipped", [])] }),
      true,
    ],
    [
      "expired, all skipped",
      timeline({
        version: 1,
        outcome: "expired",
        items: [item("skipped", []), item("skipped", [])],
      }),
      true,
    ],
    [
      "four items",
      timeline(answered(...Array.from({ length: 4 }, () => item("skipped", [])))),
      true,
    ],
    [
      "60 astral code points in a label",
      timeline(answered(item("option", ["😀".repeat(60)]))),
      true,
    ],
    ["61 code points in a label", timeline(answered(item("option", ["x".repeat(61)]))), false],
    [
      "1000 astral code points of custom text",
      timeline(answered(item("custom", ["😀".repeat(1000)]))),
      true,
    ],
    [
      "1001 code points of custom text",
      timeline(answered(item("custom", ["x".repeat(1001)]))),
      false,
    ],
    [
      "16 astral code points in a header",
      timeline(answered(item("skipped", [], "Which?", "😀".repeat(16)))),
      true,
    ],
    [
      "17 code points in a header",
      timeline(answered(item("skipped", [], "Which?", "x".repeat(17)))),
      false,
    ],
    ["line separator in a question", timeline(answered(item("skipped", [], "a b"))), true],
    ["duplicate multi labels", timeline(answered(item("multi", ["A", "A"]))), false],
    ["six multi labels", timeline(answered(item("multi", ["A", "B", "C", "D", "E", "F"]))), false],
    ["empty multi", timeline(answered(item("multi", []))), false],
    ["two option labels", timeline(answered(item("option", ["A", "B"]))), false],
    ["two custom answers", timeline(answered(item("custom", ["A", "B"]))), false],
    ["skipped with an answer", timeline(answered(item("skipped", ["A"]))), false],
    [
      "dismissed with an option answer",
      timeline({ version: 1, outcome: "dismissed", items: [item("option", ["A"])] }),
      false,
    ],
    [
      "expired with a custom answer",
      timeline({ version: 1, outcome: "expired", items: [item("custom", ["A"])] }),
      false,
    ],
    ["bell in a question", timeline(answered(item("skipped", [], "ring\u0007"))), false],
    ["carriage return in an answer", timeline(answered(item("custom", ["a\rb"]))), false],
    ["DEL in a header", timeline(answered(item("skipped", [], "Which?", "Fo\u007Frmat"))), false],
    ["blank question", timeline(answered(item("skipped", [], " \n\t "))), false],
    ["no-break-space header", timeline(answered(item("skipped", [], "Which?", " ﻿"))), false],
    ["blank option label", timeline(answered(item("option", ["  "]))), false],
    [
      "five items",
      timeline(answered(...Array.from({ length: 5 }, () => item("skipped", [])))),
      false,
    ],
    ["no items", timeline(answered()), false],
    [
      "unknown recap version",
      timeline({ version: 2, outcome: "answered", items: [item("skipped", [])] }),
      false,
    ],
    [
      "unknown outcome",
      timeline({ version: 1, outcome: "cancelled", items: [item("skipped", [])] }),
      false,
    ],
    ["unknown kind", timeline(answered(item("text", ["A"]))), false],
    [
      "wrong tool",
      timeline(answered(item("option", ["A"])), { toolName: "read_file", label: "Read file" }),
      false,
    ],
    ["failed step", timeline(answered(item("option", ["A"])), { status: "failed" }), false],
    [
      "running step",
      timeline(answered(item("option", ["A"])), { status: "running", finishedAt: undefined }),
      false,
    ],
  ];
  const { contentOffset: _offset, ...versionTwoStep } = step;
  cases.push([
    "version 2 timeline",
    {
      version: 2,
      generationId: "gen-1",
      status: "completed",
      startedAt: 1,
      finishedAt: 1,
      steps: [{ ...versionTwoStep, questionnaire: answered(item("option", ["A"])) }],
    },
    false,
  ]);
  for (const [name, candidate, expected] of cases) {
    const wire = JSON.parse(JSON.stringify(candidate)) as Record<string, unknown>;
    assert.equal(
      validateTimeline(wire),
      expected,
      `schema: ${name} ${JSON.stringify(validateTimeline.errors)}`,
    );
    assert.equal(Boolean(parseGenerationTimeline(wire)), expected, `runtime: ${name}`);
  }
  // Without the recap, the base step is valid on both sides, so each rejection
  // above comes from the questionnaire rule rather than the surrounding step.
  const { questionnaire: _q, ...bare } = record(
    (timeline(undefined).steps as unknown[])[0],
    "step",
  );
  for (const overrides of [
    {},
    { toolName: "read_file", label: "Read file" },
    { status: "failed" },
  ]) {
    const plain = { ...timeline(undefined), steps: [{ ...bare, ...overrides }] };
    assert.equal(validateTimeline(plain), true, JSON.stringify(overrides));
    assert.ok(parseGenerationTimeline(plain), JSON.stringify(overrides));
  }
  const versionTwo = {
    version: 2,
    generationId: "gen-1",
    status: "completed",
    startedAt: 1,
    finishedAt: 1,
    steps: [versionTwoStep],
  };
  assert.equal(validateTimeline(versionTwo), true);
  assert.ok(parseGenerationTimeline(versionTwo));
});

test("web page extract recap OpenAPI constraints agree with the runtime timeline parser", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const ajv = new Ajv2020({ strict: false });
  const validateTimeline = ajv.compile({
    $ref: "#/components/schemas/GenerationTimeline",
    components: spec.components,
  });
  const step = {
    id: "tool-1",
    order: 0,
    kind: "tool",
    toolCallId: "call-1",
    toolName: "web_fetch",
    label: "Fetch web page",
    status: "completed",
    startedAt: 1,
    updatedAt: 1,
    finishedAt: 1,
    contentOffset: 0,
    detail: "acme.example",
  };
  const timeline = (extraction: unknown, overrides: Record<string, unknown> = {}) => ({
    version: 3,
    generationId: "gen-1",
    status: "completed",
    startedAt: 1,
    finishedAt: 1,
    steps: [{ ...step, ...overrides, extraction }],
  });
  const read = {
    name: "pro_monthly",
    status: "extracted",
    value: "20",
    confidence: 0.97,
    sourceLine: "Pro is $20 per month.",
  };
  const recap = (fields: unknown[], extra: Record<string, unknown> = {}) => ({
    version: 1,
    host: "acme.example",
    cut: false,
    fields,
    ...extra,
  });
  const cases: Array<[name: string, candidate: Record<string, unknown>, expected: boolean]> = [
    [
      "extracted, uncertain and null",
      timeline(
        recap([
          read,
          {
            name: "seats",
            status: "uncertain",
            value: "50",
            confidence: 0.4,
            sourceLine: "Up to 50 seats.",
          },
          { name: "enterprise", status: "null" },
        ]),
      ),
      true,
    ],
    [
      "a guess that is not on the page",
      timeline(recap([{ name: "team", status: "uncertain", value: "1399", notFound: true }])),
      true,
    ],
    [
      "an uncertain field with nothing to show",
      timeline(recap([{ name: "team", status: "uncertain" }])),
      true,
    ],
    ["cut page", timeline(recap([read], { cut: true })), true],
    ["failed extraction", timeline(recap([], { error: "quota" })), true],
    [
      "sixteen fields",
      timeline(
        recap(Array.from({ length: 16 }, (_, index) => ({ name: `f${index}`, status: "null" }))),
      ),
      true,
    ],
    [
      "200 astral code points in a value",
      timeline(recap([{ ...read, value: "😀".repeat(200) }])),
      true,
    ],
    [
      "201 code points in a source line",
      timeline(recap([{ ...read, sourceLine: "x".repeat(201) }])),
      false,
    ],
    [
      "seventeen fields",
      timeline(
        recap(Array.from({ length: 17 }, (_, index) => ({ name: `f${index}`, status: "null" }))),
      ),
      false,
    ],
    ["no fields and no error", timeline(recap([])), false],
    ["an error with fields", timeline(recap([read], { error: "quota" })), false],
    ["unknown error", timeline(recap([], { error: "teapot" })), false],
    [
      "extracted without its page line",
      timeline(recap([{ name: "pro", status: "extracted", value: "20", confidence: 0.9 }])),
      false,
    ],
    [
      "extracted without confidence",
      timeline(
        recap([{ name: "pro", status: "extracted", value: "20", sourceLine: "Pro is $20." }]),
      ),
      false,
    ],
    ["extracted marked not found", timeline(recap([{ ...read, notFound: true }])), false],
    ["null with a value", timeline(recap([{ name: "pro", status: "null", value: "20" }])), false],
    [
      "notFound false",
      timeline(recap([{ name: "pro", status: "uncertain", notFound: false }])),
      false,
    ],
    ["confidence above one", timeline(recap([{ ...read, confidence: 1.2 }])), false],
    ["field name with a space", timeline(recap([{ name: "pro monthly", status: "null" }])), false],
    [
      "field name starting with a digit",
      timeline(recap([{ name: "1price", status: "null" }])),
      false,
    ],
    ["newline in a source line", timeline(recap([{ ...read, sourceLine: "Pro is\n$20" }])), false],
    ["double space in a value", timeline(recap([{ ...read, value: "20  USD" }])), false],
    ["trailing space in the host", timeline(recap([read], { host: "acme.example " })), false],
    ["no-break space in a value", timeline(recap([{ ...read, value: "20 USD" }])), false],
    ["unknown status", timeline(recap([{ name: "pro", status: "maybe" }])), false],
    ["unknown recap version", timeline({ ...recap([read]), version: 2 }), false],
    [
      "wrong tool",
      timeline(recap([read]), { toolName: "web_search", label: "Search the web" }),
      false,
    ],
    ["failed step", timeline(recap([read]), { status: "failed" }), false],
  ];
  const { contentOffset: _offset, ...versionTwoStep } = step;
  cases.push([
    "version 2 timeline",
    {
      version: 2,
      generationId: "gen-1",
      status: "completed",
      startedAt: 1,
      finishedAt: 1,
      steps: [{ ...versionTwoStep, extraction: recap([read]) }],
    },
    false,
  ]);
  for (const [name, candidate, expected] of cases) {
    const wire = JSON.parse(JSON.stringify(candidate)) as Record<string, unknown>;
    assert.equal(
      validateTimeline(wire),
      expected,
      `schema: ${name} ${JSON.stringify(validateTimeline.errors)}`,
    );
    assert.equal(Boolean(parseGenerationTimeline(wire)), expected, `runtime: ${name}`);
  }
  // The wire refuses keys it does not name; the runtime parser rebuilds the
  // recap, so a stray key never reaches what the host sends.
  const stray = timeline(recap([read], { page: "the whole page" }));
  assert.equal(validateTimeline(stray), false);
  const rebuilt = parseGenerationTimeline(stray);
  assert.ok(rebuilt);
  assert.equal(validateTimeline(JSON.parse(JSON.stringify(rebuilt))), true);
  // Without the recap the base step is valid on both sides, so each rejection
  // above comes from the extraction rule rather than the surrounding step.
  const { extraction: _e, ...bare } = record((timeline(undefined).steps as unknown[])[0], "step");
  for (const overrides of [
    {},
    { toolName: "web_search", label: "Search the web" },
    { status: "failed" },
  ]) {
    const plain = { ...timeline(undefined), steps: [{ ...bare, ...overrides }] };
    assert.equal(validateTimeline(plain), true, JSON.stringify(overrides));
    assert.ok(parseGenerationTimeline(plain), JSON.stringify(overrides));
  }
});

test("approval scope schemas accept the shared fixture and only allow-with-scope requests", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as {
    components: { schemas: Record<string, object> };
    paths: Record<
      string,
      { post: { requestBody: { content: Record<string, { schema: object }> } } }
    >;
  };
  const fixture = (await json("fixtures/contract.json")) as {
    streamApproval: { approval: Record<string, unknown> };
  };
  const ajv = new Ajv2020({ strict: false });
  const pending = ajv.compile({
    $ref: "#/components/schemas/PendingApproval",
    components: spec.components,
  });
  const request = ajv.compile({
    ...spec.paths["/approvals/{approvalId}/respond"]!.post.requestBody.content["application/json"]!
      .schema,
    components: spec.components,
  });
  const approval = fixture.streamApproval.approval;
  assert.equal(pending(approval), true);
  const { scopes: _scopes, ...legacy } = approval;
  assert.equal(pending(legacy), true, "revision 16 servers omit scopes");
  assert.equal(
    pending({ ...approval, scopes: ["once"] }),
    false,
    "a once-only offer is omitted, not listed",
  );
  assert.equal(pending({ ...approval, scopes: ["once", "forever"] }), false);

  assert.equal(request({ decision: "allow" }), true);
  assert.equal(request({ decision: "allow", scope: "always" }), true);
  assert.equal(request({ decision: "deny", scope: "chat" }), false);
  assert.equal(request({ decision: "allow", scope: "workspace" }), false);
});

test("schedule card schemas accept the shared fixture and turn away every structurally malformed card", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  type Labeled = { label: string; schedule: unknown };
  const { scheduleCards } = (await json("fixtures/contract.json")) as {
    scheduleCards: {
      streamApproval: { approval: Record<string, unknown> };
      phoneRunEvents: Array<{ type: string; payload: Record<string, unknown> }>;
      cards: Labeled[];
      rejected: Labeled[];
    };
  };
  const ajv = new Ajv2020({ strict: false });
  const pending = ajv.compile({
    $ref: "#/components/schemas/PendingApproval",
    components: spec.components,
  });
  const runEvent = ajv.compile({
    $ref: "#/components/schemas/RunEvent",
    components: spec.components,
  });
  const card = ajv.compile({
    $ref: "#/components/schemas/ApprovalSchedule",
    components: spec.components,
  });

  assert.equal(pending(scheduleCards.streamApproval.approval), true);
  for (const event of scheduleCards.phoneRunEvents) assert.equal(runEvent(event), true, event.type);
  const carded = scheduleCards.phoneRunEvents.filter(
    (event) => event.payload.schedule !== undefined,
  );
  assert.ok(carded.length > 0);
  for (const event of carded) assert.equal(card(event.payload.schedule), true);
  for (const { label, schedule } of scheduleCards.cards) assert.equal(card(schedule), true, label);

  // Control and bidirectional characters are a text rule every reader enforces, not a schema shape.
  const textRuleOnly = new Set(["bidi-name", "control-in-cadence"]);
  for (const { label, schedule } of scheduleCards.rejected) {
    if (textRuleOnly.has(label)) continue;
    assert.equal(card(schedule), false, label);
    assert.equal(pending({ ...scheduleCards.streamApproval.approval, schedule }), false, label);
  }
});

test("pairing request OpenAPI schemas accept the shared fixture and keep phones and stray envelopes out", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const fixture = parseAidenRemoteContractFixture(await json("fixtures/contract.json"));
  const section = fixture.pairingRequests!;
  const ajv = new Ajv2020({ strict: false });
  const schema = (name: string) =>
    ajv.compile({ $ref: `#/components/schemas/${name}`, components: spec.components });
  const create = schema("PairingRequestCreate");
  const created = schema("PairingRequestCreated");
  const status = schema("PairingRequestStatus");
  assert.equal(create(section.create.request), true);
  assert.equal(created(section.create.response), true);
  assert.equal(schema("PairingRequestReveal")(section.reveal.request), true);
  assert.equal(schema("PairingRequestRevealed")(section.reveal.response), true);
  for (const entry of section.status) assert.equal(status(entry), true, entry.state);
  assert.equal(schema("ErrorEnvelope")(section.error), true);

  assert.equal(create({ ...section.create.request, deviceType: "iphone" }), false);
  assert.equal(create({ ...section.create.request, credential: "x" }), false);
  const approved = section.status.find((entry) => entry.state === "approved")!;
  const { envelope, ...withoutEnvelope } = approved;
  assert.equal(status(withoutEnvelope), false, "approved always carries its envelope");
  assert.equal(
    status({ ...withoutEnvelope, state: "denied", envelope }),
    false,
    "a denial never carries a credential",
  );
});

test("stream input contracts reject unknown modes, oversized text, and unknown reasons", () => {
  const admitted = parseAidenRemoteStreamInputResult({
    streamId: "stream_1",
    chatId: "chat_1",
    turnId: "turn_1",
    mode: "steer",
    status: "admitted",
    queue: "steer",
    committed: true,
    messageId: "msg_1",
  });
  assert.equal(admitted.mode, "steer");
  assert.equal(admitted.status, "admitted");
  assert.equal(admitted.queue, "steer");

  const rejected = parseAidenRemoteStreamInputResult({
    streamId: "stream_1",
    chatId: "chat_1",
    turnId: "turn_1",
    mode: "queue",
    status: "rejected",
    reason: "capacity",
    committed: false,
  });
  assert.equal(rejected.reason, "capacity");

  assert.throws(() => parseAidenRemoteStreamInputRequest({ mode: "read", text: "x" }), /mode/u);
  assert.throws(
    () => parseAidenRemoteStreamInputRequest({ mode: "steer", text: "x".repeat(200_001) }),
    /text/u,
  );
  assert.throws(
    () =>
      parseAidenRemoteStreamInputResult({
        streamId: "stream_1",
        chatId: "chat_1",
        turnId: "turn_1",
        mode: "queue",
        status: "rejected",
        reason: "violence",
        committed: false,
      }),
    /reason/u,
  );
  // Admitted receipts must name the queue lane; rejected receipts must not.
  assert.throws(
    () =>
      parseAidenRemoteStreamInputResult({
        streamId: "stream_1",
        chatId: "chat_1",
        turnId: "turn_1",
        mode: "steer",
        status: "admitted",
        committed: true,
      }),
    /queue/u,
  );
});

test("provider creation schemas accept the shared keyless fixture and reject unsafe credential shapes", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const fixture = (await json("fixtures/contract.json")) as {
    providerCreation: Record<string, unknown>;
    providerCreationReceipt: Record<string, unknown>;
  };
  const ajv = new Ajv2020({ strict: false });
  const request = ajv.compile({
    $ref: "#/components/schemas/ProviderCreation",
    components: spec.components,
  });
  const receipt = ajv.compile({
    $ref: "#/components/schemas/ProviderCreationReceipt",
    components: spec.components,
  });
  assert.equal(request(fixture.providerCreation), true, JSON.stringify(request.errors));
  assert.equal(receipt(fixture.providerCreationReceipt), true, JSON.stringify(receipt.errors));
  assert.equal(request({ ...fixture.providerCreation, apiKey: "unneeded-key" }), false);
  assert.equal(request({ ...fixture.providerCreation, needsKey: true }), false);
  assert.equal(request({ ...fixture.providerCreation, confirmedForeground: false }), false);
  assert.equal(request({ ...fixture.providerCreation, extra: true }), false);
  assert.equal(receipt({ ...fixture.providerCreationReceipt, apiKey: "leaked-key" }), false);
});

test("fork lineage parses on chats and rows, and a prefill only follows a fork before a prompt", async () => {
  const fixture = record(await json("fixtures/contract.json"), "fixture");
  const chatFork = record(fixture.chatFork, "chatFork");
  const fork = record(record(chatFork.fork, "fork").response, "fork response");
  const editFork = record(record(chatFork.editFork, "editFork").response, "editFork response");
  const clone = <T>(value: T): T => structuredClone(value);
  const forkChat = () => clone(record(fork.chat, "chat"));
  const lineage = () => record(forkChat().forkedFrom, "forkedFrom");

  const parsed = parseAidenRemoteChatForkResult(clone(fork));
  assert.equal(parsed.chat.forkedFrom?.chatId, "chat_fixture_source_01");
  assert.equal(parsed.chat.forkedFrom?.summary?.state, "pending");
  assert.equal(parsed.prefill, undefined);
  const edit = parseAidenRemoteChatForkResult(clone(editFork));
  assert.equal(edit.prefill?.text, "Now check the error codes.");
  assert.equal(edit.prefill?.attachments?.[0]?.name, "codes.txt");

  // A prompt to edit exists only when the fork cut before it.
  assert.throws(
    () => parseAidenRemoteChatForkResult({ ...clone(fork), prefill: { text: "x" } }),
    /prefill belongs to a fork before a prompt/u,
  );
  // A fork response always names its source.
  const { forkedFrom: _lineage, ...plainChat } = forkChat();
  assert.throws(
    () => parseAidenRemoteChatForkResult({ chat: plainChat }),
    /must carry forkedFrom/u,
  );
  // A prefill is one turn, which holds at most ten attachments.
  const prefill = clone(record(editFork.prefill, "prefill"));
  const attachment = (prefill.attachments as unknown[])[0];
  assert.throws(
    () =>
      parseAidenRemoteChatForkResult({
        ...clone(editFork),
        prefill: { ...prefill, attachments: Array.from({ length: 11 }, () => attachment) },
      }),
    /at most 10/u,
  );
  // The next turn redeems restaged attachments by their upload ID.
  assert.throws(
    () =>
      parseAidenRemoteChatForkResult({
        ...clone(editFork),
        prefill: {
          ...prefill,
          attachments: [{ ...record(attachment, "attachment"), id: "attachment_1" }],
        },
      }),
    /uploaded attachment ID/u,
  );
  for (const change of [
    { position: "middle" },
    { chatId: "../other" },
    { at: "yesterday" },
    { summary: { state: "pending" } },
    { extra: true },
    // The desktop keeps the files a summary saw, and calls the focus instructions; neither crosses the wire.
    { summary: { state: "pending", afterMessageId: "m1", files: { read: [], modified: [] } } },
    { summary: { state: "pending", afterMessageId: "m1", instructions: "the parser" } },
    { summary: { state: "ready", afterMessageId: "m1" } },
    { summary: { state: "pending", afterMessageId: "m1", error: "Summary cancelled." } },
  ]) {
    const chat = forkChat();
    chat.forkedFrom = { ...lineage(), ...change };
    assert.throws(() => parseAidenRemoteChatForkResult({ chat }), Error, JSON.stringify(change));
  }

  // A Chat read carries every settled summary state.
  for (const summary of chatFork.summaryStates as unknown[]) {
    const chat = forkChat();
    chat.forkedFrom = { ...lineage(), summary };
    assert.deepEqual(parseAidenRemoteChatForkResult({ chat }).chat.forkedFrom?.summary, summary);
  }

  // Rows show lineage for the sidebar glyph but never carry the summary.
  const row = clone(
    record((record(fixture.chatSummaries, "chatSummaries").summaries as unknown[])[0], "row"),
  );
  const { summary: _summary, ...rowLineage } = lineage();
  assert.deepEqual(
    parseAidenRemoteChatSummaryProjection({ ...row, forkedFrom: rowLineage }).forkedFrom,
    rowLineage,
  );
  assert.equal(parseAidenRemoteChatSummaryProjection(row).forkedFrom, undefined);
  assert.throws(() => parseAidenRemoteChatSummaryProjection({ ...row, forkedFrom: lineage() }));
});

test("mobile simulator fixtures pin the phone viewer's listing, input and MJPEG shapes from revision 26", async () => {
  const raw = (await json("fixtures/contract.json")) as Record<string, unknown>;
  const section = parseAidenRemoteContractFixture(raw).mobileSimulators;
  assert.ok(section);
  assert.equal(section.capability, "simulators:mobile");
  // The listing carries a running Android emulator and a stopped AVD (listed by
  // its AVD name), both shown on a phone as "Open on your Mac to view".
  assert.deepEqual(
    (section.listing.devices as Array<{ id: string; platform: string }>).map(({ id, platform }) => [
      id,
      platform,
    ]),
    [
      ["5A0C1F3E-0000-4000-8000-000000000001", "ios"],
      ["5A0C1F3E-0000-4000-8000-000000000002", "ios"],
      ["emulator-5554", "android"],
      ["Pixel_9_API_35", "android"],
    ],
  );
  // The second sample frame contains the boundary bytes, so only Content-Length frames it.
  const second = Buffer.from(section.mjpeg.framesBase64[1]!, "base64");
  assert.ok(second.includes(Buffer.from("\r\n--frame")));

  const mutate = (change: (copy: Record<string, unknown>) => void) => () => {
    const copy = structuredClone(raw);
    change(copy);
    return parseAidenRemoteContractFixture(copy);
  };
  const mobile = (copy: Record<string, unknown>) =>
    record(copy.mobileSimulators, "mobileSimulators");
  assert.throws(
    mutate((copy) => {
      delete (record(mobile(copy).listing, "listing").devices as Array<Record<string, unknown>>)[2]!
        .platform;
    }),
    /missing platform/u,
  );
  // The fixture admits exactly the ids the desktop lists: a leading dot or a path separator never parses.
  for (const id of [".hidden", "../hub/admin", "a b", "x".repeat(129)]) {
    assert.throws(
      mutate((copy) => {
        (record(mobile(copy).listing, "listing").devices as Array<Record<string, unknown>>)[3]!.id =
          id;
      }),
      /device 3 id is invalid/u,
      id,
    );
  }
  assert.throws(
    mutate((copy) => {
      record(mobile(copy).listing, "listing").chatDeviceIds = ["NOT-LISTED"];
    }),
    /chatDeviceIds must name listed devices/u,
  );
  assert.throws(
    mutate((copy) => {
      record(mobile(copy).sharingOff, "sharingOff").devices = [
        { id: "A", name: "iPhone", platform: "ios", version: "26.0", booted: true, kind: "iphone" },
      ];
    }),
    /no devices while sharing is off/u,
  );
  assert.throws(
    mutate((copy) => {
      // A phone never sends the Duo hinge command or keyboard keys through this contract.
      (mobile(copy).inputMessages as Array<Record<string, unknown>>)[0]!.tag = 0x10;
    }),
    /tag phones never send/u,
  );
  assert.throws(
    mutate((copy) => {
      record(mobile(copy).refusal, "refusal").error = {
        code: "not_found",
        message: "x",
        requestId: "request_fixture_sim_01",
        retryable: false,
      };
    }),
    /must be capability_denied/u,
  );
  assert.throws(
    mutate((copy) => {
      delete copy.phoneRunEvents;
      delete copy.chatFork;
      copy.contractRevision = 25;
      record(copy.hostHealth, "hostHealth").contractRevision = 25;
    }),
    /require contract revision 26/u,
  );
});

test("chat visuals arrive in revision 28 and a malformed visual never costs its message", async () => {
  const raw = await json("fixtures/contract.json");
  const fixture = parseAidenRemoteContractFixture(raw);
  const message = fixture.chat.messages.find((entry) => entry.visuals?.length);
  assert.deepEqual(
    message?.visuals?.map((visual) => [visual.kind, visual.toolCallId]),
    [
      ["html", "call-1"],
      ["ui", "call-2"],
    ],
  );
  // Every snapshot names an image attachment on the same message.
  for (const visual of message?.visuals ?? []) {
    assert.equal(
      message?.attachments?.find((attachment) => attachment.id === visual.snapshotAttachmentId)
        ?.kind,
      "image",
    );
  }

  const chat = structuredClone(record(raw, "fixture").chat) as {
    messages: Record<string, unknown>[];
  };
  const target = chat.messages.find((entry) => Array.isArray(entry.visuals))!;
  const [html, ui] = target.visuals as Record<string, unknown>[];
  target.visuals = [
    { ...html, snapshotAttachmentId: "attachment-that-is-not-here" },
    { ...ui, kind: "video" },
    { ...ui, id: "ui_fixture_02", title: " padded " },
    { ...ui, id: "ui_fixture_03", toolCallId: "tool_fixture_01" },
    { ...ui, id: "ui_fixture_04", privateTree: {} },
    ui,
  ];
  const parsed = parseAidenRemoteChatProjection(chat);
  const kept = parsed.messages.find((entry) => entry.id === target.id);
  assert.equal(kept?.text, target.text);
  assert.deepEqual(
    kept?.visuals?.map((visual) => visual.id),
    ["ui_fixture_01"],
  );

  // A revision-27 Mac (Bot memory, no visuals) cannot carry them.
  const revision27 = structuredClone(raw) as Record<string, unknown>;
  revision27.contractRevision = 27;
  record(revision27.hostHealth, "hostHealth").contractRevision = 27;
  assert.throws(() => parseAidenRemoteContractFixture(revision27), /require contract revision 28/u);
});

test("failed-turn entries parse strictly, with and without a message to retry", async () => {
  const raw = (await json("fixtures/contract.json")) as { botSessionFailedTurns: unknown[] };
  const [withRetry, withoutRetry] = raw.botSessionFailedTurns.map(parseAidenRemoteBotSessionEntry);
  assert.deepEqual(withRetry, raw.botSessionFailedTurns[0]);
  assert.equal(withRetry?.type === "failed_turn" && withRetry.retryText, "Plan my week, please.");
  assert.deepEqual(withoutRetry, { type: "failed_turn", id: "entry_16:failed" });
  for (const invalid of [
    { type: "failed_turn", id: "entry_1:failed", retryText: "" },
    { type: "failed_turn", id: "entry_1:failed", errorMessage: "provider down" },
    { type: "failed_turn", id: "entry 1" },
  ]) {
    assert.throws(() => parseAidenRemoteBotSessionEntry(invalid));
  }
});

test("Bot sessions carry the waiting approval, and approval frames parse strictly", async () => {
  const raw = (await json("fixtures/contract.json")) as {
    botSession: Record<string, unknown>;
    botSessionEvents: unknown[];
  };
  const events = raw.botSessionEvents.map(parseAidenRemoteBotSessionEvent);
  assert.deepEqual(events, raw.botSessionEvents, "every fixture frame round-trips");
  const approvals = events.flatMap((event) =>
    event.type === "approval" ? [event.payload.approval] : [],
  );
  assert.equal(approvals.length, 2);
  assert.equal(approvals[0]?.canAllow, true);
  assert.equal(approvals[1], null, "a settled approval clears");

  const waiting = approvals[0]!;
  assert.deepEqual(
    parseAidenRemoteBotSession({ ...raw.botSession, approval: waiting }).approval,
    waiting,
  );
  const { approval: _approval, ...missing } = raw.botSession;
  assert.throws(() => parseAidenRemoteBotSession(missing), /approval is required/u);
  for (const invalid of [
    { ...waiting, scopes: ["once"] },
    { ...waiting, canAllow: "yes" },
    { ...waiting, waitId: "wait id" },
    { ...waiting, summary: "" },
  ]) {
    assert.throws(() => parseAidenRemoteBotSession({ ...raw.botSession, approval: invalid }));
  }
});

test("the shared Bot avatar palette fixture is exactly the desktop colour table", async () => {
  const raw = (await json("fixtures/contract.json")) as { botAvatarPalette?: unknown };
  // iOS and Android test their palettes against this same fixture.
  assert.deepEqual(raw.botAvatarPalette, {
    face: BOT_AVATAR_FACE_HEX,
    colors: BOT_AVATAR_COLOR_HEX,
  });
  assert.deepEqual(Object.keys(BOT_AVATAR_COLOR_HEX), [...BOT_AVATAR_COLORS]);
  for (const value of [BOT_AVATAR_FACE_HEX, ...Object.values(BOT_AVATAR_COLOR_HEX)]) {
    assert.match(value, /^#[0-9A-F]{6}$/u);
  }
});

test("Bot attachment references arrive in revision 33 and only where the host announces them", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const section = parseAidenRemoteContractFixture(raw).botAttachments!;
  assert.deepEqual(
    section.send.request.attachmentIds,
    raw.botAttachments.send.request.attachmentIds,
  );
  assert.equal(section.attachmentsOnly.text, "", "attachments make the words optional");
  assert.throws(
    () =>
      parseAidenRemoteBotMessageRequest(raw.botAttachments.send.request, { allowWhenBusy: true }),
    /unsupported field attachmentIds/u,
  );
  for (const sample of raw.botAttachments.rejectedSends) {
    assert.throws(
      () => parseAidenRemoteBotMessageRequest(sample, { allowAttachments: true }),
      Error,
      JSON.stringify(sample),
    );
  }
  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = 32;
  record(older.hostHealth, "hostHealth").contractRevision = 32;
  assert.throws(() => parseAidenRemoteContractFixture(older), /require contract revision 33/u);
});

// ---------------------------------------------------------------------------
// Contract revision 30: Bot chat activity on phones
// ---------------------------------------------------------------------------

test("Bot activity frames carry only the §11 allow-list, and every privacy sample is refused", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw);
  const section = fixture.botActivity!;
  assert.deepEqual(section.session, raw.botActivity.session, "the activity session round-trips");
  assert.deepEqual(section.events, raw.botActivity.events, "every activity frame round-trips");
  const shown = [
    section.session.activity,
    ...section.events.flatMap((event) =>
      event.type === "activity" ? [event.payload.activity] : [],
    ),
  ];
  for (const activity of shown) {
    if (activity === null || activity === undefined) continue;
    assert.deepEqual(
      Object.keys(activity).filter((key) => !["phase", "app", "startedAt"].includes(key)),
      [],
    );
  }
  for (const sample of raw.botActivityPrivacy.rejectedActivities) {
    assert.throws(() => parseAidenRemoteBotSessionActivity(sample), Error, JSON.stringify(sample));
    const frame = { ...raw.botActivity.events[0], payload: { activity: sample } };
    assert.throws(() => parseAidenRemoteBotSessionEvent(frame), Error, JSON.stringify(sample));
  }
  // A few samples are pinned to their reason, so a TypeError can never pass for a refusal.
  const refusedWith = (field: string, pattern: RegExp) => {
    const sample = raw.botActivityPrivacy.rejectedActivities.find(
      (candidate: Record<string, unknown>) => field in candidate,
    );
    assert.throws(() => parseAidenRemoteBotSessionActivity(sample), pattern, field);
  };
  refusedWith("detail", /unsupported field detail/u);
  refusedWith("step", /unsupported field step/u);
  refusedWith("query", /unsupported field query/u);
  for (const sample of raw.botActivityPrivacy.rejectedQueued) {
    assert.throws(
      () => parseAidenRemoteBotSession({ ...raw.botActivity.session, queued: [sample] }),
      Error,
      JSON.stringify(sample),
    );
  }
  const [duplicateIds, twentyOneItems] = raw.botActivityPrivacy.rejectedQueuedLists;
  assert.equal(duplicateIds.length, 2);
  assert.equal(twentyOneItems.length, 21);
  assert.throws(
    () => parseAidenRemoteBotSession({ ...raw.botActivity.session, queued: duplicateIds }),
    /ids must be unique/u,
  );
  assert.throws(
    () => parseAidenRemoteBotSession({ ...raw.botActivity.session, queued: twentyOneItems }),
    /at most 20/u,
  );
  assert.throws(
    () => parseAidenRemoteBotSession({ ...raw.botActivity.session, queued: "not a list" }),
    /must be an array/u,
  );
  const repeated = ({ unit, count }: { unit: string; count: number }) => unit.repeat(count);
  const bounds = raw.botActivityPrivacy.textBounds;
  const queuedWith = (text: string) => ({
    ...raw.botActivity.session,
    queued: [{ submissionId: "18", mode: "queue", text }],
  });
  for (const sample of bounds.queuedText.rejected) {
    assert.throws(
      () => parseAidenRemoteBotSession(queuedWith(repeated(sample))),
      /characters/u,
      `${sample.count} x ${sample.unit}`,
    );
  }
  for (const sample of bounds.queuedText.accepted) {
    assert.equal(
      parseAidenRemoteBotSession(queuedWith(repeated(sample))).queued![0]!.text,
      repeated(sample),
    );
  }
  const appWith = (app: string) => ({ phase: "app", app, startedAt: 1_760_450_000_000 });
  for (const sample of bounds.app.rejected) {
    assert.throws(
      () => parseAidenRemoteBotSessionActivity(appWith(repeated(sample))),
      /characters/u,
      `${sample.count} x ${sample.unit}`,
    );
  }
  for (const sample of bounds.app.accepted) {
    assert.equal(
      parseAidenRemoteBotSessionActivity(appWith(repeated(sample))).app,
      repeated(sample),
    );
  }
  for (const sample of raw.botActivityPrivacy.rejectedChatActivity) {
    assert.throws(
      () => parseAidenRemoteBotDetail({ ...raw.botActivity.detail, chatActivity: sample }),
      Error,
      JSON.stringify(sample),
    );
    assert.throws(() =>
      parseAidenRemoteBotIdentityPatchRequest(
        { chatActivity: sample },
        { allowChatActivity: true },
      ),
    );
  }
});

test("an optional Bot activity key sent as the literal null is refused, never read as absent", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const { activities, sessions, events, entries } = raw.botActivityPrivacy.rejectedNullLiterals;
  assert.deepEqual(
    activities.map((sample: Record<string, unknown>) => sample.app),
    [null],
  );
  assert.deepEqual(
    sessions.map((sample: Record<string, unknown>) => sample.queued),
    [null],
  );
  assert.deepEqual(
    events.map((sample: { payload: Record<string, unknown> }) => sample.payload.queued),
    [null],
  );
  assert.deepEqual(
    entries.map((sample: Record<string, unknown>) => [sample.label, sample.submissionId]),
    [[null, "17"]],
  );
  for (const sample of activities) {
    assert.throws(
      () => parseAidenRemoteBotSessionActivity(sample),
      /app must be/u,
      JSON.stringify(sample),
    );
    const { app: _app, ...withoutApp } = sample;
    assert.deepEqual(
      parseAidenRemoteBotSessionActivity(withoutApp),
      withoutApp,
      "the same activity without the key is fine",
    );
  }
  for (const sample of sessions) {
    assert.throws(() => parseAidenRemoteBotSession(sample), /queued messages must be an array/u);
    const { queued: _queued, ...withoutQueued } = sample;
    assert.equal(
      "queued" in parseAidenRemoteBotSession(withoutQueued),
      false,
      "an absent list stays absent",
    );
  }
  for (const sample of events) {
    assert.throws(
      () => parseAidenRemoteBotSessionEvent(sample),
      /queued messages must be an array/u,
    );
  }
  for (const sample of entries) {
    assert.throws(
      () => parseAidenRemoteBotSessionEntry(sample),
      /Only the person's message can carry a submissionId/u,
    );
    const { label: _label, ...withoutLabel } = sample;
    const entry = parseAidenRemoteBotSessionEntry(withoutLabel);
    assert.equal(
      entry.type === "message" && entry.submissionId,
      "17",
      "the same bubble without the key keeps its id",
    );
  }
});

test("the person's own message carries its submissionId for bot:activity devices only, and every misuse is refused", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw);
  const section = fixture.botActivity!;
  const sent = section.session.entries[0]!;
  assert.equal(sent.type === "message" && sent.role === "user" && sent.submissionId, "17");
  // The queued message 18 was placed in the turn: its bubble now carries the same id.
  assert.deepEqual(section.entryEvent, raw.botActivity.entryEvent, "the entry frame round-trips");
  const placed = section.entryEvent.type === "entry" ? section.entryEvent.payload.entry : undefined;
  assert.equal(
    placed?.type === "message" && placed.submissionId,
    raw.botActivity.session.queued[0].submissionId,
  );

  // What a device without bot:activity is sent for the same session and frame: no new key anywhere.
  const { nonHolder } = raw.botActivityPrivacy;
  const legacy = parseAidenRemoteBotSession(nonHolder.session);
  const legacyFrame = parseAidenRemoteBotSessionEvent(nonHolder.entryEvent);
  for (const value of [legacy, legacyFrame]) {
    assert.equal(JSON.stringify(value).includes("submissionId"), false);
  }
  assert.equal("activity" in legacy || "queued" in legacy, false);
  const withoutId = (entry: Record<string, unknown>) => {
    const { submissionId: _submissionId, ...rest } = entry;
    return rest;
  };
  assert.deepEqual(
    legacy.entries,
    raw.botActivity.session.entries.map(withoutId),
    "the same messages, without their ids",
  );
  assert.equal(legacyFrame.seq, raw.botActivity.entryEvent.seq, "the same seq");
  assert.deepEqual(
    nonHolder.entryEvent.payload.entry,
    withoutId(raw.botActivity.entryEvent.payload.entry),
  );

  for (const sample of raw.botActivityPrivacy.rejectedSubmissionIdEntries) {
    assert.throws(() => parseAidenRemoteBotSessionEntry(sample), Error, JSON.stringify(sample));
  }
  const [assistantWithId, routineWithId] = raw.botActivityPrivacy.rejectedSubmissionIdEntries;
  assert.throws(
    () => parseAidenRemoteBotSessionEntry(assistantWithId),
    /Only the person's message can carry a submissionId/u,
  );
  assert.equal(routineWithId.label, "Morning brief", "a routine's input");
  assert.throws(
    () => parseAidenRemoteBotSessionEntry(routineWithId),
    /Only the person's message can carry a submissionId/u,
  );
  const { submissionId: _routineId, ...routine } = routineWithId;
  assert.deepEqual(
    parseAidenRemoteBotSessionEntry(routine),
    routine,
    "the same routine bubble without an id is fine",
  );
});

test("whenBusy and chatActivity are refused unless the host wires bot-activity-v1", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const send = raw.botActivity.send.request;
  assert.throws(() => parseAidenRemoteBotMessageRequest(send), /unsupported field whenBusy/u);
  assert.deepEqual(parseAidenRemoteBotMessageRequest(send, { allowWhenBusy: true }), send);
  assert.deepEqual(parseAidenRemoteBotMessageRequest({ text: "Hi" }, { allowWhenBusy: true }), {
    text: "Hi",
  });
  assert.throws(() =>
    parseAidenRemoteBotMessageRequest(
      { text: "Hi", whenBusy: "followUp" },
      { allowWhenBusy: true },
    ),
  );
  const patch = raw.botActivity.identityPatch.request;
  assert.throws(
    () => parseAidenRemoteBotIdentityPatchRequest(patch),
    /unsupported field chatActivity/u,
  );
  assert.deepEqual(
    parseAidenRemoteBotIdentityPatchRequest(patch, { allowChatActivity: true }),
    patch,
  );
});

test("the shared phase table is the one the Mac draws, and an unknown phase reads as Working", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const { phases, thinkingKeeps, app, elapsed } = raw.botActivity as {
    phases: Array<{ id: string; word: string; mark: string }>;
    thinkingKeeps: string[];
    app: { app: string; word: string };
    elapsed: Array<{ startedAt: number; now: number; label: string | null }>;
  };
  assert.deepEqual(
    phases.map((phase) => phase.id),
    [...BOT_ACTIVITY_PHASES],
  );
  for (const phase of phases) {
    assert.deepEqual(botActivityDisplay(phase.id, "follows"), {
      phase: phase.id,
      word: phase.word,
      mark: phase.mark,
    });
    assert.equal(
      botActivityDisplay(phase.id, "thinking").phase,
      thinkingKeeps.includes(phase.id) ? phase.id : "thinking",
    );
  }
  assert.equal(botActivityDisplay("app", "follows", app.app).word, app.word);
  assert.deepEqual(
    botActivityDisplay("teleporting", "follows"),
    botActivityDisplay("working", "follows"),
  );
  for (const row of elapsed)
    assert.equal(botElapsedLabel(row.startedAt, row.now), row.label, JSON.stringify(row));
});

// ---------------------------------------------------------------------------
// Contract revision 37: Bot hand-offs and pause on phones
// ---------------------------------------------------------------------------

test("hand-off frames and pause round-trip for holders, and a legacy device never sees a revision-37 word", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const section = parseAidenRemoteContractFixture(raw).botHandoffs!;
  assert.equal(section.capability, "bot:handoffs");
  assert.deepEqual(section.session, raw.botHandoffs.session, "the waiting session round-trips");
  assert.deepEqual(section.events, raw.botHandoffs.events, "every holder frame round-trips");
  assert.deepEqual(
    section.legacy.events,
    raw.botHandoffs.legacy.events,
    "every legacy frame round-trips",
  );
  assert.deepEqual(section.pausedSummary, raw.botHandoffs.pausedSummary);
  assert.deepEqual(section.pausedDetail, raw.botHandoffs.pausedDetail);

  // The card opens and then settles; every route answers for the same wait.
  const cards = section.events.flatMap((event) =>
    event.type === "handoff" ? [event.payload.handoff] : [],
  );
  assert.deepEqual(cards, [section.session.handoff, null]);
  const waitId = section.session.handoff!.waitId;
  assert.equal(section.answer.response.waitId, waitId);
  assert.equal(section.openOnMac.response.waitId, waitId);
  assert.deepEqual(section.pause.response, { state: "paused", interrupted: false });
  assert.equal(section.unpause.response.state, "idle");

  // Both audiences read the same gapless sequence, so a resume cursor works
  // the same way whichever view a device holds.
  const seqs = (events: Array<{ seq: number }>) => events.map((event) => event.seq);
  assert.deepEqual(seqs(section.legacy.events), seqs(section.events));
  assert.deepEqual(seqs(section.events), [41, 42, 43, 44]);
  // The answer is the person's own message, the same entry for both views.
  const answerEntry = (events: Array<{ type: string; payload: { entry?: { id: string } } }>) =>
    events.find(
      (event) =>
        event.type === "entry" && event.payload.entry?.id === "entry_handoff:call_fixture_36",
    );
  assert.deepEqual(answerEntry(section.legacy.events), answerEntry(section.events));

  // A legacy device reads the hand-off as one assistant line and a pause as unavailable.
  const legacyText = JSON.stringify(raw.botHandoffs.legacy);
  assert.doesNotMatch(legacyText, /"handoff"|"paused"|bot_paused/u);
  const notice = section.legacy.session.entries[section.legacy.session.entries.length - 1]!;
  assert.equal(notice.type === "message" && notice.role, "assistant");
  assert.equal(notice.id, `handoff-notice:${waitId}`);
  assert.equal(section.legacy.pausedSession.state, "unavailable");
  assert.equal(section.legacy.pausedSummary.sessionState, "unavailable");
  assert.equal(section.pausedError.error.message, section.legacy.pausedError.error.message);
});

test("hand-off, answer and paused-flag parsers refuse what a closed decoder would refuse", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const card = raw.botHandoffs.session.handoff as Record<string, unknown>;
  assert.deepEqual(parseAidenRemoteBotHandoff(card), card);
  const { why: _why, open: _open, ...bare } = card;
  assert.deepEqual(parseAidenRemoteBotHandoff({ ...bare, kind: "sign_in" }), {
    ...bare,
    kind: "sign_in",
  });
  assert.deepEqual(parseAidenRemoteBotHandoff({ ...card, takesNote: false }), {
    ...card,
    takesNote: false,
  });
  assert.deepEqual(
    parseAidenRemoteBotHandoff(raw.botHandoffs.noNoteHandoff),
    raw.botHandoffs.noNoteHandoff,
  );
  for (const invalid of [
    { ...card, extra: true },
    { ...card, takesNote: true },
    { ...card, takesNote: "false" },
    { ...card, takesNote: null },
    { ...card, kind: "payment" },
    { ...card, waitId: "wait id" },
    { ...card, action: "   " },
    { ...card, action: "x".repeat(161) },
    { ...card, open: { url: "http://bank.example.com/verify" } },
    { ...card, open: { url: "javascript:alert(1)" } },
    { ...card, open: { url: "https://bank.example.com", target: "_blank" } },
  ]) {
    assert.throws(() => parseAidenRemoteBotHandoff(invalid), Error, JSON.stringify(invalid));
  }

  assert.deepEqual(parseAidenRemoteBotHandoffAnswerRequest({ outcome: "skipped" }), {
    outcome: "skipped",
  });
  for (const invalid of [
    { outcome: "later" },
    { outcome: "done", note: "  " },
    { outcome: "done", note: "x".repeat(4_001) },
    { outcome: "done", waitId: card.waitId },
    {},
  ]) {
    assert.throws(
      () => parseAidenRemoteBotHandoffAnswerRequest(invalid),
      Error,
      JSON.stringify(invalid),
    );
  }
  assert.throws(() =>
    parseAidenRemoteBotHandoffOpenOnMacReceipt({ waitId: card.waitId, opened: "yes" }),
  );

  // `paused` and the `paused` session state always travel together; a summary sends the flag only as true.
  const summary = raw.botHandoffs.pausedSummary as Record<string, unknown>;
  assert.throws(() => parseAidenRemoteBotSummary({ ...summary, paused: false }), /must be true/u);
  assert.throws(() => parseAidenRemoteBotSummary({ ...summary, sessionState: "idle" }), /agree/u);
  const { paused: _flag, ...unflagged } = summary;
  assert.throws(() => parseAidenRemoteBotSummary(unflagged), /agree/u);
  const detail = raw.botHandoffs.pausedDetail as Record<string, unknown>;
  assert.equal(
    parseAidenRemoteBotDetail({ ...detail, sessionState: "idle", paused: false }).paused,
    false,
  );
  assert.throws(() => parseAidenRemoteBotDetail({ ...detail, paused: false }), /agree/u);
  assert.throws(() => parseAidenRemoteBotDetail({ ...detail, sessionState: "running" }), /agree/u);

  // A session's hand-off is nullable and closed; a frame carries it wrapped.
  assert.throws(() =>
    parseAidenRemoteBotSession({ ...raw.botHandoffs.session, handoff: { ...card, extra: 1 } }),
  );
  const [opened] = raw.botHandoffs.events as Array<Record<string, unknown>>;
  assert.throws(() => parseAidenRemoteBotSessionEvent({ ...opened, payload: card }));
  assert.throws(() =>
    parseAidenRemoteBotSessionEvent({ ...opened, payload: { handoff: card, approval: null } }),
  );
});

test("Bot hand-off fixtures require their own revision, and an older fixture parses without them", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION - 1;
  record(older.hostHealth, "hostHealth").contractRevision =
    AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION - 1;
  Reflect.deleteProperty(older, "scheduleCards");
  Reflect.deleteProperty(older, "botImages");
  Reflect.deleteProperty(older, "browserRecordings");
  // Bot issues are revision 42, newer than the hand-off fixture's revision.
  Reflect.deleteProperty(older, "botIssues");
  // The number is re-claimed at merge, so the test names it only through the constant.
  assert.throws(
    () => parseAidenRemoteContractFixture(older),
    new RegExp(`require contract revision ${AIDEN_REMOTE_BOT_HANDOFFS_CONTRACT_REVISION}\\b`, "u"),
  );
  Reflect.deleteProperty(older, "botHandoffs");
  Reflect.deleteProperty(older, "spending");
  Reflect.deleteProperty(older, "backgroundJobs");
  Reflect.deleteProperty(older, "rawUploads");
  Reflect.deleteProperty(older, "chatNewWorktree");
  assert.equal(parseAidenRemoteContractFixture(older).botHandoffs, undefined);

  // The fixture guards its own invariants: a legacy view may not leak a holder word.
  const leaky = structuredClone(raw);
  leaky.botHandoffs.legacy.pausedSummary = raw.botHandoffs.pausedSummary;
  assert.throws(() => parseAidenRemoteContractFixture(leaky), /must not carry paused/u);
  const leakySnapshot = structuredClone(raw);
  const settled = leakySnapshot.botHandoffs.legacy.events.find(
    (event: { type: string }) => event.type === "snapshot",
  )!;
  Object.assign(settled.payload.session!, { handoff: null });
  assert.throws(
    () => parseAidenRemoteContractFixture(leakySnapshot),
    /must not carry hand-off or paused/u,
  );
  const wrongCode = structuredClone(raw);
  wrongCode.botHandoffs.legacy.pausedError.error.code = "bot_paused";
  assert.throws(() => parseAidenRemoteContractFixture(wrongCode), /operation_stale/u);
});

test("new worktree fixtures need their own revision, and a moved chat has no messages yet", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw).chatNewWorktree!;
  assert.equal(fixture.response.branch, "aiden/fix-the-login-bug");
  assert.notEqual(
    fixture.response.chat.workspaceId,
    raw.chat.workspaceId,
    "the chat is in the worktree's workspace",
  );

  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION - 1;
  record(older.hostHealth, "hostHealth").contractRevision =
    AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION - 1;
  assert.throws(
    () => parseAidenRemoteContractFixture(older),
    new RegExp(`require contract revision ${AIDEN_REMOTE_NEW_WORKTREE_CONTRACT_REVISION}\\b`, "u"),
  );
  Reflect.deleteProperty(older, "chatNewWorktree");
  assert.equal(parseAidenRemoteContractFixture(older).chatNewWorktree, undefined);

  assert.deepEqual(parseAidenRemoteChatNewWorktreeRequest({ text: "Fix it" }), { text: "Fix it" });
  for (const request of [
    {},
    { text: "   " },
    { text: "x".repeat(4_001) },
    { text: "Fix it", branch: "mine" },
  ]) {
    assert.throws(
      () => parseAidenRemoteChatNewWorktreeRequest(request),
      Error,
      JSON.stringify(request).slice(0, 40),
    );
  }
  const response = raw.chatNewWorktree.response;
  assert.throws(
    () =>
      parseAidenRemoteChatNewWorktreeResponse({
        ...response,
        chat: { ...response.chat, messages: raw.chat.messages },
      }),
    /no messages yet/u,
  );
  assert.throws(
    () => parseAidenRemoteChatNewWorktreeResponse({ ...response, path: "/Users/sam/x" }),
    /unsupported field/u,
  );
  const wrongCode = structuredClone(raw);
  wrongCode.chatNewWorktree.notEmpty.error.code = "invalid_request";
  assert.throws(() => parseAidenRemoteContractFixture(wrongCode), /operation_stale/u);
});

test("spending fixtures need their own revision, parse strictly, and refuse with a code older phones know", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw).spending!;
  assert.equal(fixture.chat.spending?.state, "nearing");
  assert.equal(fixture.chatAllowMore.response.spending?.allowedUsd, 10);
  assert.equal(fixture.none.spending, null);

  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION - 1;
  record(older.hostHealth, "hostHealth").contractRevision =
    AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION - 1;
  assert.throws(
    () => parseAidenRemoteContractFixture(older),
    new RegExp(
      `require contract revision ${AIDEN_REMOTE_SPENDING_LIMITS_CONTRACT_REVISION}\\b`,
      "u",
    ),
  );
  Reflect.deleteProperty(older, "spending");
  Reflect.deleteProperty(older, "backgroundJobs");
  Reflect.deleteProperty(older, "rawUploads");
  Reflect.deleteProperty(older, "chatNewWorktree");
  assert.equal(parseAidenRemoteContractFixture(older).spending, undefined);

  const status = raw.spending.bot;
  const bad = (change: (copy: RawContractFixture["spending"]["bot"]) => void) => {
    const copy = structuredClone(status);
    change(copy);
    return () => parseAidenRemoteSpendingStatus(copy);
  };
  assert.deepEqual(parseAidenRemoteSpendingStatus(status), status);
  assert.throws(
    bad((copy) => {
      Object.assign(copy.spending, { costUsd: 1 });
    }),
    /unsupported field/u,
  );
  assert.throws(
    bad((copy) => {
      copy.spending.state = "over";
    }),
  );
  assert.throws(
    bad((copy) => {
      copy.spending.limitUsd = 0;
    }),
    /positive/u,
  );
  assert.throws(
    bad((copy) => {
      copy.spending.spentUsd = -1;
    }),
  );
  assert.throws(
    bad((copy) => {
      copy.spending.allowedUsd = 1;
    }),
    /below the limit/u,
  );
  assert.throws(
    bad((copy) => {
      Reflect.deleteProperty(copy.spending, "periodEnd");
    }),
    /month/u,
  );
  assert.throws(
    bad((copy) => {
      copy.spending.period = "chat";
    }),
    /month/u,
  );

  const wrongCode = structuredClone(raw);
  wrongCode.spending.refusal.error.code = "spending_limit";
  assert.throws(() => parseAidenRemoteContractFixture(wrongCode));
});

test("raw upload fixtures need their own revision, and every client spells a picture's name the same way", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw).rawUploads!;
  assert.equal(fixture.request.encodedName, "Caf%C3%A9%20photo.png");
  assert.equal(fixture.response.size, Buffer.from(fixture.request.bodyBase64, "base64").length);
  assert.equal(fixture.withoutGrant.error.code, "capability_denied");

  // Only RFC 3986 unreserved characters stay as they are, so a name like
  // "it's (1)!.png" is spelled alike by the Mac, iOS and Android.
  assert.equal(encodeAidenRemoteAttachmentName("it's (1)*!.png"), "it%27s%20%281%29%2A%21.png");
  assert.equal(encodeAidenRemoteAttachmentName("a-b_c.d~e.jpg"), "a-b_c.d~e.jpg");
  assert.equal(decodeURIComponent(encodeAidenRemoteAttachmentName("写真 📷.jpeg")), "写真 📷.jpeg");

  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  // Sections from later revisions leave with the downgrade, so only this one is refused.
  Reflect.deleteProperty(older, "chatNewWorktree");
  older.contractRevision = AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION - 1;
  record(older.hostHealth, "hostHealth").contractRevision =
    AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION - 1;
  assert.throws(
    () => parseAidenRemoteContractFixture(older),
    new RegExp(`require contract revision ${AIDEN_REMOTE_RAW_UPLOADS_CONTRACT_REVISION}\\b`, "u"),
  );
  Reflect.deleteProperty(older, "rawUploads");
  assert.equal(parseAidenRemoteContractFixture(older).rawUploads, undefined);

  const bad = (change: (copy: RawContractFixture["rawUploads"]) => void) => {
    const copy = structuredClone(raw);
    change(copy.rawUploads);
    return () => parseAidenRemoteContractFixture(copy);
  };
  assert.throws(
    bad((copy) => {
      copy.request.encodedName = encodeURIComponent("Café photo.png").replace("%20", "+");
    }),
    /percent-encoded/u,
  );
  assert.throws(
    bad((copy) => {
      copy.request.contentLength += 1;
    }),
    /exact length/u,
  );
  assert.throws(
    bad((copy) => {
      copy.request.contentType = "image/gif";
    }),
    /PNG or JPEG/u,
  );
  assert.throws(
    bad((copy) => {
      copy.response.size += 1;
    }),
    /describes the picture/u,
  );
  assert.throws(
    bad((copy) => {
      copy.withoutGrant.error.code = "forbidden";
    }),
  );
});

test("background job fixtures need their own revision, and the parser and schema refuse what a phone cannot show", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw).backgroundJobs!;
  assert.equal(fixture.list.jobs.filter((job) => job.state === "running").length, 2);
  assert.equal(
    fixture.stop.response.jobs.find((job) => job.id === fixture.stop.jobId)?.state,
    "stopped",
  );
  assert.equal(fixture.notFound.error.code, "not_found");

  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  // Sections from later revisions leave with the downgrade, so only this one is refused.
  Reflect.deleteProperty(older, "chatNewWorktree");
  older.contractRevision = AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION - 1;
  record(older.hostHealth, "hostHealth").contractRevision =
    AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION - 1;
  assert.throws(
    () => parseAidenRemoteContractFixture(older),
    new RegExp(
      `require contract revision ${AIDEN_REMOTE_BACKGROUND_JOBS_CONTRACT_REVISION}\\b`,
      "u",
    ),
  );
  Reflect.deleteProperty(older, "backgroundJobs");
  Reflect.deleteProperty(older, "rawUploads");
  assert.equal(parseAidenRemoteContractFixture(older).backgroundJobs, undefined);

  const ajv = new Ajv2020({ strict: false });
  const schema = ajv.compile({
    $ref: "#/components/schemas/BackgroundJobs",
    components: spec.components,
  });
  for (const body of [raw.backgroundJobs.list, raw.backgroundJobs.stop.response]) {
    assert.ok(schema(body), JSON.stringify(schema.errors));
    assert.deepEqual(parseAidenRemoteBackgroundJobs(body), body);
  }
  const running = raw.backgroundJobs.list.jobs[0];
  const failed = raw.backgroundJobs.list.jobs[2];
  for (const [why, job, schemaRefuses] of [
    ["a running job has no end time", { ...running, endedAt: failed.endedAt }, false],
    ["an ended job has an end time", { ...failed, endedAt: undefined }, false],
    ["an ended job serves no ports", { ...failed, ports: [5173] }, false],
    ["a running job has no exit code", { ...running, exitCode: 0 }, false],
    ["a stopped job says why", { ...failed, state: "stopped", exitCode: undefined }, false],
    ["only a stopped job says why", { ...failed, endReason: "person" }, false],
    ["a command's leftover cannot fail", { ...failed, fromCommand: true }, false],
    ["ports are TCP ports", { ...running, ports: [70_000] }, true],
    ["a few ports at most", { ...running, ports: [1, 2, 3, 4, 5, 6] }, true],
    ["ids are job ids", { ...running, id: "job_1" }, true],
    ["no unknown fields", { ...running, command: "npm run dev" }, true],
  ] as const) {
    const body = JSON.parse(JSON.stringify({ jobs: [job] }));
    assert.throws(() => parseAidenRemoteBackgroundJobs(body), Error, why);
    if (schemaRefuses) assert.equal(schema(body), false, why);
  }
  const twice = { jobs: [running, running] };
  assert.throws(() => parseAidenRemoteBackgroundJobs(twice), /repeated/u);
});

test("Bot hand-off OpenAPI schemas accept the shared fixture and refuse what the parsers refuse", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const section = raw.botHandoffs;
  const ajv = new Ajv2020({ strict: false });
  const schema = (name: string) =>
    ajv.compile({ $ref: `#/components/schemas/${name}`, components: spec.components });
  // BotSession composes BotSessionState with allOf, which plain JSON Schema
  // validators read as closed, so the session's hand-off is checked on its own.
  const handoff = schema("BotHandoff");
  const event = schema("BotSessionEvent");
  const state = schema("BotSessionState");
  const summary = schema("BotSummary");
  const detail = schema("BotDetail");
  const answer = schema("BotHandoffAnswerRequest");
  const error = schema("ErrorEnvelope");
  for (const [validate, sample, label] of [
    [handoff, section.session.handoff, "session hand-off"],
    [handoff, section.events[0].payload.handoff, "hand-off frame"],
    [answer, section.answer.request, "answer"],
    [schema("BotHandoffAnswerReceipt"), section.answer.response, "answer receipt"],
    [schema("BotHandoffOpenOnMacReceipt"), section.openOnMac.response, "open-on-Mac receipt"],
    [state, section.pause.response, "pause"],
    [state, section.unpause.response, "unpause"],
    [summary, section.pausedSummary, "paused summary"],
    [summary, section.legacy.pausedSummary, "legacy paused summary"],
    [detail, section.pausedDetail, "paused detail"],
    [error, section.pausedError, "paused error"],
    [error, section.legacy.pausedError, "legacy paused error"],
  ] as const) {
    assert.equal(validate(sample), true, `${label}: ${JSON.stringify(validate.errors)}`);
  }
  for (const frame of [...section.events, ...section.legacy.events]) {
    assert.equal(event(frame), true, `${frame.type} ${frame.seq}: ${JSON.stringify(event.errors)}`);
  }
  assert.equal(answer({ outcome: "later" }), false);
  assert.equal(answer({ outcome: "done", note: "" }), false);
  assert.equal(summary({ ...section.pausedSummary, paused: false }), false);
  assert.equal(handoff({ ...section.session.handoff, extra: true }), false);
  assert.equal(
    handoff({ ...section.session.handoff, open: { url: "http://bank.example.com" } }),
    false,
  );
});

test("Bot shared images need their own revision, and the schema and parser accept the fixture and refuse inline bytes", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw).botImages!;
  assert.equal(fixture.capability, "bot:images");

  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION - 1;
  record(older.hostHealth, "hostHealth").contractRevision =
    AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION - 1;
  Reflect.deleteProperty(older, "browserRecordings");
  assert.throws(
    () => parseAidenRemoteContractFixture(older),
    new RegExp(`require contract revision ${AIDEN_REMOTE_BOT_IMAGES_CONTRACT_REVISION}\\b`, "u"),
  );
  Reflect.deleteProperty(older, "botImages");
  Reflect.deleteProperty(older, "spending");
  Reflect.deleteProperty(older, "backgroundJobs");
  Reflect.deleteProperty(older, "rawUploads");
  Reflect.deleteProperty(older, "chatNewWorktree");
  assert.equal(parseAidenRemoteContractFixture(older).botImages, undefined);

  const ajv = new Ajv2020({ strict: false });
  const entry = ajv.compile({
    $ref: "#/components/schemas/BotSessionEntry",
    components: spec.components,
  });
  for (const sample of [raw.botImages.entry, raw.botImages.legacyEntry]) {
    assert.equal(entry(sample), true, JSON.stringify(entry.errors));
  }
  const inline = { ...raw.botImages.entry, data: "iVBORw0KGgo=" };
  const gif = { ...raw.botImages.entry, mimeType: "image/gif" };
  const huge = { ...raw.botImages.entry, size: 8 * 1024 * 1024 + 1 };
  for (const refused of [inline, gif, huge]) {
    assert.equal(entry(refused), false, JSON.stringify(refused).slice(0, 80));
    assert.throws(() => parseAidenRemoteBotSessionEntry(refused));
  }
  const mismatched = structuredClone(raw);
  mismatched.botImages.imagePath = "/bots/bot_fixture_01/session/images/entry_other";
  assert.throws(() => parseAidenRemoteContractFixture(mismatched), /must name the entry/u);
});

test("browser recordings need their own revision, and a recording step carries only a playable recap", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw).browserRecordings!;
  assert.ok(fixture.recordingPath.endsWith(raw.browserRecordings.step.recording.id));

  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION - 1;
  record(older.hostHealth, "hostHealth").contractRevision =
    AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION - 1;
  assert.throws(
    () => parseAidenRemoteContractFixture(older),
    new RegExp(
      `require contract revision ${AIDEN_REMOTE_BROWSER_RECORDINGS_CONTRACT_REVISION}\\b`,
      "u",
    ),
  );
  Reflect.deleteProperty(older, "browserRecordings");
  Reflect.deleteProperty(older, "spending");
  Reflect.deleteProperty(older, "backgroundJobs");
  Reflect.deleteProperty(older, "rawUploads");
  Reflect.deleteProperty(older, "chatNewWorktree");
  assert.equal(parseAidenRemoteContractFixture(older).browserRecordings, undefined);

  const ajv = new Ajv2020({ strict: false });
  const step = ajv.compile({
    $ref: "#/components/schemas/GenerationToolStep",
    components: spec.components,
  });
  const sample = raw.browserRecordings.step;
  assert.equal(step(sample), true, JSON.stringify(step.errors));
  const withPath = {
    ...sample,
    recording: { ...sample.recording, path: "/Users/me/recording.mp4" },
  };
  const gif = { ...sample, recording: { ...sample.recording, mimeType: "image/gif" } };
  const otherTool = { ...sample, toolName: "browser_screenshot" };
  const running = { ...sample, status: "running" };
  for (const refused of [withPath, gif, otherTool, running]) {
    assert.equal(step(refused), false, JSON.stringify(refused).slice(0, 120));
    // The shared timeline parser keeps the step but never the recap.
    const parsed = parseGenerationTimeline({
      version: 3,
      generationId: "g",
      status: "completed",
      startedAt: 0,
      finishedAt: 0,
      steps: [refused],
    });
    assert.equal((parsed?.steps[0] as { recording?: unknown } | undefined)?.recording, undefined);
  }

  const mismatched = structuredClone(raw);
  mismatched.browserRecordings.recordingPath =
    "/chats/chat_fixture_01/recordings/recording-11111111-2222-4333-8444-555555555555";
  assert.throws(() => parseAidenRemoteContractFixture(mismatched), /must name the recording/u);
});

test("Bot issue fixtures round-trip, and every misuse is refused", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw);
  const section = fixture.botIssues!;
  assert.equal(section.capability, "bot:issues");
  assert.deepEqual(
    section.session.issues?.map((issue) => issue.resolved),
    [false, false, false, true],
  );
  const [noAction, routine, stall] = section.session.issues!;
  assert.deepEqual(noAction!.actions, []);
  assert.deepEqual(
    routine!.actions.map((action) => action.kind),
    ["open_chat", "resume_routine"],
  );
  assert.equal(routine!.routineId, "task_fixture_routine_01");
  assert.equal(stall!.kind, "run_stalled");
  assert.equal(section.summary.issueCount, 2);
  assert.equal(section.notification.notifications[0]?.kind, "issue");
  assert.equal(section.notification.notifications[0]?.routineId, undefined);
  assert.equal(section.notification.notifications[0]?.status, undefined);
  assert.equal(section.act.response.result, "done");
  assert.equal(section.notOpen.result, "not_open");
  assert.equal(
    section.events.some((event) => event.type === "issues"),
    true,
  );

  const issue = section.session.issues![1]!;
  for (const bad of [
    { ...issue, kind: "surprise" },
    { ...issue, id: "not an id" },
    { ...issue, title: "x".repeat(81) },
    { ...issue, body: "x".repeat(281) },
    { ...issue, actions: [{ kind: "open_settings", section: "model" }] },
    { ...issue, actions: [{ kind: "resume_routine" }] },
    { ...issue, actions: [{ ...issue.actions[1], routineId: "not an id" }] },
    { ...issue, actions: [...issue.actions, { kind: "stop_run" }] },
    { ...issue, resolved: true },
    { ...issue, extra: true },
  ]) {
    assert.throws(() => parseAidenRemoteBotIssue(bad), JSON.stringify(bad).slice(0, 120));
  }
  assert.throws(() => parseAidenRemoteBotIssueList([noAction, noAction]), /ids must be unique/u);
  assert.throws(
    () =>
      parseAidenRemoteBotIssueList(
        Array.from({ length: AIDEN_REMOTE_BOT_ISSUE_MAX + 1 }, (_, index) => ({
          ...noAction,
          id: `issue_${index}`,
        })),
      ),
    /at most/u,
  );

  // The act body names one action a phone may send, and never settings.
  assert.deepEqual(parseAidenRemoteBotIssueActRequest({ action: { kind: "stop_run" } }), {
    action: { kind: "stop_run" },
  });
  for (const bad of [
    { action: { kind: "open_settings", section: "providers" } },
    { action: { kind: "stop_run", routineId: "routine_1" } },
    { action: { kind: "resume_routine" } },
    { action: { kind: "keep_waiting" }, extra: true },
    {},
  ]) {
    assert.throws(() => parseAidenRemoteBotIssueActRequest(bad), JSON.stringify(bad));
  }
  assert.throws(
    () => parseAidenRemoteBotIssueActReceipt({ result: "later" }),
    /Bot issue act result/u,
  );
  assert.equal(parseAidenRemoteBotIssueActReceipt({ result: "not_open" }).result, "not_open");

  // A session carries issues only for a holder; the parser accepts both shapes
  // and refuses a card that is not the current shape.
  const holder = { ...raw.botSession, issues: section.session.issues };
  assert.equal(parseAidenRemoteBotSession(holder).issues?.length, 4);
  assert.equal("issues" in parseAidenRemoteBotSession(raw.botSession), false);
  assert.throws(
    () => parseAidenRemoteBotSession({ ...holder, issues: [{ ...issue, kind: "surprise" }] }),
    /Bot issue kind/u,
  );
});

test("Bot issue OpenAPI schemas accept the shared fixture and refuse what the parsers refuse", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const section = raw.botIssues;
  const ajv = new Ajv2020({ strict: false });
  const schema = (name: string) =>
    ajv.compile({ $ref: `#/components/schemas/${name}`, components: spec.components });
  const issue = schema("BotIssue");
  const event = schema("BotSessionEvent");
  const summary = schema("BotSummary");
  const request = schema("BotIssueActRequest");
  const receipt = schema("BotIssueActReceipt");
  const notification = schema("BotRoutineNotificationList");
  for (const [validate, sample, label] of [
    [issue, section.session.issues[0], "open issue"],
    [issue, section.session.issues[3], "settled issue"],
    [request, section.act.request, "act request"],
    [receipt, section.act.response, "act receipt"],
    [receipt, section.notOpen, "not-open receipt"],
    [summary, section.summary, "summary"],
    [notification, section.notification, "notification feed"],
  ] as const) {
    assert.equal(validate(sample), true, `${label}: ${JSON.stringify(validate.errors)}`);
  }
  for (const frame of section.events) {
    assert.equal(event(frame), true, `${frame.type} ${frame.seq}: ${JSON.stringify(event.errors)}`);
  }
  assert.equal(issue({ ...section.session.issues[1], kind: "surprise" }), false);
  assert.equal(
    issue({ ...section.session.issues[1], actions: [{ kind: "open_settings", section: "model" }] }),
    false,
  );
  assert.equal(issue({ ...section.session.issues[1], resolved: true }), false);
  assert.equal(request({ action: { kind: "open_settings", section: "model" } }), false);
  assert.equal(receipt({ result: "later" }), false);
  assert.equal(summary({ ...section.summary, issueCount: 0 }), false);
  assert.equal(
    notification({
      ...section.notification,
      notifications: [{ ...section.notification.notifications[0], status: "failed" }],
    }),
    false,
    "issue notifications cannot carry a routine status, matching the runtime parser",
  );
});

test("context pressure crosses the wire as counts only, and schema and parser refuse the same shapes", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const { chatContextPressure } = (await json("fixtures/contract.json")) as {
    chatContextPressure: { chatId: string; pressure: Record<string, unknown> };
  };
  const ajv = new Ajv2020({ strict: false });
  const schema = ajv.compile({
    $ref: "#/components/schemas/ChatContextPressure",
    components: spec.components,
  });
  const accepts = (value: unknown) => {
    try {
      parseAidenRemoteChatContextPressure(value);
      return true;
    } catch {
      return false;
    }
  };

  assert.equal(schema(chatContextPressure), true);
  assert.deepEqual(parseAidenRemoteChatContextPressure(chatContextPressure), chatContextPressure);
  const unknown = { chatId: chatContextPressure.chatId, pressure: null };
  assert.equal(schema(unknown), true);
  assert.deepEqual(parseAidenRemoteChatContextPressure(unknown), unknown);

  const pressure = chatContextPressure.pressure;
  const without = (key: string) =>
    Object.fromEntries(Object.entries(pressure).filter(([name]) => name !== key));
  const refused: Record<string, unknown> = {
    "a breakdown": {
      ...pressure,
      breakdown: { categories: [{ id: "mcp-tools", tokens: 18_000 }], deferred: [] },
    },
    "a prompt cache": { ...pressure, promptCache: { ttlMs: 300_000, lastRequestAt: 1 } },
    "history detail": { ...pressure, compressibleHistoryMessages: 4 },
    "a negative count": { ...pressure, messageTokens: -1 },
    "an empty window": { ...pressure, contextWindow: 0 },
    "an unknown source": { ...pressure, source: "guessed" },
    "a string count": { ...pressure, contextTokens: "48250" },
    "no source": without("source"),
    "no computedAt": without("computedAt"),
  };
  for (const [label, candidate] of Object.entries(refused)) {
    assert.equal(schema({ chatId: chatContextPressure.chatId, pressure: candidate }), false, label);
    assert.equal(
      accepts({ chatId: chatContextPressure.chatId, pressure: candidate }),
      false,
      label,
    );
  }
  for (const [label, envelope] of Object.entries({
    "no pressure key": { chatId: chatContextPressure.chatId },
    "a path-shaped chat id": { chatId: "../chat", pressure: null },
    "an extra key": { ...chatContextPressure, draftText: "hello" },
  })) {
    assert.equal(schema(envelope), false, label);
    assert.equal(accepts(envelope), false, label);
  }
  // JSON cannot carry a non-finite number, so only the parser sees one.
  assert.equal(
    accepts({ chatId: "chat-1", pressure: { ...pressure, percentOfWindow: Number.NaN } }),
    false,
  );
});

test("the host's full context projection is reduced to the documented counts", () => {
  const desktop = {
    contextTokens: 9_000,
    contextWindow: 128_000,
    inputBudgetTokens: 100_000,
    reservedTokens: 28_000,
    percentOfWindow: 7.03,
    percentOfUsableInput: 9,
    shouldCompact: false,
    messageTokens: 3_000,
    staticTokens: 6_000,
    providerUsageTokens: 8_500,
    addedAfterUsageAnchorTokens: 500,
    compressibleHistoryMessages: 2,
    source: "provider-anchored",
    computedAt: 1_787_166_120_000,
    breakdown: {
      categories: [{ id: "mcp-tools", tokens: 6_000 }],
      deferred: [
        {
          id: "mcp-tools",
          tokens: 400,
          count: 1,
          servers: [{ name: "Acme internal tracker", count: 1, tokens: 400 }],
        },
      ],
    },
    promptCache: { ttlMs: 300_000, lastRequestAt: 1_787_166_000_000 },
  };
  const wire = projectAidenRemoteContextPressure(desktop);
  assert.deepEqual(Object.keys(wire).sort(), [
    "computedAt",
    "contextTokens",
    "contextWindow",
    "inputBudgetTokens",
    "messageTokens",
    "percentOfUsableInput",
    "percentOfWindow",
    "reservedTokens",
    "shouldCompact",
    "source",
    "staticTokens",
  ]);
  assert.equal(JSON.stringify(wire).includes("Acme"), false);
  assert.equal(wire.contextTokens, 9_000);
  assert.equal(wire.source, "provider-anchored");
  // A projection missing a counted field is refused rather than sent half-filled.
  const { staticTokens: _staticTokens, ...partial } = desktop;
  assert.throws(() => projectAidenRemoteContextPressure(partial));
});

test("revision 52 fixtures carry Inbox signals, and a stray or malformed signal fails closed", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = parseAidenRemoteContractFixture(raw);
  const byId = new Map(fixture.chatSummaries.summaries.map((summary) => [summary.id, summary]));
  const waiting = byId.get("chat_fixture_summary_02");
  assert.equal(waiting?.attentionSince, "2026-08-18T19:01:08.000Z");
  assert.equal(waiting?.runStartedAt, "2026-08-18T19:01:00.000Z");
  assert.equal(waiting?.triageRevision, undefined);
  const pinned = byId.get("chat_fixture_summary_01");
  assert.equal(pinned?.triageRevision, 3);
  assert.equal(pinned?.pinnedAt, "2026-08-18T18:45:00.000Z");
  assert.equal(pinned?.snoozedUntil, "2026-08-19T09:00:00.000Z");
  assert.equal(pinned?.doneAt, undefined);
  // The host's bucket: the waiting run orders by its wait, the unseen failure
  // (which outranks its snooze) by its update time.
  assert.equal(waiting?.inboxBucket, "needs_you");
  assert.equal(waiting?.inboxSortAt, waiting?.attentionSince);
  assert.equal(pinned?.inboxBucket, "needs_you");
  assert.equal(pinned?.inboxSortAt, pinned?.updatedAt);
  // Recomputed from each row's own fields, so a placement rule change fails the fixture.
  const at = (value: string | undefined) => (value === undefined ? undefined : Date.parse(value));
  const beforeSnoozeEnds = Date.parse(pinned!.snoozedUntil!) - 60_000;
  for (const row of [waiting!, pinned!]) {
    const placed = hostInboxPlacement(
      Object.fromEntries(
        Object.entries({
          rowState: row.rowState!,
          unread: row.unread === true,
          failed: row.lastRunFailed === true,
          updatedAt: Date.parse(row.updatedAt),
          lastAssistantAt: at(row.lastAssistantAt),
          attentionSince: at(row.attentionSince),
          runStartedAt: at(row.runStartedAt),
          pinnedAt: at(row.pinnedAt),
          doneAt: at(row.doneAt),
          snoozedUntil: at(row.snoozedUntil),
        }).filter(([, value]) => value !== undefined),
      ) as unknown as HostInboxSignals,
      beforeSnoozeEnds,
    );
    assert.deepEqual(
      [row.inboxBucket, row.inboxSortAt],
      [placed.bucket, new Date(placed.sortAt).toISOString()],
      row.id,
    );
  }

  const mutate = (change: (copy: RawContractFixture) => void) => {
    const copy = structuredClone(raw);
    change(copy);
    return () => parseAidenRemoteContractFixture(copy);
  };
  const runState = (copy: Record<string, unknown>) => {
    const events = copy.hostFeedEvents as Record<string, unknown>[];
    return record(events.find((event) => event.type === "run.state")!.payload, "run.state payload");
  };
  const summary = (copy: Record<string, unknown>, id: string) => {
    const page = record(copy.chatSummaries, "chatSummaries");
    return (page.summaries as Record<string, unknown>[]).find((row) => row.id === id)!;
  };
  assert.throws(
    mutate((copy) => {
      runState(copy).state = "working";
    }),
    /belongs to a waiting run/u,
  );
  assert.throws(
    mutate((copy) => {
      runState(copy).attentionSummary = " Allow a write operation?";
    }),
    /must be trimmed/u,
  );
  assert.throws(
    mutate((copy) => {
      runState(copy).attentionSummary = "x".repeat(201);
    }),
  );
  assert.throws(
    mutate((copy) => {
      delete summary(copy, "chat_fixture_summary_01").triageRevision;
    }),
    /triage times need a triageRevision/u,
  );
  assert.throws(
    mutate((copy) => {
      summary(copy, "chat_fixture_summary_02").attentionSince = "yesterday";
    }),
  );
  // A waiting run with no ask is still a waiting run.
  assert.doesNotThrow(
    mutate((copy) => {
      delete runState(copy).attentionSummary;
    }),
  );
});

test("Bot messaging fixtures use revision 54, strict switch shapes and bounded capability vocabulary", async () => {
  const {
    AIDEN_REMOTE_BOT_MESSAGING_CONTRACT_REVISION,
    AIDEN_REMOTE_BOT_MESSAGING_CAPABILITIES,
    parseAidenRemoteBotMessagingSettings,
    parseAidenRemoteBotRoutineNotificationList,
  } = await import("./aiden-remote-protocol.js");
  const raw = record(await json("fixtures/contract.json"), "fixtures");
  const fixture = parseAidenRemoteContractFixture(raw);
  assert.equal(AIDEN_REMOTE_BOT_MESSAGING_CONTRACT_REVISION, 54);
  assert.equal(fixture.contractRevision, AIDEN_REMOTE_CONTRACT_REVISION);
  assert.deepEqual(parseAidenRemoteBotDetail(raw.botMessagingDetail).botMessaging, {
    receive: true,
    send: true,
  });
  assert.deepEqual(
    parseAidenRemoteBotIdentityPatchRequest(raw.botMessagingPatch, { allowBotMessaging: true }),
    { botMessaging: { receive: false } },
  );
  assert.deepEqual(parseAidenRemoteBotMessagingSettings(raw.botMessagingSettings), {
    enabled: false,
  });
  assert.equal(
    parseAidenRemoteBotRoutineNotificationList({
      notifications: [raw.botMessageNotification],
      now: "2026-11-03T12:00:00.000Z",
    }).notifications[0]?.kind,
    "message",
  );
  assert.deepEqual(AIDEN_REMOTE_BOT_MESSAGING_CAPABILITIES, ["bot:messaging"]);
  assert.ok(AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES.includes("bot:messaging"));
  assert.equal(new Set(AIDEN_REMOTE_CAPABILITIES).size, AIDEN_REMOTE_CAPABILITIES.length);
  for (const botMessaging of [
    {},
    { receive: "false" },
    { send: null },
    { receive: true, extra: false },
    null,
  ])
    assert.throws(() =>
      parseAidenRemoteBotIdentityPatchRequest({ botMessaging }, { allowBotMessaging: true }),
    );
  assert.throws(() => parseAidenRemoteBotIdentityPatchRequest({ botMessaging: { send: false } }));
  assert.throws(() =>
    parseAidenRemoteBotDetail({
      ...(raw.botMessagingDetail as object),
      botMessaging: { receive: true },
    }),
  );
});

test("Bot messaging OpenAPI accepts fixtures and rejects malformed switch and notification payloads", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const raw = record(await json("fixtures/contract.json"), "fixtures");
  const ajv = new Ajv2020({ strict: false });
  const schema = (name: string) =>
    ajv.compile({ $ref: `#/components/schemas/${name}`, components: spec.components });
  const detail = schema("BotDetail"),
    patch = schema("BotIdentityPatch"),
    settings = schema("BotMessagingSettings"),
    feed = schema("BotRoutineNotificationList");
  assert.equal(detail(raw.botMessagingDetail), true, JSON.stringify(detail.errors));
  assert.equal(patch(raw.botMessagingPatch), true);
  assert.equal(settings(raw.botMessagingSettings), true);
  assert.equal(
    feed({ notifications: [raw.botMessageNotification], now: "2026-11-03T12:00:00.000Z" }),
    true,
  );
  for (const botMessaging of [
    {},
    { receive: "false" },
    { send: null },
    { receive: true, extra: false },
  ])
    assert.equal(patch({ botMessaging }), false);
  for (const sample of [{}, { enabled: "false" }, { enabled: false, extra: true }])
    assert.equal(settings(sample), false);
  for (const extra of [{ routineId: "routine" }, { status: "succeeded" }])
    assert.equal(
      feed({
        notifications: [{ ...(raw.botMessageNotification as object), ...extra }],
        now: "2026-11-03T12:00:00.000Z",
      }),
      false,
    );
});

test("revision 55 access fixtures and strict public DTOs reject private fields and invalid choices", async () => {
  const {
    parseAidenRemoteBotAccessRequest: card,
    parseAidenRemoteBotAccessAnswerRequest: answer,
    parseAidenRemoteBotAccessAnswerReceipt: receipt,
  } = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const section = parseAidenRemoteContractFixture(raw).botAccessRequests!;
  assert.deepEqual(section, raw.botAccessRequests);
  assert.equal(section.folder.place, "~/Documents/Reports");
  assert.deepEqual(section.wholeMac.choices, ["not_now", "once"]);
  assert.throws(() =>
    parseAidenRemoteBotIssue({
      ...section.issue,
      kind: "run_stalled",
      actions: [{ kind: "dismiss_access" }],
    }),
  );
  assert.deepEqual(receipt({ answered: true }), { answered: true });
  assert.deepEqual(receipt({ answered: true, savedForFuture: true }), {
    answered: true,
    savedForFuture: true,
  });
  for (const savedForFuture of [false, null, "true", 1])
    assert.throws(() => receipt({ answered: true, savedForFuture }));
  for (const choice of ["once", "always", "not_now"])
    assert.deepEqual(answer({ choice }), { choice });
  for (const sample of [{}, { choice: "all" }, { choice: "once", folderPath: "/private" }])
    assert.throws(() => answer(sample));
  for (const sample of [{ answered: false }, { answered: true, waitId: "other" }])
    assert.throws(() => receipt(sample));
  for (const extra of [
    { authorization: {} },
    { botId: "bot_fixture_01" },
    { root: "/private" },
    { toolCallId: "call" },
  ])
    assert.throws(() => card({ ...section.folder, ...extra }));
  for (const change of [
    { label: "x".repeat(121) },
    { why: "x".repeat(401) },
    { place: "x".repeat(513) },
    { why: " " },
    { label: "Bad\u0000" },
    { place: "relative/path" },
    { waitId: "bad_id" },
    { choices: ["once", "always", "not_now"] },
    { choices: ["not_now", "once", "once"] },
  ])
    assert.throws(() => card({ ...section.folder, ...change }));
  assert.throws(() => card({ ...section.wholeMac, choices: ["not_now", "always", "once"] }));
  assert.throws(() => card({ ...section.wholeMac, place: "~/Reports" }));
  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = 54;
  older.hostHealth.contractRevision = 54;
  assert.throws(() => parseAidenRemoteContractFixture(older), /require revision 55/u);
  Reflect.deleteProperty(older, "botAccessRequests");
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  assert.equal(parseAidenRemoteContractFixture(older).botAccessRequests, undefined);
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const validate = new Ajv2020({ strict: false }).compile({
    $ref: "#/components/schemas/BotAccessRequest",
    components: spec.components,
  });
  assert.equal(validate(section.folder), true, JSON.stringify(validate.errors));
  assert.equal(validate(section.wholeMac), true, JSON.stringify(validate.errors));
  assert.equal(validate({ ...section.folder, authorization: {} }), false);
  const receiptSchema = new Ajv2020({ strict: false }).compile({
    $ref: "#/components/schemas/BotAccessAnswerReceipt",
    components: spec.components,
  });
  assert.equal(receiptSchema({ answered: true }), true);
  assert.equal(receiptSchema({ answered: true, savedForFuture: true }), true);
  assert.equal(receiptSchema({ answered: true, savedForFuture: false }), false);
  assert.equal(receiptSchema({ answered: true, authorization: {} }), false);
});

test("the access fixture refuses a holder field in a legacy snapshot or event", async () => {
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const leaked = structuredClone(raw);
  Object.assign(leaked.botAccessRequests.legacy.session, { accessRequest: null });
  assert.throws(() => parseAidenRemoteContractFixture(leaked), /must not carry holder fields/u);
  const eventLeak = structuredClone(raw);
  Object.assign(eventLeak.botAccessRequests.legacy, { events: raw.botAccessRequests.events });
  assert.throws(() => parseAidenRemoteContractFixture(eventLeak), /must not carry access_request/u);
});

test("revision 56 plans decode strictly, preserve absent versus null, and exclude private identities", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const section = protocol.parseAidenRemoteContractFixture(raw).botPlans!;
  assert.deepEqual(section, raw.botPlans);
  assert.equal(protocol.AIDEN_REMOTE_BOT_PLANS_CONTRACT_REVISION, 56);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.equal(section.pending.status, "pending");
  assert.equal(section.active.steps[0].status, "done");
  const parse = protocol.parseAidenRemoteBotPlan;
  for (const change of [
    { botId: "private" },
    { revision: 1 },
    { authorization: {} },
    { requestIds: [] },
    { title: "x".repeat(81) },
    { why: "x".repeat(301) },
    { from: null },
    { expiresAt: null },
    { title: "Bad\u202e" },
    { steps: [{ text: "x", status: "unknown" }] },
    { items: [{ line: "x", details: [], used: 1 }] },
    { items: [{ line: "x", details: [], max: 26, used: 0 }] },
    { items: [{ line: "x", details: [], used: 6, max: 5 }] },
    { items: [{ id: "private", line: "x", details: [] }] },
  ])
    assert.throws(() => parse({ ...section.pending, ...change }));
  for (const input of [{}, { decision: "allow" }, { decision: "approve", planId: "private" }])
    assert.throws(() => protocol.parseAidenRemoteBotPlanRespondRequest(input));
  for (const decision of ["approve", "not_now", "stop"])
    assert.deepEqual(protocol.parseAidenRemoteBotPlanRespondRequest({ decision }), { decision });
  assert.equal(protocol.parseAidenRemoteBotSession(section.legacy.session).plan, undefined);
  assert.equal(
    protocol.parseAidenRemoteBotSession({ ...section.legacy.session, plan: null }).plan,
    null,
  );
  assert.throws(() =>
    protocol.parseAidenRemoteBotSession({ ...section.legacy.session, plan: undefined }),
  );
  assert.throws(() =>
    protocol.parseAidenRemoteBotSessionEvent({ ...section.events[1], payload: {} }),
  );
  const leaked = structuredClone(raw);
  Object.assign(leaked.botPlans.legacy.session, { plan: null });
  assert.throws(() => protocol.parseAidenRemoteContractFixture(leaked));
  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = 55;
  older.hostHealth.contractRevision = 55;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 56/u);
  Reflect.deleteProperty(older, "botPlans");
  Reflect.deleteProperty(older, "botAllowed");
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  assert.equal(protocol.parseAidenRemoteContractFixture(older).botPlans, undefined);
});

test("Bot plan OpenAPI validates canonical payloads and rejects unknown or missing members", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const spec = (await json("openapi.json")) as { components: { schemas: Record<string, object> } };
  const schema = (name: string) =>
    new Ajv2020({ strict: false, validateFormats: false }).compile({
      $ref: `#/components/schemas/${name}`,
      components: spec.components,
    });
  const card = schema("BotPlan");
  for (const plan of [raw.botPlans.pending, raw.botPlans.active])
    assert.equal(card(plan), true, JSON.stringify(card.errors));
  for (const change of [
    { planId: "bad_id" },
    { revision: 1 },
    { title: "" },
    { steps: [] },
    { items: [{ line: "x", details: [], used: 0 }] },
    { from: null },
    { expiresAt: null },
  ])
    assert.equal(card({ ...raw.botPlans.pending, ...change }), false);
  assert.equal(
    card({ ...raw.botPlans.pending, items: [{ line: "x", details: [], used: 6, max: 5 }] }),
    false,
  );
  assert.equal(card({ ...raw.botPlans.pending, title: "Read\ncarefully" }), true);
  const request = schema("BotPlanRespondRequest");
  assert.equal(request(raw.botPlans.respond.request), true);
  assert.equal(request({ decision: "allow" }), false);
  assert.equal(request({ decision: "stop", raw: true }), false);
  const receipt = schema("BotPlanRespondReceipt");
  assert.equal(receipt(raw.botPlans.respond.response), true);
  assert.equal(receipt({ planId: "x", status: "pending" }), false);
  const event = schema("BotSessionEvent");
  for (const frame of raw.botPlans.events)
    assert.equal(event(frame), true, JSON.stringify(event.errors));
  assert.equal(event({ ...raw.botPlans.events[1], payload: {} }), false);
  assert.equal(event({ ...raw.botPlans.events[1], payload: { plan: null, raw: true } }), false);
});

test("plan collection and string bounds reject oversize payloads without weakening legacy sessions", async () => {
  const { parseAidenRemoteBotPlan: parse } = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const plan = raw.botPlans.pending;
  for (const change of [
    { planId: "p".repeat(65) },
    { title: " " },
    { from: "😀".repeat(121) },
    { steps: Array.from({ length: 11 }, () => ({ text: "x", status: "pending" })) },
    { steps: [{ text: "😀".repeat(201), status: "pending" }] },
    { items: Array.from({ length: 9 }, () => ({ line: "x", details: [] })) },
    { items: [{ line: "😀".repeat(121), details: [] }] },
    { items: [{ line: "x", details: ["😀".repeat(161)] }] },
    { items: [{ line: "x", details: Array.from({ length: 7 }, () => "x") }] },
    { items: [{ line: "x", details: [], used: null, max: null }] },
    { items: [{ line: "x", details: [], used: 0.5, max: 1 }] },
    { expiresAt: "tomorrow" },
    { planId: "x/y" },
  ])
    assert.throws(() => parse({ ...plan, ...change }));
  const maximum = parse({
    ...plan,
    title: "😀".repeat(80),
    why: "😀".repeat(300),
    from: "😀".repeat(120),
    steps: [{ text: "😀".repeat(200), status: "done" }],
    items: [{ line: "😀".repeat(120), details: ["😀".repeat(160)], used: 25, max: 25 }],
  });
  assert.equal([...maximum.title].length, 80);
  assert.equal(maximum.items[0]!.used, 25);
});

test("canonical phone plan fixtures identify enforced folders, modes and temporary grant lifetime", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const plans = protocol.parseAidenRemoteContractFixture(raw).botPlans!;
  const files = [
    {
      line: "Files · change /Volumes/Backup/Family Photos for this plan",
      details: [
        "/Volumes/Backup/Family Photos",
        "Read and change · allowed once, for this plan only",
      ],
    },
    { line: "Files · read ~/Documents/Tax Records", details: ["~/Documents/Tax Records"] },
  ];
  for (const plan of [
    plans.pending,
    plans.active,
    plans.session.plan,
    ...plans.events.flatMap((event) =>
      event.type === "snapshot"
        ? [event.payload.session.plan]
        : event.type === "plan" && event.payload.plan
          ? [event.payload.plan]
          : [],
    ),
  ]) {
    assert.ok(plan);
    assert.deepEqual(plan.items.slice(2), files);
    assert.equal(plan.items.filter((item) => item.line.endsWith(" for this plan")).length, 1);
  }
  assert.ok(raw.botPlans.readOnlyFolderPlan);
  const readOnly = protocol.parseAidenRemoteBotPlan(raw.botPlans.readOnlyFolderPlan);
  assert.deepEqual(readOnly.items, [
    {
      line: "Files · read /Volumes/Archive/Tax Records for this plan",
      details: ["/Volumes/Archive/Tax Records", "Read only · allowed once, for this plan only"],
    },
  ]);
});

test("revision 57 allowed fixture is strict and exposes only bounded public list and count vocabulary", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const section = protocol.parseAidenRemoteContractFixture(raw).botAllowed!;
  assert.deepEqual(section, raw.botAllowed);
  assert.equal(protocol.AIDEN_REMOTE_BOT_ALLOWED_CONTRACT_REVISION, 57);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  const all = [...section.paginated.firstPage.entries, ...section.paginated.nextPage.entries];
  assert.equal(all.length, 53);
  assert.equal(all.filter((e) => e.kind === "rule").length, 50);
  assert.equal(all.filter((e) => e.kind === "folder").length, 3);
  assert.equal(new Set(all.map((e) => e.id)).size, 53);
  const parse = protocol.parseAidenRemoteBotAllowedList;
  for (const extra of [
    { target: {} },
    { botId: "private" },
    { authorizationFingerprint: "private" },
    { operationId: "private" },
  ])
    assert.throws(() =>
      parse({ ...section.list, entries: [{ ...section.list.entries[0], ...extra }] }),
    );
  for (const change of [
    { entries: Array.from({ length: 51 }, () => section.list.entries[0]) },
    { nextCursor: null },
    { nextCursor: "" },
    { entries: [{ ...section.list.entries[0], uses: -1 }] },
    { entries: [{ ...section.list.entries[2], uses: 0 }] },
    { entries: [{ ...section.list.entries[0], lastUsedAt: null }] },
    { entries: [{ ...section.list.entries[0], what: "😀".repeat(201) }] },
  ])
    assert.throws(() => parse({ ...section.list, ...change }));
  assert.equal(protocol.parseAidenRemoteBotApproval(section.approval).alwaysCount, 3);
  assert.equal(protocol.parseAidenRemoteBotAccessRequest(section.accessRequest).approvalCount, 3);
  for (const count of [null, undefined, 2, 21, 3.5, "3"]) {
    assert.throws(() =>
      protocol.parseAidenRemoteBotApproval({ ...section.legacyApproval, alwaysCount: count }),
    );
    assert.throws(() =>
      protocol.parseAidenRemoteBotAccessRequest({
        ...section.legacyAccessRequest,
        approvalCount: count,
      }),
    );
  }
  assert.throws(() =>
    protocol.parseAidenRemoteBotApproval({ ...section.approval, canAllow: false }),
  );
  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "voiceInput");
  Reflect.deleteProperty(older, "stoppedSteps");
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = 56;
  older.hostHealth.contractRevision = 56;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 57/u);
  Reflect.deleteProperty(older, "botAllowed");
  assert.equal(protocol.parseAidenRemoteContractFixture(older).botAllowed, undefined);
});

test("D allowed OpenAPI accepts public fixtures, counts and pages and refuses private or unsupported fields", async () => {
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture,
    spec = (await json("openapi.json")) as { components: object };
  const schema = (name: string) =>
    new Ajv2020({ strict: false, validateFormats: false }).compile({
      $ref: `#/components/schemas/${name}`,
      components: spec.components,
    });
  const section = raw.botAllowed,
    list = schema("BotAllowedList"),
    approval = schema("BotApproval"),
    access = schema("BotAccessRequest");
  for (const page of [section.list, ...Object.values(section.paginated), section.remove.response])
    assert.equal(list(page), true, JSON.stringify(list.errors));
  assert.equal(
    list({ ...section.list, entries: [{ ...section.list.entries[0], target: {} }] }),
    false,
  );
  assert.equal(list({ ...section.list, nextCursor: null }), false);
  assert.equal(
    list({ ...section.list, entries: [{ ...section.list.entries[2], uses: 0 }] }),
    false,
  );
  assert.equal(approval(section.approval), true, JSON.stringify(approval.errors));
  assert.equal(approval(section.legacyApproval), true);
  assert.equal(approval({ ...section.approval, canAllow: false }), false);
  assert.equal(approval({ ...section.approval, alwaysCount: 2 }), false);
  assert.equal(access(section.accessRequest), true, JSON.stringify(access.errors));
  assert.equal(access(section.legacyAccessRequest), true);
  assert.equal(access({ ...section.accessRequest, approvalCount: 21 }), false);
  assert.equal(access({ ...section.accessRequest, choices: ["not_now", "once"] }), false);
});

test("revision 63 lets a stopped job say it stopped after the chat went quiet, and earlier fixtures may not", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = protocol.parseAidenRemoteContractFixture(raw).backgroundJobsChatSettled;
  assert.ok(fixture);
  const reasons = new Map(fixture.list.jobs.map((job) => [job.id, job.endReason]));
  assert.equal(reasons.get("job_2c3d4e5f"), "chat-settled");
  assert.equal(reasons.get("job_6a7b8c9d"), "person");

  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = protocol.AIDEN_REMOTE_BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION - 1;
  older.hostHealth.contractRevision = older.contractRevision;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(older),
    new RegExp(
      `Chat-settled background job fixtures require contract revision ${protocol.AIDEN_REMOTE_BACKGROUND_JOBS_CHAT_SETTLED_CONTRACT_REVISION}\\b`,
      "u",
    ),
  );
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  assert.equal(
    protocol.parseAidenRemoteContractFixture(older).backgroundJobsChatSettled,
    undefined,
  );

  const withoutSettled = structuredClone(raw);
  withoutSettled.backgroundJobsChatSettled.list.jobs =
    withoutSettled.backgroundJobsChatSettled.list.jobs.filter(
      (job: { endReason?: string }) => job.endReason !== "chat-settled",
    );
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(withoutSettled),
    /stopped after the chat went quiet/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: object };
  const schema = new Ajv2020({ strict: false }).compile({
    $ref: "#/components/schemas/BackgroundJobs",
    components: spec.components,
  });
  assert.equal(schema(raw.backgroundJobsChatSettled.list), true, JSON.stringify(schema.errors));
  assert.deepEqual(
    protocol.parseAidenRemoteBackgroundJobs(raw.backgroundJobsChatSettled.list),
    raw.backgroundJobsChatSettled.list,
  );
  const settled = raw.backgroundJobsChatSettled.list.jobs[0];
  assert.throws(
    () => protocol.parseAidenRemoteBackgroundJobs({ jobs: [{ ...settled, state: "exited" }] }),
    Error,
    "only a stopped job says why",
  );
  const unlisted = { jobs: [{ ...settled, endReason: "chat-idle" }] };
  assert.throws(
    () => protocol.parseAidenRemoteBackgroundJobs(unlisted),
    Error,
    "reasons come from the list",
  );
  assert.equal(schema(unlisted), false, "reasons come from the list");
});

test("revision 60 marks only user messages Aiden Live sent by voice, and clients drop values they do not know", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_VOICE_INPUT_CONTRACT_REVISION, 60);
  const fixture = protocol.parseAidenRemoteContractFixture(raw).voiceInput;
  assert.ok(fixture);
  const byId = new Map(fixture.chat.messages.map((message) => [message.id, message.inputSource]));
  assert.equal(byId.get("message_fixture_voice_user"), "voice");
  assert.equal(
    byId.get("message_fixture_voice_assistant"),
    undefined,
    "assistant replies never carry the label",
  );
  assert.equal(
    byId.get("message_fixture_voice_unknown"),
    undefined,
    "an unknown source reads as typed",
  );

  // A fixture that claims a different marked set than the parser yields is refused.
  const wrong = structuredClone(raw);
  wrong.voiceInput.voiceMessageIds = [
    "message_fixture_voice_user",
    "message_fixture_voice_assistant",
  ];
  assert.throws(() => protocol.parseAidenRemoteContractFixture(wrong), /marks different messages/u);
  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = 59;
  older.hostHealth.contractRevision = 59;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 60/u);

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: object };
  const message = new Ajv2020({ strict: false, validateFormats: false }).compile({
    $ref: "#/components/schemas/Message",
    components: spec.components,
  });
  const [voiceUser] = raw.voiceInput.chat.messages;
  assert.equal(message(voiceUser), true, JSON.stringify(message.errors));
  const { inputSource: _dropped, ...typed } = voiceUser;
  assert.equal(message(typed), true, "the field is optional, so older hosts stay valid");
  assert.equal(
    message({ ...voiceUser, inputSource: "dictation" }),
    false,
    "hosts send only the voice marker",
  );
});

test("revision 62 reads only the steps Stop cancelled as stopped, and every other cancelled step stays an issue", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_STOPPED_BY_USER_CONTRACT_REVISION, 62);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  const fixture = protocol.parseAidenRemoteContractFixture(raw).stoppedSteps;
  assert.ok(fixture);
  assert.deepEqual(fixture.stoppedStepIds, ["tool-3"]);
  assert.deepEqual(
    fixture.issueStepIds,
    ["tool-2", "tool-4"],
    "a step cancelled before Stop is still an issue",
  );
  const flags = fixture.timeline.steps.map((step) =>
    step.kind === "tool" ? step.stoppedByUser : undefined,
  );
  assert.deepEqual(
    flags,
    [undefined, undefined, true, undefined],
    "the mark survives the shared timeline parser",
  );

  // A fixture that claims a different stopped set than the parser yields is refused.
  const wrong = structuredClone(raw);
  wrong.stoppedSteps.stoppedStepIds = ["tool-2", "tool-3"];
  wrong.stoppedSteps.issueStepIds = ["tool-4"];
  assert.throws(() => protocol.parseAidenRemoteContractFixture(wrong), /marks different steps/u);
  // A mark on a step that did not end cancelled is not a valid timeline.
  const marked = structuredClone(raw);
  marked.stoppedSteps.timeline.steps[3].stoppedByUser = true;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(marked), /valid timeline/u);
  const older = structuredClone(raw);
  older.contractRevision = 61;
  older.hostHealth.contractRevision = 61;
  Reflect.deleteProperty(older, "backgroundJobsChatSettled");
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 62/u);
  Reflect.deleteProperty(older, "stoppedSteps");
  assert.equal(protocol.parseAidenRemoteContractFixture(older).stoppedSteps, undefined);

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: object };
  const step = new Ajv2020({ strict: false, validateFormats: false }).compile({
    $ref: "#/components/schemas/GenerationToolStep",
    components: spec.components,
  });
  const [, cancelled, stopped, failed] = raw.stoppedSteps.timeline.steps;
  assert.equal(step(stopped), true, JSON.stringify(step.errors));
  assert.equal(step(cancelled), true, "the field is optional, so older hosts stay valid");
  assert.equal(
    step({ ...failed, stoppedByUser: true }),
    false,
    "only a cancelled step can carry the mark",
  );
  assert.equal(step({ ...stopped, status: "completed" }), false);
  assert.equal(
    step({ ...stopped, stoppedByUser: false }),
    false,
    "hosts send only the true marker",
  );

  // The mark is a version 3 field: the schema and the desktop parser agree
  // that an older timeline carrying it is invalid, and valid without it.
  const validateTimeline = new Ajv2020({ strict: false, validateFormats: false }).compile({
    $ref: "#/components/schemas/GenerationTimeline",
    components: spec.components,
  });
  const { contentOffset: _offset, ...olderStopped } = stopped;
  const { stoppedByUser: _mark, ...olderPlain } = olderStopped;
  const timelineOf = (version: number, stepValue: unknown) => ({
    version,
    generationId: "gen-1",
    status: "cancelled",
    startedAt: 1,
    finishedAt: 2,
    steps: [{ ...(stepValue as object), order: 0 }],
  });
  assert.equal(
    validateTimeline(timelineOf(3, stopped)),
    true,
    JSON.stringify(validateTimeline.errors),
  );
  assert.ok(parseGenerationTimeline(timelineOf(3, stopped)));
  for (const version of [1, 2]) {
    assert.equal(
      validateTimeline(timelineOf(version, olderStopped)),
      false,
      `schema: version ${version} with the mark`,
    );
    assert.equal(
      parseGenerationTimeline(timelineOf(version, olderStopped)),
      undefined,
      `runtime: version ${version} with the mark`,
    );
    assert.equal(
      validateTimeline(timelineOf(version, olderPlain)),
      true,
      `schema: version ${version} without the mark ${JSON.stringify(validateTimeline.errors)}`,
    );
    assert.ok(
      parseGenerationTimeline(timelineOf(version, olderPlain)),
      `runtime: version ${version} without the mark`,
    );
  }
});

test("revision 64 tells a capable phone why a chat's folder is gone and lets it continue the whole chat elsewhere", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_CONTINUE_IN_NEW_CHAT_CONTRACT_REVISION, 64);
  const section = protocol.parseAidenRemoteContractFixture(raw).continueInNewChat;
  assert.ok(section);
  assert.deepEqual(section, raw.continueInNewChat);
  assert.deepEqual(section.refused.error.details, {
    reason: "folder_missing",
    canContinueInNewChat: true,
  });
  assert.equal(
    section.plainRefusal.error.details,
    undefined,
    "an older phone hears only the sentence",
  );
  assert.deepEqual(
    protocol.parseAidenRemoteDeviceCapabilitiesUpdateRequest({
      accepts: ["chat:continue-in-new-chat"],
    }).accepts,
    ["chat:continue-in-new-chat"],
    "a phone can negotiate it",
  );

  const refused = (
    change: (copy: RawContractFixture["continueInNewChat"]) => void,
    pattern: RegExp,
  ) => {
    const copy = structuredClone(raw);
    change(copy.continueInNewChat);
    assert.throws(() => protocol.parseAidenRemoteContractFixture(copy), pattern);
  };
  refused((c) => {
    c.refused.error.message = "The folder /Users/me/project is missing.";
  }, /must not name a path/u);
  refused((c) => {
    Object.assign(c.plainRefusal.error, { details: { reason: "folder_missing" } });
  }, /plainRefusal must carry no details/u);
  refused((c) => {
    c.refused.error.details.reason = "folder_renamed";
  }, /reason/u);
  refused((c) => {
    Object.assign(c.refused.error.details, { canContinueInNewChat: "yes" });
  }, /canContinueInNewChat/u);
  refused((c) => {
    c.refused.error.code = "operation_in_progress";
  }, /workspace_unavailable/u);
  refused((c) => {
    Reflect.deleteProperty(c.refused.error.details, "canContinueInNewChat");
  }, /reason and canContinueInNewChat/u);
  refused((c) => {
    c.response.chat.workspaceId = "workspace_fixture_03";
  }, /chosen workspace/u);
  refused((c) => {
    c.response.chat.forkedFrom.position = "before";
  }, /newest reply/u);
  refused((c) => {
    c.request.continueIn.workspaceId = "../workspace";
  }, /workspaceId is invalid/u);
  refused((c) => {
    Object.assign(c.request.continueIn, { path: "/Users/me" });
  }, /continueIn/u);
  // The new detail keys mean nothing on another error.
  const otherCode = structuredClone(raw);
  otherCode.continueInNewChat.refused.error.code = "invalid_request";
  assert.throws(() => protocol.parseAidenRemoteContractFixture(otherCode));

  const older = structuredClone(raw);
  older.contractRevision = 63;
  older.hostHealth.contractRevision = 63;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 64/u);
  Reflect.deleteProperty(older, "continueInNewChat");
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  assert.equal(protocol.parseAidenRemoteContractFixture(older).continueInNewChat, undefined);

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: object };
  const schema = (name: string) =>
    new Ajv2020({ strict: false, validateFormats: false }).compile({
      $ref: `#/components/schemas/${name}`,
      components: spec.components,
    });
  const envelope = schema("ErrorEnvelope"),
    forkRequest = schema("ChatForkRequest"),
    forkResult = schema("ChatForkResult");
  assert.equal(envelope(raw.continueInNewChat.refused), true, JSON.stringify(envelope.errors));
  assert.equal(envelope(raw.continueInNewChat.plainRefusal), true, JSON.stringify(envelope.errors));
  assert.equal(
    envelope({ error: { ...raw.continueInNewChat.refused.error, details: { reason: "moved" } } }),
    false,
  );
  assert.equal(
    forkRequest(raw.continueInNewChat.request),
    true,
    JSON.stringify(forkRequest.errors),
  );
  assert.equal(
    forkRequest({ messageId: "message_fixture_01", position: "after" }),
    true,
    "the message fork body still validates",
  );
  assert.equal(
    forkRequest({
      ...raw.continueInNewChat.request,
      messageId: "message_fixture_01",
      position: "after",
    }),
    false,
  );
  assert.equal(forkRequest({ continueIn: {} }), false);
  assert.equal(forkResult(raw.continueInNewChat.response), true, JSON.stringify(forkResult.errors));
});

test("revision 65 distinguishes gap recovery snapshots from provider resets and gates stream:snapshot-reasons", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION, 65);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  const parsedFixture = protocol.parseAidenRemoteContractFixture(raw);
  const section = parsedFixture.streamRecovery;
  assert.ok(section);
  assert.deepEqual(section, raw.streamRecovery);
  assert.equal(section.capability, "stream:snapshot-reasons");
  assert.deepEqual(
    protocol.parseAidenRemoteDeviceCapabilitiesUpdateRequest({
      accepts: ["stream:snapshot-reasons"],
    }).accepts,
    ["stream:snapshot-reasons"],
  );

  // Ordered sequence checks accept connection-local gap snapshots (and legacy reason-less snapshots)
  // jumping to earliest - 1, while still rejecting provider-reset gaps, non-snapshot gaps, and bad nextSequence.
  assert.doesNotThrow(() => protocol.assertOrderedAidenRemoteEvents(section.gapEvents));
  assert.doesNotThrow(() =>
    protocol.assertOrderedAidenRemoteEvents([
      section.legacyGapSnapshot,
      ...section.gapEvents.slice(1),
    ]),
  );
  assert.doesNotThrow(() => protocol.assertOrderedAidenRemoteEvents(section.resetEvents));

  assert.throws(
    () =>
      protocol.assertOrderedAidenRemoteEvents([
        {
          ...section.resetEvents[1],
          sequence: 5,
          payload: { ...section.resetEvents[1].payload, nextSequence: 6 },
        },
      ]),
    /expected sequence 1, received 5/u,
  );
  assert.throws(
    () =>
      protocol.assertOrderedAidenRemoteEvents([
        {
          ...section.gapEvents[0],
          payload: { ...section.gapEvents[0].payload, nextSequence: 4099 },
        },
      ]),
    /nextSequence must equal sequence \+ 1/u,
  );
  assert.throws(
    () => protocol.assertOrderedAidenRemoteEvents(section.gapEvents.slice(1)),
    /expected sequence 1, received 4098/u,
  );

  for (const invalidReason of ["", "other", null, 1, true]) {
    assert.throws(() =>
      protocol.parseAidenRemoteStreamEvent({
        ...section.gapEvents[0],
        payload: { ...section.gapEvents[0].payload, reason: invalidReason },
      }),
    );
  }
  assert.throws(() =>
    protocol.parseAidenRemoteStreamEvent({
      ...section.gapEvents[0],
      payload: { ...section.gapEvents[0].payload, extra: true },
    }),
  );

  const older = structuredClone(raw);
  older.contractRevision = 64;
  older.hostHealth.contractRevision = 64;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 65/u);
  Reflect.deleteProperty(older, "streamRecovery");
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  assert.equal(protocol.parseAidenRemoteContractFixture(older).streamRecovery, undefined);

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: object };
  const streamEvent = new Ajv2020({ strict: false, validateFormats: false }).compile({
    $ref: "#/components/schemas/StreamEvent",
    components: spec.components,
  });
  for (const event of [...section.gapEvents, section.legacyGapSnapshot, ...section.resetEvents]) {
    assert.equal(streamEvent(event), true, JSON.stringify(streamEvent.errors));
  }
  assert.equal(
    streamEvent({
      ...section.gapEvents[0],
      payload: { ...section.gapEvents[0].payload, reason: "unknown" },
    }),
    false,
  );
});

test("revision 66 host feed Bot rows carry a one-line preview and refuse anything else", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_BOT_FEED_PREVIEW_CONTRACT_REVISION, 66);
  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  const upsert = fixture.hostFeedEvents?.find((event) => event.type === "bot.upsert");
  assert.ok(upsert, "the fixture sends a Bot row");
  assert.equal(typeof upsert.payload.preview, "string");
  assert.equal(upsert.payload.needsYou, true);
  assert.equal(upsert.payload.summarized, true);

  const row = (raw.hostFeedEvents as { type: string; payload: Record<string, unknown> }[]).find(
    (event) => event.type === "bot.upsert",
  )!.payload;
  const parse = (change: Record<string, unknown>) => () =>
    protocol.parseAidenRemoteHostFeedBot({ ...row, ...change });
  assert.doesNotThrow(
    parse({ preview: "😀".repeat(140) }),
    "the limit counts characters, not UTF-16 units",
  );
  assert.throws(parse({ preview: "x".repeat(141) }));
  assert.throws(parse({ preview: "" }));
  assert.throws(parse({ preview: " leading space" }), /one trimmed plain line/u);
  assert.throws(parse({ preview: "two\nlines" }), /one trimmed plain line/u);
  assert.throws(parse({ preview: "hidden\u202Eoverride" }), /one trimmed plain line/u);
  assert.doesNotThrow(parse({ preview: "family 👨\u200D👩\u200D👧" }), "emoji joiners stay");
  assert.throws(parse({ needsYou: false }), /needsYou/u);
  assert.throws(parse({ failed: "yes" }), /failed/u);
  assert.throws(parse({ summarized: false }), /summarized/u);
  assert.throws(parse({ lastReplyAt: "yesterday" }));
  assert.throws(parse({ issueCount: 2 }), /issueCount/u);
  assert.throws(parse({ secret: "x" }), /unsupported field/u);

  // The OpenAPI contract describes the same row.
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: object };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const feedBot = ajv.compile({
    $ref: "#/components/schemas/HostFeedBot",
    components: spec.components,
  });
  assert.equal(feedBot(row), true, JSON.stringify(feedBot.errors));
  assert.equal(feedBot({ ...row, preview: "x".repeat(141) }), false);
  assert.equal(feedBot({ ...row, summarized: false }), false);
});

test("revision 67 session pages and queued withdraw receipts decode strictly and match the OpenAPI contract", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_BOT_SESSION_PAGES_CONTRACT_REVISION, 67);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const entries = (raw.botSession.entries as unknown[]).slice(0, 2);
  const page = {
    botId: raw.botSession.botId,
    epoch: raw.botSession.epoch,
    entries,
    hasOlder: true,
  };
  assert.deepEqual(protocol.parseAidenRemoteBotSessionEntriesPage(page), page);
  assert.throws(
    () => protocol.parseAidenRemoteBotSessionEntriesPage({ ...page, seq: 3 }),
    /unsupported field/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteBotSessionEntriesPage({
        ...page,
        entries: [entries[0], entries[0]],
      }),
    /unique/u,
  );
  assert.throws(() =>
    protocol.parseAidenRemoteBotSessionEntriesPage({ ...page, hasOlder: undefined }),
  );
  const receipt = { submissionId: "42", outcome: "started" };
  assert.deepEqual(protocol.parseAidenRemoteBotQueuedWithdrawReceipt(receipt), receipt);
  assert.throws(() =>
    protocol.parseAidenRemoteBotQueuedWithdrawReceipt({ ...receipt, outcome: "cancelled" }),
  );
  assert.throws(() =>
    protocol.parseAidenRemoteBotQueuedWithdrawReceipt({ ...receipt, submissionId: "a/b" }),
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as typeof openApiSchema;
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const pageSchema = ajv.compile({
    $ref: "#/components/schemas/BotSessionEntriesPage",
    components: spec.components,
  });
  assert.equal(pageSchema(page), true, JSON.stringify(pageSchema.errors));
  assert.equal(pageSchema({ ...page, seq: 3 }), false);
  const receiptSchema = ajv.compile({
    $ref: "#/components/schemas/BotQueuedWithdrawReceipt",
    components: spec.components,
  });
  assert.equal(receiptSchema(receipt), true);
  assert.equal(receiptSchema({ ...receipt, outcome: "cancelled" }), false);
  assert.equal(spec.paths["/bots/{botId}/session/entries"].get.operationId, "getBotSessionEntries");
  assert.equal(
    spec.paths["/bots/{botId}/queued/{submissionId}/withdraw"].post.operationId,
    "withdrawBotQueuedMessage",
  );
});

test("revision 70 carries the Agent Slider on /models and the chat's own level, and gates chat:agent-slider", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_AGENT_SLIDER_CONTRACT_REVISION, 70);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  const section = protocol.parseAidenRemoteContractFixture(raw).agentSlider;
  assert.ok(section);
  assert.equal(section.capability, "chat:agent-slider");
  assert.deepEqual(section.models.agentSlider, raw.agentSlider.models.agentSlider);
  assert.equal(section.chat.thinkingLevel, "high");
  assert.deepEqual(
    protocol.parseAidenRemoteDeviceCapabilitiesUpdateRequest({ accepts: ["chat:agent-slider"] })
      .accepts,
    ["chat:agent-slider"],
  );

  const slider = raw.agentSlider.models.agentSlider;
  const stop = (index: number, patch: Record<string, unknown>) => ({
    ...slider,
    stops: slider.stops.map((entry: Record<string, unknown>, at: number) =>
      at === index ? { ...entry, ...patch } : entry,
    ),
  });
  const without = (index: number, key: string) => ({
    ...slider,
    stops: slider.stops.map((entry: Record<string, unknown>, at: number) => {
      if (at !== index) return entry;
      const { [key]: _dropped, ...rest } = entry;
      return rest;
    }),
  });
  const refused: [string, unknown][] = [
    ["two stops", { ...slider, stops: slider.stops.slice(0, 2) }],
    [
      "eight stops",
      {
        ...slider,
        stops: [...slider.stops, ...slider.stops.slice(0, 3)].map((entry: object, at: number) => ({
          ...entry,
          id: `stop_${at}`,
        })),
      },
    ],
    ["repeated id", stop(1, { id: slider.stops[0].id })],
    ["home outside the stops", { ...slider, homeStopId: "stop_ffffffff" }],
    ["provider without model", without(1, "modelId")],
    ["level without model", stop(5, { thinkingLevel: "low" })],
    ["model on an unassigned stop", stop(1, { availability: "unassigned" })],
    ["ready without a model", stop(5, { availability: "ready" })],
    [
      "ids on an unavailable stop",
      stop(3, { providerId: "provider_fixture_other", modelId: "model_fixture_other" }),
    ],
    ["level on an unavailable stop", stop(3, { thinkingLevel: "max" })],
    ["ids on a computer-only stop", stop(4, { providerId: "antigravity", modelId: "agent" })],
    ["labels on a computer-only stop", stop(4, { providerLabel: "Agent Provider" })],
    ["provider label on an unassigned stop", stop(5, { providerLabel: "Fixture Provider" })],
    ["model label on a model-missing stop", stop(3, { availability: "model-missing" })],
    [
      "provider label on a provider-missing stop",
      {
        ...slider,
        stops: slider.stops.map((entry: Record<string, unknown>, at: number) =>
          at === 3
            ? {
                id: entry.id,
                label: entry.label,
                providerLabel: "Other Provider",
                availability: "provider-missing",
              }
            : entry,
        ),
      },
    ],
    ["provider label over 256 characters", stop(0, { providerLabel: "x".repeat(257) })],
    ["empty model label", stop(0, { modelLabel: "" })],
    ["unknown availability", stop(0, { availability: "busy" })],
    ["unknown level", stop(1, { thinkingLevel: "extreme" })],
    ["extra stop field", stop(0, { price: 1 })],
    ["control character label", stop(0, { label: "Fast\u0007" })],
    ["label over 24 characters", stop(0, { label: "x".repeat(25) })],
    ["padded label", stop(0, { label: " Instant" })],
  ];
  for (const [name, value] of refused) {
    assert.throws(() => protocol.parseAidenRemoteAgentSlider(value), Error, name);
  }

  // The turn sends exactly a ready stop's selection, and the chat keeps that selection.
  const withSection = (patch: Record<string, unknown>) => ({
    ...raw,
    agentSlider: { ...raw.agentSlider, ...patch },
  });
  assert.throws(
    () =>
      protocol.parseAidenRemoteContractFixture(
        withSection({ turnRequest: { ...raw.agentSlider.turnRequest, thinkingLevel: "low" } }),
      ),
    /exactly a ready stop/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteContractFixture(
        withSection({
          turnRequest: {
            text: "x",
            providerId: "provider_fixture_other",
            modelId: "model_fixture_other",
            saveSelection: true,
          },
        }),
      ),
    /exactly a ready stop/u,
  );
  const { saveSelection: _save, ...unsaved } = raw.agentSlider.turnRequest;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(withSection({ turnRequest: unsaved })),
    /saveSelection/u,
  );
  // Unavailable stops name what to fix in words only; a computer-only stop names nothing.
  const parsedStops = section.models.agentSlider.stops;
  assert.deepEqual(
    parsedStops.find((entry) => entry.availability === "not-signed-in"),
    {
      id: "stop_3d4e5f6a",
      label: "Elsewhere",
      providerLabel: "Other Provider",
      modelLabel: "Other Model",
      availability: "not-signed-in",
    },
  );
  assert.deepEqual(
    parsedStops.find((entry) => entry.availability === "computer-only"),
    {
      id: "stop_5f6a7b8c",
      label: "Agent",
      availability: "computer-only",
    },
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteContractFixture(
        withSection({ chat: { ...raw.agentSlider.chat, thinkingLevel: "medium" } }),
      ),
    /sent stop's selection/u,
  );

  // A chat's level rides only with its model, never on a Bot chat.
  const chat = raw.agentSlider.chat;
  const { providerId: _p, modelId: _m, ...modelless } = chat;
  assert.throws(
    () => protocol.parseAidenRemoteChatProjection(modelless),
    /thinkingLevel needs a model/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteChatProjection({ ...chat, botId: "bot_fixture_01" }),
    /regular-chat-only/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteChatProjection({ ...chat, thinkingLevel: "turbo" }),
    /thinkingLevel is invalid/u,
  );
  const { thinkingLevel: _level, ...legacyChat } = chat;
  assert.equal(protocol.parseAidenRemoteChatProjection(legacyChat).thinkingLevel, undefined);

  const older = structuredClone(raw);
  older.contractRevision = 69;
  older.hostHealth.contractRevision = 69;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 70/u);
  Reflect.deleteProperty(older, "agentSlider");
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  assert.equal(protocol.parseAidenRemoteContractFixture(older).agentSlider, undefined);

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as typeof openApiSchema;
  const ajv = new Ajv2020({ strict: false, validateFormats: false });
  const models = ajv.compile({
    ...spec.paths["/models"].get.responses["200"].content["application/json"].schema,
    components: spec.components,
  });
  assert.equal(models(raw.agentSlider.models), true, JSON.stringify(models.errors));
  const { agentSlider: _slider, ...legacyModels } = raw.agentSlider.models;
  assert.equal(models(legacyModels), true, "a host without a slider still validates");
  assert.equal(
    models({ ...raw.agentSlider.models, agentSlider: stop(0, { availability: "busy" }) }),
    false,
  );
  assert.equal(models({ ...raw.agentSlider.models, agentSlider: without(1, "modelId") }), false);
  assert.equal(
    models({
      ...raw.agentSlider.models,
      agentSlider: stop(4, { providerId: "antigravity", modelId: "agent" }),
    }),
    false,
    "ids only on ready stops",
  );
  assert.equal(
    models({
      ...raw.agentSlider.models,
      defaults: { ...raw.agentSlider.models.defaults, thinkingLevel: "turbo" },
    }),
    false,
  );
  const chatSchema = ajv.compile({
    $ref: "#/components/schemas/Chat",
    components: spec.components,
  });
  assert.equal(chatSchema(chat), true, JSON.stringify(chatSchema.errors));
  assert.equal(chatSchema(modelless), false, "a level without a model is refused");
  assert.equal(
    chatSchema({ ...chat, botId: "bot_fixture_01" }),
    false,
    "a Bot chat carries no level",
  );
  assert.equal(
    chatSchema({ ...legacyChat, botId: "bot_fixture_01" }),
    true,
    JSON.stringify(chatSchema.errors),
  );
  const windowSchema = ajv.compile({
    $ref: "#/components/schemas/ChatMessagesWindow",
    components: spec.components,
  });
  const {
    id: chatId,
    messages: windowMessages,
    workspaceId,
    title,
    providerId,
    modelId,
    thinkingLevel,
    createdAt,
    updatedAt,
    revision,
  } = chat;
  const window = {
    chatId,
    revision,
    messages: windowMessages,
    hasOlder: false,
    workspaceId,
    title,
    providerId,
    modelId,
    thinkingLevel,
    createdAt,
    updatedAt,
  };
  assert.equal(windowSchema(window), true, JSON.stringify(windowSchema.errors));
  assert.equal(
    windowSchema({ ...window, botId: "bot_fixture_01" }),
    false,
    "a Bot chat's window carries no level",
  );
  const { thinkingLevel: _windowLevel, ...levellessWindow } = window;
  assert.equal(
    windowSchema({ ...levellessWindow, botId: "bot_fixture_01" }),
    true,
    JSON.stringify(windowSchema.errors),
  );
  const turnSchema = ajv.compile({
    $ref: "#/components/schemas/TurnStartRequest",
    components: spec.components,
  });
  assert.equal(turnSchema(raw.agentSlider.turnRequest), true, JSON.stringify(turnSchema.errors));
  assert.equal(turnSchema({ ...raw.agentSlider.turnRequest, saveSelection: "yes" }), false);
});

test("revision 71 adds host, Bot recency and memory text, keep-awake, spend by Bot and workspace artifacts, strictly", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const revision = protocol.AIDEN_REMOTE_PHONE_DIRECTION_CONTRACT_REVISION;
  assert.equal(revision, 71);
  assert.ok(
    protocol.AIDEN_REMOTE_CONTRACT_REVISION > revision,
    "Live voice (72) follows the phone direction batch",
  );
  const parsed = protocol.parseAidenRemoteContractFixture(raw);
  assert.deepEqual(parsed.server.host, { platform: "darwin", kind: "desktop" });
  const section = parsed.phoneDirection;
  assert.ok(section);
  assert.equal(section.botSummary.lastTurnEnd, "failed");
  assert.equal(section.memoryUpdate.text, raw.phoneDirection.memoryUpdate.text);
  assert.equal(
    section.botSpending.bots.find((row) => row.botId === "bot_fixture_02")?.limitUsd,
    null,
    "a Bot with no limit still lists its spend",
  );
  assert.deepEqual(
    protocol.parseAidenRemoteDeviceCapabilitiesUpdateRequest({
      accepts: ["bot:last-active", "bot:memory-text"],
    }).accepts,
    ["bot:last-active", "bot:memory-text"],
  );
  for (const capability of ["bot:last-active", "bot:memory-text"]) {
    assert.ok(
      (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(capability),
      capability,
    );
  }

  // The host names only the operating systems a phone can act on; anything else is "other".
  assert.deepEqual(protocol.aidenRemoteServerHost("win32", "server"), {
    platform: "other",
    kind: "server",
  });
  assert.throws(
    () => protocol.parseAidenRemoteServerHost({ platform: "windows", kind: "desktop" }),
    /platform/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteServerHost({ platform: "linux", kind: "desktop", arch: "arm64" }),
    Error,
  );

  const bot = raw.phoneDirection.botSummary;
  assert.throws(
    () => protocol.parseAidenRemoteBotSummary({ ...bot, lastActiveAt: 1_700_000_000_000 }),
    /lastActiveAt/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteBotSummary({ ...bot, lastTurnEnd: "completed" }),
    /lastTurnEnd/u,
  );
  const memory = raw.phoneDirection.memoryUpdate;
  assert.throws(
    () =>
      protocol.parseAidenRemoteBotSessionEntry({
        ...memory,
        text: "x".repeat(protocol.AIDEN_REMOTE_BOT_MEMORY_TEXT_MAX_CHARS + 1),
      }),
    /text/u,
  );
  assert.throws(() => protocol.parseAidenRemoteBotSessionEntry({ ...memory, text: "" }), /text/u);
  const { text: _text, ...legacyMemory } = memory;
  assert.equal(
    (protocol.parseAidenRemoteBotSessionEntry(legacyMemory) as { text?: string }).text,
    undefined,
  );

  const awake = raw.phoneDirection.keepAwakeUnsupported;
  assert.throws(
    () => protocol.parseAidenRemoteKeepAwakeStatus({ ...awake, enabled: true }),
    /unsupported/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteKeepAwakeStatus({ ...awake, active: false }),
    /supported host/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteKeepAwakeStatus({ ...raw.phoneDirection.keepAwake, holding: true }),
    Error,
  );

  const spending = raw.phoneDirection.botSpending;
  const row = spending.bots[0];
  const withRow = (patch: Record<string, unknown>) => ({
    ...spending,
    bots: [{ ...row, ...patch }],
  });
  assert.throws(
    () => protocol.parseAidenRemoteBotSpendingList(withRow({ spentUsd: 0 })),
    /no spend/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteBotSpendingList(withRow({ spentUsd: -1 })),
    /spentUsd/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteBotSpendingList(withRow({ periodEnd: row.periodStart })),
    /end after/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteBotSpendingList({ ...spending, bots: [row, row] }),
    /twice/u,
  );
  const { limitUsd: _limit, ...limitless } = row;
  assert.throws(
    () => protocol.parseAidenRemoteBotSpendingList({ ...spending, bots: [limitless] }),
    /limitUsd/u,
  );
  assert.deepEqual(protocol.parseAidenRemoteBotSpendingList({ bots: [] }), { bots: [] });

  const artifacts = raw.phoneDirection.workspaceArtifacts;
  const artifact = artifacts.artifacts[0];
  assert.throws(
    () =>
      protocol.parseAidenRemoteWorkspaceArtifactList({
        artifacts: [{ ...artifact, path: "/Users/someone/page.json" }],
      }),
    Error,
    "never a path",
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteWorkspaceArtifactList({
        artifacts: [{ ...artifact, id: "../page" }],
      }),
    /id/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteWorkspaceArtifactList({ ...artifacts, truncated: false }),
    /truncated/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteWorkspaceArtifactList({ artifacts: [artifact, artifact] }),
    /twice/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteWorkspaceArtifactList({
        artifacts: Array.from(
          { length: protocol.AIDEN_REMOTE_WORKSPACE_ARTIFACT_LIST_MAX + 1 },
          (_, at) => ({ ...artifact, id: `page_${at}` }),
        ),
      }),
    /at most/u,
  );

  // A host from this revision on names itself; older fixtures carry none of it.
  const hostless = structuredClone(raw);
  Reflect.deleteProperty(hostless.server, "host");
  assert.throws(() => protocol.parseAidenRemoteContractFixture(hostless), /name its host/u);
  const older = structuredClone(raw);
  older.contractRevision = revision - 1;
  older.hostHealth.contractRevision = revision - 1;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(older),
    new RegExp(`require contract revision ${revision}\\b`, "u"),
  );
  Reflect.deleteProperty(older, "phoneDirection");
  Reflect.deleteProperty(older, "liveVoice");
  Reflect.deleteProperty(older, "agentWorktrees");
  Reflect.deleteProperty(older, "agentBackground");
  Reflect.deleteProperty(older, "agentControl");
  Reflect.deleteProperty(older, "agentQuestions");
  Reflect.deleteProperty(older, "agentAcceptance");
  Reflect.deleteProperty(older, "agentCustom");
  Reflect.deleteProperty(older, "agentUsage");
  Reflect.deleteProperty(older, "agentWatchdog");
  Reflect.deleteProperty(older, "agentWorkflows");
  Reflect.deleteProperty(older, "agentWorkflowResume");
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  Reflect.deleteProperty(older.server, "host");
  assert.equal(protocol.parseAidenRemoteContractFixture(older).phoneDirection, undefined);

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as typeof openApiSchema;
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const schema = (name: string) =>
    ajv.compile({ $ref: `#/components/schemas/${name}`, components: spec.components });
  const server = schema("Server");
  assert.equal(server(raw.server), true, JSON.stringify(server.errors));
  assert.equal(server({ ...raw.server, host: { platform: "darwin", kind: "phone" } }), false);
  const summary = schema("BotSummary");
  assert.equal(summary(bot), true, JSON.stringify(summary.errors));
  assert.equal(summary({ ...bot, lastTurnEnd: "completed" }), false);
  const keepAwake = schema("KeepAwakeStatus");
  assert.equal(keepAwake(raw.phoneDirection.keepAwake), true, JSON.stringify(keepAwake.errors));
  assert.equal(keepAwake(awake), true, JSON.stringify(keepAwake.errors));
  assert.equal(keepAwake({ ...awake, enabled: true }), false, "never on where unsupported");
  assert.equal(keepAwake({ ...awake, active: false }), false);
  const update = schema("KeepAwakeUpdate");
  assert.equal(update(raw.phoneDirection.keepAwakeUpdate), true, JSON.stringify(update.errors));
  assert.equal(update({ enabled: true }), false, "the switch is confirmed in the foreground");
  const spend = schema("BotSpendingList");
  assert.equal(spend(spending), true, JSON.stringify(spend.errors));
  assert.equal(spend(withRow({ spentUsd: 0 })), false);
  const list = schema("WorkspaceArtifactList");
  assert.equal(list(artifacts), true, JSON.stringify(list.errors));
  assert.equal(list({ artifacts: [{ ...artifact, path: "/tmp/page" }] }), false);
  assert.equal(spec.paths["/usage"].get.parameters[0].schema.enum.includes("month"), true);
  const document = spec.paths["/workspaces/{workspaceId}/artifacts/{artifactId}/document"].get;
  assert.deepEqual(Object.keys(document.responses["200"].content), ["text/html"]);
});

test("revision 72 carries Live voice for phones behind the negotiable live:voice opt-in", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_LIVE_VOICE_CONTRACT_REVISION, 72);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes("live:voice"),
  );
  assert.deepEqual(
    protocol.parseAidenRemoteDeviceCapabilitiesUpdateRequest({ accepts: ["live:voice"] }).accepts,
    ["live:voice"],
  );
  const section = protocol.parseAidenRemoteContractFixture(raw).liveVoice;
  assert.ok(section);
  assert.equal(section.status.available, true);
  assert.equal(section.statusUnavailable.available, false);
  assert.equal(section.start.input.maxBytesPerPost % 1_280, 0);

  const broken = (patch: (copy: RawContractFixture["liveVoice"]) => void) => {
    const copy = structuredClone(raw);
    patch(copy.liveVoice);
    return () => protocol.parseAidenRemoteContractFixture(copy);
  };
  assert.throws(
    broken((live) => {
      live.start.input.sampleRate = 48_000;
    }),
    /16000 Hz/u,
  );
  assert.throws(
    broken((live) => {
      Object.assign(live.start, { model: "chosen-by-phone" });
    }),
    /unknown field/u,
  );
  assert.throws(
    broken((live) => {
      Object.assign(live.events[3]!, { data: "not base64!" });
    }),
    /base64/u,
  );
  assert.throws(
    broken((live) => {
      Object.assign(live.events[1]!, { role: "system" });
    }),
    /role/u,
  );
  assert.throws(
    broken((live) => {
      Object.assign(live.events[live.events.length - 1]!, { reason: "crashed" });
    }),
    /reason/u,
  );
  assert.throws(
    broken((live) => {
      live.statusUnavailable.reason = "quota";
    }),
    /reason/u,
  );
  const older = structuredClone(raw);
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  older.contractRevision = 71;
  older.hostHealth.contractRevision = 71;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 72/u);

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as { components: object };
  const ajv = new Ajv2020({ strict: false, validateFormats: false });
  const schema = (name: string) =>
    ajv.compile({ $ref: `#/components/schemas/${name}`, components: spec.components });
  const status = schema("LiveVoiceStatus");
  assert.equal(status(raw.liveVoice.status), true, JSON.stringify(status.errors));
  assert.equal(status(raw.liveVoice.statusUnavailable), true, JSON.stringify(status.errors));
  assert.equal(status({ available: true }), false);
  const session = schema("LiveVoiceSession");
  assert.equal(session(raw.liveVoice.start), true, JSON.stringify(session.errors));
  assert.equal(
    session({ ...raw.liveVoice.start, apiKey: "x" }),
    false,
    "a session never carries a credential",
  );
  const event = schema("LiveVoiceEvent");
  for (const frame of raw.liveVoice.events)
    assert.equal(event(frame), true, JSON.stringify(event.errors));
  assert.equal(event({ type: "caption", line: 0, role: "user", text: "hi", final: false }), false);
  assert.equal(
    schema("LiveVoiceStartRequest")({ voice: "x" }),
    false,
    "the phone cannot pick a voice",
  );
  const update = schema("DeviceCapabilitiesUpdateRequest");
  assert.equal(update({ accepts: ["live:voice"] }), true, JSON.stringify(update.errors));
});

test("revision 68 Bot summaries carry needsYou only as true, and the opt-in is negotiable", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_BOT_NEEDS_YOU_CONTRACT_REVISION, 68);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes("bot:needs-you"),
  );
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const bot = raw.botList.bots[0] as Record<string, unknown>;
  assert.equal(
    protocol.parseAidenRemoteBotSummary(bot).needsYou,
    undefined,
    "absent unless the host says so",
  );
  assert.equal(protocol.parseAidenRemoteBotSummary({ ...bot, needsYou: true }).needsYou, true);
  assert.throws(
    () => protocol.parseAidenRemoteBotSummary({ ...bot, needsYou: false }),
    /needsYou/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteBotSummary({ ...bot, needsYou: "yes" }),
    /needsYou/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: Record<string, unknown> };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const summary = ajv.compile({
    $ref: "#/components/schemas/BotSummary",
    components: spec.components,
  });
  assert.equal(summary({ ...bot, needsYou: true }), true, JSON.stringify(summary.errors));
  assert.equal(summary({ ...bot, needsYou: false }), false);
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["bot:needs-you"] }), true, JSON.stringify(update.errors));
});

test("revision 73 agents:worktrees decodes shared fixture, validates OpenAPI, and rejects unsafe fields", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_AGENT_WORKTREES_CONTRACT_REVISION, 73);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes("agents:worktrees"),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:worktrees",
    ),
  );

  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentWorktrees?.capability, "agents:worktrees");
  const roster = fixture.agentWorktrees!.agentRoster;
  assert.equal(roster.availability, "ready");
  assert.equal(roster.agents[0]?.worktree?.branch, "aiden/subagent-wt-01");
  assert.equal(roster.agents[0]?.worktree?.disposition, "retained_dirty");
  assert.deepEqual(roster.agents[0]?.worktree?.changedFiles, ["src/alpha.ts", "src/beta.ts"]);

  const baseWorktree = raw.agentWorktrees.agentRoster.agents[0].worktree as Record<string, unknown>;
  assert.throws(
    () => protocol.parseAidenRemoteChatAgentWorktree({ ...baseWorktree, branch: "-bad" }),
    /branch/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteChatAgentWorktree({ ...baseWorktree, branch: "a..b" }),
    /branch/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteChatAgentWorktree({
        ...baseWorktree,
        changedFiles: ["/etc/passwd"],
      }),
    /relative/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteChatAgentWorktree({
        ...baseWorktree,
        changedFiles: ["../secret.txt"],
      }),
    /relative/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteChatAgentWorktree({
        ...baseWorktree,
        changedFiles: ["C:\\temp\\a.ts"],
      }),
    /relative/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteChatAgentWorktree({ ...baseWorktree, worktreePath: "/tmp/wt" }),
    /unsupported field/iu,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteChatAgentWorktree({
        ...baseWorktree,
        changedFileCount: 5,
        truncated: false,
      }),
    /truncated/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: Record<string, unknown> };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(
    rosterSchema(raw.agentWorktrees.agentRoster),
    true,
    JSON.stringify(rosterSchema.errors),
  );
  assert.equal(rosterSchema(raw.agentRoster), true, JSON.stringify(rosterSchema.errors));
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:worktrees"] }), true, JSON.stringify(update.errors));
});

test("revision 73 agents:background-v1 decodes shared fixture, validates OpenAPI, and rejects invalid execution", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_AGENT_BACKGROUND_CONTRACT_REVISION, 73);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes(
      "agents:background-v1",
    ),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:background-v1",
    ),
  );

  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentBackground?.capability, "agents:background-v1");
  const roster = fixture.agentBackground!.agentRoster;
  assert.equal(roster.availability, "ready");
  assert.equal(roster.agents[0]?.execution, "background");
  assert.equal(roster.agents[0]?.state, "running");

  const mutated = structuredClone(raw.agentBackground.agentRoster);
  mutated.agents[0].execution = "detached";
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(mutated), /execution/u);

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: Record<string, unknown> };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(
    rosterSchema(raw.agentBackground.agentRoster),
    true,
    JSON.stringify(rosterSchema.errors),
  );
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:background-v1"] }), true, JSON.stringify(update.errors));
});

test("revision 73 agents:control-v1 decodes shared fixture, validates OpenAPI, and enforces strict request guards", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_AGENT_CONTROL_CONTRACT_REVISION, 73);
  assert.ok(protocol.AIDEN_REMOTE_CONTRACT_REVISION >= 73);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes("agents:control-v1"),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:control-v1",
    ),
  );

  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentControl?.capability, "agents:control-v1");
  assert.equal(
    fixture.agentControl?.steerRequest.instruction,
    "Focus on the migration tests first.",
  );
  assert.equal(fixture.agentControl?.discardWorktreeRequest.confirmed, true);

  assert.throws(
    () => protocol.parseAidenRemoteAgentSteerRequest({ instruction: "" }),
    /instruction/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteAgentSteerRequest({ instruction: "ok", extra: 1 }),
    /unsupported field/iu,
  );
  assert.throws(
    () => protocol.parseAidenRemoteAgentSteerRequest({ instruction: "ok", runId: "priv" }),
    /forbidden|unsupported/iu,
  );
  assert.throws(
    () => protocol.parseAidenRemoteAgentDiscardWorktreeRequest({ confirmed: false }),
    /confirmed: true/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteAgentDiscardWorktreeRequest({ confirmed: true, extra: 1 }),
    /unsupported field/iu,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as {
    components: Record<string, unknown>;
    paths: Record<string, unknown>;
  };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:control-v1"] }), true, JSON.stringify(update.errors));
  assert.ok(spec.paths["/chats/{chatId}/agents/{agentId}/steer"]);
  assert.ok(spec.paths["/chats/{chatId}/agents/{agentId}/retry"]);
  assert.ok(spec.paths["/chats/{chatId}/agents/{agentId}/detach"]);
  assert.ok(spec.paths["/chats/{chatId}/agents/{agentId}/discard-worktree"]);
});

test("revision 73 agents:questions-v1 decodes shared fixture, validates OpenAPI, and enforces strict request & pendingQuestion guards", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_AGENT_QUESTIONS_CONTRACT_REVISION, 73);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes(
      "agents:questions-v1",
    ),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:questions-v1",
    ),
  );

  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentQuestions?.capability, "agents:questions-v1");
  assert.equal(fixture.agentQuestions?.answerRequest.reply, "Use the staging migration path.");
  assert.equal(
    fixture.agentQuestions?.agentRoster.agents[0]?.pendingQuestion?.questionId,
    "question_fixture_01",
  );

  // Strict answer request guards (blank, bidi-only, extra keys, forbidden wire keys).
  assert.throws(() => protocol.parseAidenRemoteAgentQuestionAnswerRequest({ reply: "" }), /reply/u);
  assert.throws(
    () => protocol.parseAidenRemoteAgentQuestionAnswerRequest({ reply: "\u202e\u200b" }),
    /reply/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteAgentQuestionAnswerRequest({ reply: "ok", extra: 1 }),
    /unsupported field/iu,
  );
  assert.throws(
    () => protocol.parseAidenRemoteAgentQuestionAnswerRequest({ reply: "ok", runId: "priv" }),
    /forbidden|unsupported/iu,
  );

  // Terminal agent cannot carry pendingQuestion.
  const badRoster = structuredClone(raw.agentQuestions.agentRoster);
  badRoster.agents[0].state = "completed";
  Object.assign(badRoster.agents[0], { finishedAt: "2026-11-30T12:04:00.000Z" });
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(badRoster), /pendingQuestion/u);

  // Revision-<=72 fixture rejects agentQuestions section.
  const rev72 = structuredClone(raw);
  Reflect.deleteProperty(rev72, "agentWorktrees");
  Reflect.deleteProperty(rev72, "agentBackground");
  Reflect.deleteProperty(rev72, "agentControl");
  Reflect.deleteProperty(rev72, "agentAcceptance");
  Reflect.deleteProperty(rev72, "agentCustom");
  Reflect.deleteProperty(rev72, "agentUsage");
  Reflect.deleteProperty(rev72, "agentWatchdog");
  Reflect.deleteProperty(rev72, "agentWorkflows");
  Reflect.deleteProperty(rev72, "agentWorkflowResume");
  rev72.contractRevision = 72;
  rev72.hostHealth.contractRevision = 72;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(rev72),
    /Agent questions fixtures require contract revision 73/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as {
    components: Record<string, unknown>;
    paths: Record<string, unknown>;
  };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(
    rosterSchema(raw.agentQuestions.agentRoster),
    true,
    JSON.stringify(rosterSchema.errors),
  );
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:questions-v1"] }), true, JSON.stringify(update.errors));
  assert.ok(spec.paths["/chats/{chatId}/agents/{agentId}/questions/{questionId}/answer"]);
});

test("revision 73 agents:acceptance-v1 decodes shared fixture, validates OpenAPI, and enforces closed-enum acceptanceStatus and verifying milestone", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_AGENT_ACCEPTANCE_CONTRACT_REVISION, 73);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes(
      "agents:acceptance-v1",
    ),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:acceptance-v1",
    ),
  );

  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentAcceptance?.capability, "agents:acceptance-v1");
  assert.equal(fixture.agentAcceptance?.agentRoster.agents[0]?.acceptanceStatus, "accepted");
  assert.deepEqual(fixture.agentAcceptance?.agentRoster.agents[0]?.milestones, [
    "reading",
    "verifying",
  ]);

  // Unknown acceptanceStatus is rejected.
  const badRoster = structuredClone(raw.agentAcceptance.agentRoster);
  badRoster.agents[0].acceptanceStatus = "custom_status";
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(badRoster), /acceptanceStatus/u);

  // Revision-<=72 fixture rejects agentAcceptance section.
  const rev72 = structuredClone(raw);
  Reflect.deleteProperty(rev72, "agentWorktrees");
  Reflect.deleteProperty(rev72, "agentBackground");
  Reflect.deleteProperty(rev72, "agentControl");
  Reflect.deleteProperty(rev72, "agentQuestions");
  Reflect.deleteProperty(rev72, "agentCustom");
  Reflect.deleteProperty(rev72, "agentUsage");
  Reflect.deleteProperty(rev72, "agentWatchdog");
  Reflect.deleteProperty(rev72, "agentWorkflows");
  Reflect.deleteProperty(rev72, "agentWorkflowResume");
  rev72.contractRevision = 72;
  rev72.hostHealth.contractRevision = 72;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(rev72),
    /Agent acceptance fixtures require contract revision 73/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: Record<string, unknown> };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(
    rosterSchema(raw.agentAcceptance.agentRoster),
    true,
    JSON.stringify(rosterSchema.errors),
  );
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:acceptance-v1"] }), true, JSON.stringify(update.errors));
});

test("revision 73 agents:custom-v1 decodes shared fixture, validates OpenAPI, and enforces safe agentName slug", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_AGENT_CUSTOM_CONTRACT_REVISION, 73);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes("agents:custom-v1"),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:custom-v1",
    ),
  );

  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentCustom?.capability, "agents:custom-v1");
  assert.equal(fixture.agentCustom?.agentRoster.agents[0]?.agentName, "security-auditor");

  // Host path or unsafe characters in agentName are rejected.
  const badRoster = structuredClone(raw.agentCustom.agentRoster);
  badRoster.agents[0].agentName = "/Users/alice/.aiden/agents/evil.md";
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(badRoster), /agentName/u);

  // Revision-<=72 fixture rejects agentCustom section.
  const rev72 = structuredClone(raw);
  Reflect.deleteProperty(rev72, "agentWorktrees");
  Reflect.deleteProperty(rev72, "agentBackground");
  Reflect.deleteProperty(rev72, "agentControl");
  Reflect.deleteProperty(rev72, "agentQuestions");
  Reflect.deleteProperty(rev72, "agentAcceptance");
  Reflect.deleteProperty(rev72, "agentUsage");
  Reflect.deleteProperty(rev72, "agentWatchdog");
  Reflect.deleteProperty(rev72, "agentWorkflows");
  Reflect.deleteProperty(rev72, "agentWorkflowResume");
  rev72.contractRevision = 72;
  rev72.hostHealth.contractRevision = 72;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(rev72),
    /Agent custom fixtures require contract revision 73/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: Record<string, unknown> };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(
    rosterSchema(raw.agentCustom.agentRoster),
    true,
    JSON.stringify(rosterSchema.errors),
  );
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:custom-v1"] }), true, JSON.stringify(update.errors));
});

test("revision 73 agents:usage-v1 decodes shared fixture, validates OpenAPI, and enforces strict numeric usage & forbidden wire keys", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_AGENT_USAGE_CONTRACT_REVISION, 73);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes("agents:usage-v1"),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:usage-v1",
    ),
  );
  assert.ok(protocol.AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has("modelResponseAliases"));
  assert.ok(protocol.AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has("modelScope"));

  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentUsage?.capability, "agents:usage-v1");
  const agent = fixture.agentUsage?.agentRoster.agents[0];
  assert.equal(agent?.modelLabel, "Claude Sonnet 4.6");
  assert.equal(agent?.effort, "high");
  assert.deepEqual(agent?.usage, {
    inputTokens: 4200,
    outputTokens: 1200,
    cacheReadTokens: 8400,
    cacheWriteTokens: 400,
    turns: 3,
    estimatedCostUsd: 0.0215,
  });

  // Malformed usage (negative cost or extra key) and unsafe modelLabel are rejected.
  const badCostRoster = structuredClone(raw.agentUsage.agentRoster);
  badCostRoster.agents[0].usage.estimatedCostUsd = -0.5;
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(badCostRoster), /usage/u);

  const extraKeyRoster = structuredClone(raw.agentUsage.agentRoster);
  Object.assign(extraKeyRoster.agents[0].usage, { extra: 1 });
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(extraKeyRoster), /usage/u);

  const badLabelRoster = structuredClone(raw.agentUsage.agentRoster);
  badLabelRoster.agents[0].modelLabel = "Claude\nInjected";
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(badLabelRoster), /modelLabel/u);

  // Revision-<=72 fixture rejects agentUsage section.
  const rev72 = structuredClone(raw);
  Reflect.deleteProperty(rev72, "agentWorktrees");
  Reflect.deleteProperty(rev72, "agentBackground");
  Reflect.deleteProperty(rev72, "agentControl");
  Reflect.deleteProperty(rev72, "agentQuestions");
  Reflect.deleteProperty(rev72, "agentAcceptance");
  Reflect.deleteProperty(rev72, "agentCustom");
  Reflect.deleteProperty(rev72, "agentWatchdog");
  Reflect.deleteProperty(rev72, "agentWorkflows");
  Reflect.deleteProperty(rev72, "agentWorkflowResume");
  rev72.contractRevision = 72;
  rev72.hostHealth.contractRevision = 72;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(rev72),
    /Agent usage fixtures require contract revision 73/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: Record<string, unknown> };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(rosterSchema(raw.agentUsage.agentRoster), true, JSON.stringify(rosterSchema.errors));
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:usage-v1"] }), true, JSON.stringify(update.errors));
});

test("revision 73 agents:watchdog-v1 decodes shared fixture, validates OpenAPI, and enforces closed watchdogStatus & forbidden wire keys", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_AGENT_WATCHDOG_CONTRACT_REVISION, 73);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes("agents:watchdog-v1"),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:watchdog-v1",
    ),
  );
  for (const key of [
    "watchdogGuidance",
    "watchdogFindings",
    "watchdogDigest",
    "watchdogPrompt",
    "watchdogReason",
  ]) {
    assert.ok(protocol.AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key), `missing forbidden key ${key}`);
  }

  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentWatchdog?.capability, "agents:watchdog-v1");
  const agent = fixture.agentWatchdog?.agentRoster.agents[0];
  assert.equal(agent?.watchdogStatus, "passed");

  // Rejects invalid watchdogStatus enum value and forbidden watchdog keys.
  const badStatusRoster = structuredClone(raw.agentWatchdog.agentRoster);
  badStatusRoster.agents[0].watchdogStatus = "approved";
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(badStatusRoster));

  const leakRoster = structuredClone(raw.agentWatchdog.agentRoster);
  Object.assign(leakRoster.agents[0], { watchdogGuidance: "# secret rules" });
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(leakRoster));

  // Revision-<=72 fixture rejects agentWatchdog section.
  const rev72 = structuredClone(raw);
  Reflect.deleteProperty(rev72, "agentWorktrees");
  Reflect.deleteProperty(rev72, "agentBackground");
  Reflect.deleteProperty(rev72, "agentControl");
  Reflect.deleteProperty(rev72, "agentQuestions");
  Reflect.deleteProperty(rev72, "agentAcceptance");
  Reflect.deleteProperty(rev72, "agentCustom");
  Reflect.deleteProperty(rev72, "agentUsage");
  Reflect.deleteProperty(rev72, "agentWorkflows");
  Reflect.deleteProperty(rev72, "agentWorkflowResume");
  rev72.contractRevision = 72;
  rev72.hostHealth.contractRevision = 72;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(rev72),
    /Agent watchdog fixtures require contract revision 73/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: Record<string, unknown> };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(
    rosterSchema(raw.agentWatchdog.agentRoster),
    true,
    JSON.stringify(rosterSchema.errors),
  );
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:watchdog-v1"] }), true, JSON.stringify(update.errors));
});

test("revision 73 agents:workflows-v1 decodes shared fixture, validates OpenAPI, and enforces closed workflow & forbidden wire keys", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(raw.contractRevision, 77);
  assert.equal(protocol.AIDEN_REMOTE_AGENT_WORKFLOWS_CONTRACT_REVISION, 73);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_CAPABILITIES as readonly string[]).includes("agents:workflows-v1"),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes(
      "agents:workflows-v1",
    ),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:workflows-v1",
    ),
  );
  for (const key of ["skipReason", "stageHandoff", "handoffText", "workflowHandoff"]) {
    assert.ok(protocol.AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key), `missing forbidden key ${key}`);
  }

  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentWorkflows?.capability, "agents:workflows-v1");
  const agents = fixture.agentWorkflows?.agentRoster.agents ?? [];
  assert.equal(agents.length, 2);
  assert.equal(agents[0]?.workflow?.laneId, "lane-api");
  assert.equal(agents[0]?.workflow?.isolation, "lane-worktree");
  assert.deepEqual(agents[0]?.milestones, ["workflow_started", "reading", "stage_completed"]);
  assert.equal(agents[1]?.workflow?.laneStatus, "skipped");
  assert.equal(agents[1]?.workflow?.blockedByStageKey, "implement");
  assert.deepEqual(agents[1]?.milestones, ["stage_skipped"]);

  // Rejects invalid workflow laneStatus and forbidden skipReason wire key.
  const badStatusRoster = structuredClone(raw.agentWorkflows.agentRoster);
  badStatusRoster.agents[0].workflow.laneStatus = "paused";
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(badStatusRoster));

  const leakRoster = structuredClone(raw.agentWorkflows.agentRoster);
  Object.assign(leakRoster.agents[1].workflow, { skipReason: "leaked free text" });
  assert.throws(() => protocol.parseAidenRemoteChatAgentRoster(leakRoster));

  // Revision-<=72 fixture rejects agentWorkflows section.
  const rev72 = structuredClone(raw);
  Reflect.deleteProperty(rev72, "agentWorktrees");
  Reflect.deleteProperty(rev72, "agentBackground");
  Reflect.deleteProperty(rev72, "agentControl");
  Reflect.deleteProperty(rev72, "agentQuestions");
  Reflect.deleteProperty(rev72, "agentAcceptance");
  Reflect.deleteProperty(rev72, "agentCustom");
  Reflect.deleteProperty(rev72, "agentUsage");
  Reflect.deleteProperty(rev72, "agentWatchdog");
  Reflect.deleteProperty(rev72, "agentWorkflowResume");
  rev72.contractRevision = 72;
  rev72.hostHealth.contractRevision = 72;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(rev72),
    /Agent workflows fixtures require contract revision 73/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as { components: Record<string, unknown> };
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(
    rosterSchema(raw.agentWorkflows.agentRoster),
    true,
    JSON.stringify(rosterSchema.errors),
  );
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(update({ accepts: ["agents:workflows-v1"] }), true, JSON.stringify(update.errors));
});

test("revision 73 agents:workflow-resume-v1 decodes shared fixture, enforces forbidden wire keys, and validates OpenAPI", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(raw.contractRevision, 77);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes(
      "agents:workflow-resume-v1",
    ),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(
      "agents:workflow-resume-v1",
    ),
  );
  for (const key of [
    "replaySummary",
    "replayStructuredOutputJson",
    "definitionDigest",
    "worktreeHeadSha",
    "activeClaim",
    "sanitizedPayloadJson",
    "reusableAuthority",
  ]) {
    assert.ok(protocol.AIDEN_REMOTE_FORBIDDEN_WIRE_KEYS.has(key), `missing forbidden key ${key}`);
  }

  const fixture = protocol.parseAidenRemoteContractFixture(raw);
  assert.equal(fixture.agentWorkflowResume?.capability, "agents:workflow-resume-v1");
  const agents = fixture.agentWorkflowResume?.agentRoster.agents ?? [];
  assert.equal(agents.length, 1);
  assert.equal(agents[0]?.canResumeWorkflow, true);
  assert.deepEqual(agents[0]?.milestones, ["stage_reused"]);

  // Revision-<=72 fixture rejects agentWorkflowResume section.
  const rev72 = structuredClone(raw);
  Reflect.deleteProperty(rev72, "agentWorktrees");
  Reflect.deleteProperty(rev72, "agentBackground");
  Reflect.deleteProperty(rev72, "agentControl");
  Reflect.deleteProperty(rev72, "agentQuestions");
  Reflect.deleteProperty(rev72, "agentAcceptance");
  Reflect.deleteProperty(rev72, "agentCustom");
  Reflect.deleteProperty(rev72, "agentUsage");
  Reflect.deleteProperty(rev72, "agentWatchdog");
  Reflect.deleteProperty(rev72, "agentWorkflows");
  rev72.contractRevision = 72;
  rev72.hostHealth.contractRevision = 72;
  assert.throws(
    () => protocol.parseAidenRemoteContractFixture(rev72),
    /Agent workflow resume fixtures require contract revision 73/u,
  );

  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const { default: addFormats } = await import("ajv-formats");
  const spec = (await json("openapi.json")) as {
    components: Record<string, unknown>;
    paths: Record<string, unknown>;
  };
  assert.ok("/chats/{chatId}/workflows/{workflowId}/resume" in spec.paths);
  const ajv = new Ajv2020({ strict: false });
  addFormats(ajv);
  const rosterSchema = ajv.compile({
    $ref: "#/components/schemas/ChatAgentRoster",
    components: spec.components,
  });
  assert.equal(
    rosterSchema(raw.agentWorkflowResume.agentRoster),
    true,
    JSON.stringify(rosterSchema.errors),
  );
  const update = ajv.compile({
    $ref: "#/components/schemas/DeviceCapabilitiesUpdateRequest",
    components: spec.components,
  });
  assert.equal(
    update({ accepts: ["agents:workflow-resume-v1"] }),
    true,
    JSON.stringify(update.errors),
  );
});

test("revision 74 adds inbox:events and runs:prompt-snapshot opt-ins, strict parsers, fixture, and OpenAPI schemas", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  const raw = (await json("fixtures/contract.json")) as RawContractFixture;
  assert.equal(protocol.AIDEN_REMOTE_SEAMLESS_SYNC_CONTRACT_REVISION, 74);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  for (const capability of ["inbox:events", "runs:prompt-snapshot"] as const) {
    assert.ok(
      (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes(capability),
      capability,
    );
    assert.ok(
      (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes(capability),
      capability,
    );
    assert.ok(
      (protocol.AIDEN_REMOTE_CAPABILITIES as readonly string[]).includes(capability),
      capability,
    );
    assert.equal(
      (protocol.AIDEN_REMOTE_HOST_CAPABILITIES as readonly string[]).includes(capability),
      false,
      `${capability} must not be in HOST_CAPABILITIES`,
    );
  }
  assert.deepEqual(
    protocol.parseAidenRemoteDeviceCapabilitiesUpdateRequest({
      accepts: ["inbox:events", "runs:prompt-snapshot"],
    }).accepts,
    ["inbox:events", "runs:prompt-snapshot"],
  );

  const parsed = protocol.parseAidenRemoteContractFixture(raw);
  assert.ok(parsed.seamlessSync);
  assert.deepEqual(parsed.seamlessSync.capabilities, ["inbox:events", "runs:prompt-snapshot"]);
  assert.equal(parsed.seamlessSync.inboxEvents[0]?.type, "ready");
  assert.equal(parsed.seamlessSync.currentRunPrompt.waiting.state, "needs_approval");
  assert.equal(parsed.seamlessSync.currentRunPrompt.idle.runId, null);

  // Strict inbox hint event parser rejections.
  assert.throws(
    () => protocol.parseAidenRemoteInboxHintEvent({ protocolVersion: 2, type: "ready" }),
    /protocolVersion/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteInboxHintEvent({ protocolVersion: 1, type: "ready", extra: true }),
    /extra/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteInboxHintEvent({ protocolVersion: 1, type: "hint", domains: [] }),
    /non-empty/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteInboxHintEvent({
        protocolVersion: 1,
        type: "hint",
        domains: ["chats", "chats"],
      }),
    /duplicated/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteInboxHintEvent({
        protocolVersion: 1,
        type: "hint",
        domains: ["unknown"],
      }),
    /domain/u,
  );

  // Strict current run prompt projection rejections.
  const waiting = raw.seamlessSync.currentRunPrompt.waiting;
  const idle = raw.seamlessSync.currentRunPrompt.idle;
  assert.throws(
    () => protocol.parseAidenRemoteCurrentRunPromptProjection({ ...idle, runId: "run-1" }),
    /both be null or both be present/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteCurrentRunPromptProjection({ ...idle, state: "working" }),
    /both be null or both be present/u,
  );
  assert.throws(
    () =>
      protocol.parseAidenRemoteCurrentRunPromptProjection({ ...idle, approvals: [{ id: "a" }] }),
    /no prompts/u,
  );
  assert.throws(
    () => protocol.parseAidenRemoteCurrentRunPromptProjection({ ...waiting, extra: 1 }),
    /extra/u,
  );

  // Version gate: revision 73 fixture cannot carry seamlessSync.
  const older = structuredClone(raw);
  older.contractRevision = 73;
  older.hostHealth.contractRevision = 73;
  assert.throws(() => protocol.parseAidenRemoteContractFixture(older), /revision 74/u);
  Reflect.deleteProperty(older, "seamlessSync");
  Reflect.deleteProperty(older, "appProposals");
  assert.equal(protocol.parseAidenRemoteContractFixture(older).seamlessSync, undefined);

  // OpenAPI schema validation.
  const { default: Ajv2020 } = await import("ajv/dist/2020.js");
  const spec = (await json("openapi.json")) as typeof openApiSchema;
  const ajv = new Ajv2020({ strict: false, validateFormats: false });
  const schema = (name: string) =>
    ajv.compile({ $ref: `#/components/schemas/${name}`, components: spec.components });

  const hintEvent = schema("InboxHintEvent");
  for (const frame of raw.seamlessSync.inboxEvents) {
    assert.equal(hintEvent(frame), true, JSON.stringify(hintEvent.errors));
  }
  assert.equal(hintEvent({ protocolVersion: 1, type: "hint", domains: [] }), false);
  assert.equal(hintEvent({ protocolVersion: 1, type: "hint", domains: ["chats", "chats"] }), false);

  const promptResp = schema("CurrentRunPromptResponse");
  assert.equal(promptResp(waiting), true, JSON.stringify(promptResp.errors));
  assert.equal(promptResp(idle), true, JSON.stringify(promptResp.errors));
  assert.equal(promptResp({ ...idle, extra: true }), false);

  const update = schema("DeviceCapabilitiesUpdateRequest");
  assert.equal(
    update({ accepts: ["inbox:events", "runs:prompt-snapshot"] }),
    true,
    JSON.stringify(update.errors),
  );

  assert.equal(spec.paths["/inbox/events"].get["x-aiden-capability"], "inbox:events");
  assert.equal(
    spec.paths["/chats/{chatId}/runs/current/prompt"].get["x-aiden-capability"],
    "runs:prompt-snapshot",
  );
});

test("OpenAPI generator emits protocol/aiden-remote/v1/openapi.json deterministically with zero drift", async () => {
  const { readFile } = await import("node:fs/promises");
  const { buildAidenRemoteOpenApiDocument, serializeAidenRemoteOpenApiDocument } =
    await import("./remote-protocol/openapi-document.js");
  const { getHostComponentValidator } = await import("./remote-protocol/ajv.js");
  const { getPeerResponseValidator } = await import("./remote-protocol/peer-validators.js");

  const checkedIn = await readFile(
    new URL("../../protocol/aiden-remote/v1/openapi.json", import.meta.url),
    "utf8",
  );
  const generated = serializeAidenRemoteOpenApiDocument();
  assert.equal(generated, checkedIn, "openapi.json must match generated TypeBox contract");
  assert.equal(
    /"~[^"]+"\s*:/.test(generated),
    false,
    "generated OpenAPI document must not leak TypeBox internal ~* metadata keys",
  );

  const doc = buildAidenRemoteOpenApiDocument() as {
    openapi: string;
    paths: Record<string, unknown>;
    components: { schemas: Record<string, unknown> };
  };
  assert.equal(doc.openapi, "3.1.0");
  assert.equal(Object.keys(doc.paths).length, 193);
  assert.equal(Object.keys(doc.components.schemas).length, 309);

  // Shared Ajv 2020-12 factory validates host components and peer operations without openapi.json.
  const hostServerHost = getHostComponentValidator("ServerHost");
  assert.equal(hostServerHost({ platform: "darwin", kind: "desktop" }), true);
  assert.equal(hostServerHost({ platform: "darwin", kind: "desktop", extra: 1 }), false);

  const eventLoopStall = getHostComponentValidator("EventLoopStall");
  assert.equal(
    eventLoopStall({
      detectedAt: "2026-12-28T20:00:00.000Z",
      durationMs: 5500,
      loadAverage: 4.2,
      cpuCount: 8,
    }),
    true,
  );
  assert.equal(
    eventLoopStall({
      detectedAt: "2026-12-28T20:00:00.000Z",
      durationMs: 0,
      cpuCount: 8,
    }),
    false,
  );

  const peerSummaries = getPeerResponseValidator("summaries");
  assert.ok(peerSummaries, "summaries peer validator should be compiled");
});

test("revision 76 adds push:alerts opt-in, strict push registration and live activity parsers, and OpenAPI routes", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_PUSH_CONTRACT_REVISION, 76);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  assert.ok(
    (protocol.AIDEN_REMOTE_OPT_IN_CAPABILITIES as readonly string[]).includes("push:alerts"),
  );
  assert.ok(
    (protocol.AIDEN_REMOTE_NEGOTIABLE_CAPABILITIES as readonly string[]).includes("push:alerts"),
  );
  assert.equal(
    (protocol.AIDEN_REMOTE_HOST_CAPABILITIES as readonly string[]).includes("push:alerts"),
    false,
  );

  const key32 = Buffer.alloc(32, 7).toString("base64");
  const validIos = protocol.parseAidenRemotePushRegistration({
    platform: "ios",
    apnsEnvironment: "production",
    token: "a".repeat(64),
    previewKey: key32,
    preferences: {
      needsAnswer: true,
      responseReady: true,
      runFailed: true,
      botNeedsMe: true,
      scheduledTasks: true,
      showMessageText: true,
    },
  });
  assert.equal(validIos.platform, "ios");
  assert.equal(validIos.apnsEnvironment, "production");

  assert.throws(() =>
    protocol.parseAidenRemotePushRegistration({
      platform: "ios",
      environment: "production",
      token: "a".repeat(64),
      previewKey: key32,
      preferences: validIos.preferences,
    }),
  );
  assert.throws(() =>
    protocol.parseAidenRemotePushRegistration({
      platform: "ios",
      token: "a".repeat(64),
      previewKey: key32,
      preferences: validIos.preferences,
    }),
  );
  assert.throws(() =>
    protocol.parseAidenRemotePushRegistration({
      platform: "android",
      token: "short",
      previewKey: key32,
      preferences: validIos.preferences,
    }),
  );
  assert.throws(() =>
    protocol.parseAidenRemotePushRegistration({
      platform: "android",
      token: "fcm-token-1234567890",
      previewKey: Buffer.alloc(16, 1).toString("base64"),
      preferences: validIos.preferences,
    }),
  );
  assert.throws(() =>
    protocol.parseAidenRemotePushRegistration({
      ...validIos,
      extra: true,
    }),
  );
  assert.equal(
    protocol.parseAidenRemoteLiveActivityToken({ token: "b".repeat(64) }).token,
    "b".repeat(64),
  );
  assert.throws(() => protocol.parseAidenRemoteLiveActivityToken({ token: "not-hex!" }));

  const spec = (await json("openapi.json")) as {
    paths: Record<string, Record<string, Record<string, unknown>>>;
  };
  assert.equal(spec.paths["/device/push"]?.put?.["x-aiden-capability"], "push:alerts");
  assert.equal(spec.paths["/device/push"]?.delete?.["x-aiden-capability"], "push:alerts");
  assert.equal(spec.paths["/device/push/test"]?.post?.["x-aiden-capability"], "push:alerts");
  assert.equal(
    spec.paths["/device/push/live-activities/{runId}"]?.put?.["x-aiden-capability"],
    "push:alerts",
  );
});

test("revision 77 adds GET /workspaces/{workspaceId}/files/by-path without adding a server feature token", async () => {
  const protocol = await import("./aiden-remote-protocol.js");
  assert.equal(protocol.AIDEN_REMOTE_WORKSPACE_FILE_BY_PATH_CONTRACT_REVISION, 77);
  assert.equal(protocol.AIDEN_REMOTE_CONTRACT_REVISION, 77);
  const spec = (await json("openapi.json")) as {
    paths: Record<
      string,
      {
        get?: {
          "x-aiden-capability"?: string;
          operationId?: string;
          parameters?: Array<{ name?: string; in?: string; required?: boolean }>;
        };
      }
    >;
  };
  const routeSpec = spec.paths["/workspaces/{workspaceId}/files/by-path"];
  assert.ok(routeSpec?.get, "OpenAPI must declare GET /workspaces/{workspaceId}/files/by-path");
  assert.equal(routeSpec.get["x-aiden-capability"], "files:read");
  assert.equal(routeSpec.get.operationId, "readWorkspaceFileByPath");
  const pathParam = routeSpec.get.parameters?.find((param) => param.name === "path");
  assert.equal(pathParam?.in, "query");
  assert.equal(pathParam?.required, true);
});
