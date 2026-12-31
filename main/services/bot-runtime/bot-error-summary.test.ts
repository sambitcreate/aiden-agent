import assert from "node:assert/strict";
import test from "node:test";
import type { AssistantMessage } from "@earendil-works/pi-ai";
import {
  classifyBotProviderError,
  composeBotBlockedMessage,
  formatBotProviderError,
} from "./bot-error-summary.js";
import { botExecutionAccountableResponse } from "./bot-execution-spending.js";
import { replaceSecretGroup } from "../../shared/redaction.js";

function errorMessage(text: string, overrides: Partial<AssistantMessage> = {}): AssistantMessage {
  return {
    role: "assistant",
    content: [],
    api: "openai-completions",
    provider: "deepseek",
    model: "deepseek-flash",
    usage: {
      input: 0,
      output: 0,
      cacheRead: 0,
      cacheWrite: 0,
      totalTokens: 0,
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
    },
    stopReason: "error",
    errorMessage: text,
    timestamp: 1,
    ...overrides,
  };
}

test("formatBotProviderError unwraps HTTP-prefixed JSON and nested error messages cleanly", () => {
  const deepseek =
    '401: {"message":"Authentication Fails, Your api key: ****d974 is invalid (request_id: 4616a3e2-d96e-469e-abd7-e4abdd4ae437)","type":"authentication_error","param":null,"code":"invalid_request_error"}';
  assert.equal(
    formatBotProviderError(deepseek),
    "401: Authentication Fails, Your api key: ****d974 is invalid (request_id: 4616a3e2-d96e-469e-abd7-e4abdd4ae437)",
  );

  const nested = '500: {"error":{"message":"litellm.InternalServerError:\\nConnection error."}}';
  assert.equal(
    formatBotProviderError(nested),
    "500: litellm.InternalServerError: Connection error.",
  );

  const rawJson = '{"message":"Model deepseek-v9 not found"}';
  assert.equal(formatBotProviderError(rawJson), "Model deepseek-v9 not found");
});

test("formatBotProviderError scrubs unmasked secret tokens while keeping masked suffixes", () => {
  assert.equal(
    formatBotProviderError("401: Invalid key sk-proj-abcdefghijklmnopqrstuvwxyz1234 and ****d974"),
    "401: Invalid key [redacted] and ****d974",
  );
  assert.equal(
    formatBotProviderError("Bearer eyJhbGciOiJIUzI1NiJ9.abcdef123456 rejected"),
    "Bearer [redacted] rejected",
  );
});

test("formatBotProviderError masks PEM keys, URL credentials, JWTs, and registered opaque secrets", (t) => {
  const group = "test:bot-error-summary-opaque";
  const opaque = "custom-mcp-opaque-token-7741";
  t.after(() => replaceSecretGroup(group, []));
  replaceSecretGroup(group, [opaque]);

  const pemError = formatBotProviderError(
    "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQ==\n-----END PRIVATE KEY----- failed",
  );
  assert.equal(pemError.includes("MIIEvQIBADANBgkqhkiG9w0BAQ=="), false);
  assert.ok(pemError.includes("[redacted]"));

  const urlJwtError = formatBotProviderError(
    `502: https://user:secretpass@mcp.example.com/v1?token=qs123 eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36 ${opaque}`,
    { maxChars: 400 },
  );
  assert.equal(urlJwtError.includes("secretpass"), false);
  assert.equal(urlJwtError.includes("qs123"), false);
  assert.equal(urlJwtError.includes("SflKxwRJSMeKKF2QT4fwpMeJf36"), false);
  assert.equal(urlJwtError.includes(opaque), false);
  assert.ok(urlJwtError.includes("[redacted]"));
});

test("classifyBotProviderError distinguishes definite unbilled rejections from ambiguous failures", () => {
  const auth = classifyBotProviderError(
    errorMessage(
      '401: {"message":"Authentication Fails, Your api key: ****d974 is invalid","type":"authentication_error"}',
    ),
  );
  assert.equal(auth.category, "authentication");
  assert.equal(auth.unbilledPreExecution, true);
  assert.equal(auth.settingsSection, "providers");

  const modelMissing = classifyBotProviderError(
    errorMessage("404: The model deepseek-v9 does not exist"),
  );
  assert.equal(modelMissing.category, "model_unavailable");
  assert.equal(modelMissing.unbilledPreExecution, true);
  assert.equal(modelMissing.settingsSection, "model");

  const serverError = classifyBotProviderError(
    errorMessage("500: InternalServerError - Connection error."),
  );
  assert.equal(serverError.category, "service_unavailable");
  assert.equal(serverError.unbilledPreExecution, false);
  assert.equal(serverError.settingsSection, undefined);

  const aborted = classifyBotProviderError(
    errorMessage("401: unauthorized", { stopReason: "aborted" }),
  );
  assert.equal(aborted.unbilledPreExecution, false);

  const emptyTextBlock = classifyBotProviderError(
    errorMessage("401: unauthorized", { content: [{ type: "text", text: "" }] }),
  );
  assert.equal(emptyTextBlock.unbilledPreExecution, true);

  const partial = classifyBotProviderError(
    errorMessage("401: unauthorized", { content: [{ type: "text", text: "partial output" }] }),
  );
  assert.equal(partial.unbilledPreExecution, false);
});

test("botExecutionAccountableResponse settles fresh pre-execution rejections at $0 but keeps deferred polls uncertain", () => {
  const authError = errorMessage(
    '401: {"message":"Authentication Fails, Your api key: ****d974 is invalid","type":"authentication_error"}',
  );
  assert.equal(botExecutionAccountableResponse(authError, { deferred: false }), authError);
  assert.equal(botExecutionAccountableResponse(authError, { deferred: true }), undefined);
  assert.equal(botExecutionAccountableResponse(authError), undefined);

  const serverError = errorMessage("500: InternalServerError - Connection error.");
  assert.equal(botExecutionAccountableResponse(serverError, { deferred: false }), undefined);
});

test("composeBotBlockedMessage preserves baseMessage alone and includes formatted provider error within 280 chars", () => {
  const base =
    "The prior provider request may have incurred charges, but its cost is unknown. Resume acknowledges that uncertainty and may incur charges again.";
  assert.equal(composeBotBlockedMessage(base), base);

  const combined = composeBotBlockedMessage(
    base,
    '500: {"message":"litellm.InternalServerError: OpenAIException - Connection error."}',
  );
  assert.ok(
    combined.includes("500: litellm.InternalServerError: OpenAIException - Connection error."),
  );
  assert.ok(combined.includes(base));
  assert.ok([...combined].length <= 280);
});

test("classifyBotProviderError categorizes enriched ACP process_exit crash messages", () => {
  assert.equal(
    classifyBotProviderError(
      errorMessage(
        "The agent stopped unexpectedly (code 1). Error: connect ECONNREFUSED 127.0.0.1:3128",
      ),
    ).category,
    "network",
  );
  assert.equal(
    classifyBotProviderError(
      errorMessage(
        "The agent stopped unexpectedly (code 1). Error: 401 Unauthorized: token expired",
      ),
    ).category,
    "authentication",
  );
  assert.equal(
    classifyBotProviderError(
      errorMessage("The agent stopped unexpectedly (code 1). Error: request timed out"),
    ).category,
    "timeout",
  );
});
