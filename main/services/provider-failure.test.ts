import assert from "node:assert/strict";
import test from "node:test";
import {
  compactionFailureLogMetadata,
  providerFailureFromTerminalOutcome,
  providerFailureFromLegacyPiMessage,
  providerFailureChatMetadata,
  providerFailureDiagnosticFields,
  type ProviderFailureReason,
} from "./provider-failure.js";
import {
  parseProviderFailureV1,
  providerFailurePresentation,
} from "../../renderer/shared/provider-failure.js";
import { normalizeDiagnosticFields } from "./diagnostics-contract.js";

const PRIVATE_CANARY = "PRIVATE_PROVIDER_DETAIL_7dbfe9";

test("main-only provider diagnostics distinguish model availability without persisting provider text", () => {
  const outcome = {
    kind: "provider_failed" as const,
    reason: "request-failed" as const,
    attempts: 2,
    finalMessage: {
      errorMessage: `404 model private-model not found ${PRIVATE_CANARY} Bearer private-auth https://private-endpoint prompt=private-task`,
    },
  };
  const fields = providerFailureDiagnosticFields(outcome);
  assert.equal(fields.providerCategory, "model_unavailable");
  assert.equal(fields.failurePhase, "provider-request");
  assert.equal(fields.httpStatus, undefined);
  assert.equal(providerFailureFromTerminalOutcome(outcome).category, "invalid_request");
  assert.doesNotMatch(JSON.stringify(fields), /PRIVATE_PROVIDER|private-/);
  const changedText = providerFailureDiagnosticFields({
    ...outcome,
    finalMessage: { errorMessage: "model another-model not found" },
  });
  assert.equal(changedText.fingerprint, fields.fingerprint);
  const invalid = providerFailureDiagnosticFields({
    ...outcome,
    finalMessage: { errorMessage: "400 invalid_request private" },
  });
  assert.equal(invalid.providerCategory, "invalid_request");
  assert.notEqual(invalid.fingerprint, fields.fingerprint);
  assert.equal(
    providerFailureDiagnosticFields({ ...outcome, finalMessage: undefined }).providerCategory,
    "unknown",
  );
  assert.equal(
    providerFailureDiagnosticFields({ ...outcome, reason: "interrupted" }).providerCategory,
    "interrupted",
  );
  assert.equal(
    providerFailureDiagnosticFields({ ...outcome, reason: "compaction-failed" }).failurePhase,
    "provider-compaction",
  );
  const connection = providerFailureDiagnosticFields({
    kind: "provider_failed",
    reason: "request-failed",
    attempts: 2,
    finalMessage: { errorMessage: `Connection error. ${PRIVATE_CANARY}` },
  });
  assert.equal(connection.providerCategory, "network");
  assert.equal(connection.transportCause, "connection-error");
  assert.doesNotMatch(JSON.stringify(connection), /PRIVATE_PROVIDER_DETAIL/u);
  const hangUp = providerFailureDiagnosticFields({
    kind: "provider_failed",
    reason: "request-failed",
    attempts: 1,
    finalMessage: { errorMessage: `socket hang up ${PRIVATE_CANARY}` },
  });
  assert.equal(hangUp.providerCategory, "network");
  assert.equal(hangUp.transportCause, "socket-closed");
  const codexLimit = providerFailureDiagnosticFields({
    kind: "provider_failed",
    reason: "request-failed",
    attempts: 1,
    finalMessage: {
      errorMessage: `Responses websocket connection limit reached ${PRIVATE_CANARY}`,
    },
  });
  assert.equal(codexLimit.providerCategory, "network");
  assert.equal(codexLimit.transportCause, "websocket-closed");
  assert.equal(normalizeDiagnosticFields(codexLimit)?.transportCause, "websocket-closed");
});

function classify(reason: ProviderFailureReason, errorMessage?: string, attempts = 1) {
  return providerFailureFromTerminalOutcome({
    kind: "provider_failed",
    reason,
    attempts,
    finalMessage: errorMessage ? { stopReason: "error", errorMessage } : undefined,
  });
}

test("provider failures map to a closed privacy-safe category", () => {
  const cases: Array<[ProviderFailureReason, string | undefined, string]> = [
    ["request-failed", `Connection error. ${PRIVATE_CANARY}`, "network"],
    ["request-failed", `request timed out ${PRIVATE_CANARY}`, "timeout"],
    // Codex closes its WebSocket after 60 minutes; Pi 1.6 retries it, and a
    // failure that outlasts the retries is a dropped connection, not "unknown".
    ["request-failed", `Responses websocket connection limit reached ${PRIVATE_CANARY}`, "network"],
    ["request-failed", `websocket_connection_limit_reached ${PRIVATE_CANARY}`, "network"],
    ["request-failed", `503 service unavailable ${PRIVATE_CANARY}`, "service_unavailable"],
    ["request-failed", `503 model service unavailable ${PRIVATE_CANARY}`, "service_unavailable"],
    [
      "request-failed",
      `404 model gemini-old is not found or unavailable ${PRIVATE_CANARY}`,
      "invalid_request",
    ],
    ["request-failed", `429 rate limit ${PRIVATE_CANARY}`, "rate_limit"],
    [
      "request-failed",
      `You have hit your ChatGPT usage limit (plus plan). Try again in ~42 min. ${PRIVATE_CANARY}`,
      "rate_limit",
    ],
    [
      "request-failed",
      "Claude is still at its usage limit, and Aiden stopped waiting for it a few minutes ago.",
      "rate_limit",
    ],
    ["request-failed", `401 unauthorized ${PRIVATE_CANARY}`, "authentication"],
    ["request-failed", `API key not valid. ${PRIVATE_CANARY}`, "authentication"],
    ["request-failed", `insufficient_quota ${PRIVATE_CANARY}`, "quota"],
    ["request-failed", `400 invalid_request ${PRIVATE_CANARY}`, "invalid_request"],
    ["request-failed", `maximum context length ${PRIVATE_CANARY}`, "context_window"],
    ["context-overflow", PRIVATE_CANARY, "context_window"],
    ["output-limit", PRIVATE_CANARY, "output_limit"],
    ["interrupted", PRIVATE_CANARY, "interrupted"],
    ["compaction-failed", PRIVATE_CANARY, "context_management"],
    ["request-failed", PRIVATE_CANARY, "unknown"],
  ];

  for (const [reason, errorMessage, expected] of cases) {
    const failure = classify(reason, errorMessage);
    assert.equal(failure.category, expected);
    assert.doesNotMatch(JSON.stringify(failure), new RegExp(PRIVATE_CANARY, "u"));
  }
});

test("legacy Pi terminals recover only closed failure metadata", () => {
  assert.deepEqual(
    providerFailureFromLegacyPiMessage({
      role: "assistant",
      stopReason: "error",
      errorMessage: `socket connection was closed ${PRIVATE_CANARY}`,
    }),
    {
      version: 1,
      category: "network",
      attempts: 0,
      retryExhausted: false,
    },
  );
  assert.deepEqual(
    providerFailureFromLegacyPiMessage({
      role: "assistant",
      stopReason: "length",
    })?.category,
    "output_limit",
  );
  for (const errorMessage of [
    "The app cancelled the model operation.",
    "The local agent runtime failed.",
  ]) {
    assert.equal(
      providerFailureFromLegacyPiMessage({
        role: "assistant",
        stopReason: "aborted",
        errorMessage,
      }),
      undefined,
    );
  }
  for (const stopReason of ["error", "aborted"]) {
    assert.equal(
      providerFailureFromLegacyPiMessage({
        role: "assistant",
        stopReason,
      }),
      undefined,
    );
  }
});

test("compaction log metadata drops raw provider text", () => {
  const metadata = compactionFailureLogMetadata({
    reason: "threshold",
    errorMessage: PRIVATE_CANARY,
  });
  assert.deepEqual(metadata, { reason: "threshold" });
  assert.doesNotMatch(JSON.stringify(metadata), new RegExp(PRIVATE_CANARY, "u"));
});

test("manual compaction logs only its closed reason", () => {
  const metadata = compactionFailureLogMetadata({
    reason: "manual",
    errorMessage: `manual failure ${PRIVATE_CANARY}`,
  });
  assert.deepEqual(metadata, { reason: "manual" });
  assert.doesNotMatch(JSON.stringify(metadata), new RegExp(PRIVATE_CANARY, "u"));
});

test("terminal retry exhaustion and attempt count survive canonicalization", () => {
  const metadata = providerFailureChatMetadata({
    kind: "provider_failed",
    reason: "request-failed",
    attempts: 2,
    finalMessage: {
      stopReason: "error",
      errorMessage: `network error ${PRIVATE_CANARY}`,
    },
  });
  assert.deepEqual(metadata, {
    providerFailure: {
      version: 1,
      category: "network",
      attempts: 2,
      retryExhausted: true,
    },
  });
  assert.doesNotMatch(JSON.stringify(metadata), new RegExp(PRIVATE_CANARY, "u"));
});

test("persisted failure parsing drops unknown and malformed data", () => {
  assert.deepEqual(
    parseProviderFailureV1({
      version: 1,
      category: "timeout",
      attempts: 1,
      retryExhausted: false,
      rawError: PRIVATE_CANARY,
    }),
    {
      version: 1,
      category: "timeout",
      attempts: 1,
      retryExhausted: false,
    },
  );
  for (const invalid of [
    null,
    { version: 2, category: "network", attempts: 1, retryExhausted: false },
    { version: 1, category: "private-provider-code", attempts: 1, retryExhausted: false },
    { version: 1, category: "network", attempts: -1, retryExhausted: false },
    { version: 1, category: "network", attempts: 1, retryExhausted: true },
    { version: 1, category: "network", attempts: 1, retryExhausted: "yes" },
  ]) {
    assert.equal(parseProviderFailureV1(invalid), undefined);
  }
});

test("renderer presentation is fixed and content-free", () => {
  const failure = classify("request-failed", `network error ${PRIVATE_CANARY}`, 2);
  const presentation = providerFailurePresentation(failure);
  assert.equal(presentation.title, "Generation failed");
  assert.match(presentation.description, /after retrying/iu);
  assert.doesNotMatch(JSON.stringify(presentation), new RegExp(PRIVATE_CANARY, "u"));
});

test("ACP process_exit messages with stderr crash causes classify beyond unknown", () => {
  const cases: Array<[string, string]> = [
    [
      "The agent stopped unexpectedly (code 1). Error: connect ECONNREFUSED 127.0.0.1:8080",
      "network",
    ],
    [
      'The agent stopped unexpectedly (code 1). Post "[redacted]": proxyconnect tcp: dial tcp 127.0.0.1:3128: connect: connection refused',
      "network",
    ],
    ["The agent stopped unexpectedly (code 1). Error: request timed out (ETIMEDOUT)", "timeout"],
    [
      "The agent stopped unexpectedly (code 1). Error: 401 Unauthorized: authentication failed",
      "authentication",
    ],
    ["The agent stopped unexpectedly (code 2). fatal error: runtime: out of memory", "unknown"],
  ];
  for (const [errorMessage, expected] of cases) {
    assert.equal(classify("request-failed", errorMessage).category, expected, errorMessage);
  }
});
