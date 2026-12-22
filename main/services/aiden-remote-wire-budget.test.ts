import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { createServer, get as httpGet } from "node:http";
import path from "node:path";
import test, { after } from "node:test";
import { gzipSync } from "node:zlib";
import type { Chat, ChatMessage } from "./types.js";
import { AidenRemoteChatService } from "./aiden-remote-chats.js";
import { AidenRemoteHostFeedService } from "./aiden-remote-host-feed.js";
import { createAidenRemoteRequestHandler } from "./aiden-remote-router.js";
import { AidenRemoteStreamService } from "./aiden-remote-streams.js";
import { BotMutationGate } from "./bot-mutation-gate.js";

export interface WireBudgetScenarioReport {
  id: string;
  label: string;
  rawBytes: number;
  gzipBytes: number;
  maxRawBytes: number;
  maxGzipBytes: number;
}

export interface WireBudgetReport {
  version: 1;
  scenarios: WireBudgetScenarioReport[];
}

export function measureWirePayload(payload: string): { rawBytes: number; gzipBytes: number } {
  const buffer = Buffer.from(payload, "utf8");
  return {
    rawBytes: buffer.byteLength,
    gzipBytes: gzipSync(buffer, { level: 9 }).byteLength,
  };
}

export function assertWireBudget(measurement: WireBudgetScenarioReport): void {
  assert.ok(
    measurement.rawBytes <= measurement.maxRawBytes,
    `${measurement.id} raw wire payload ${measurement.rawBytes} B exceeds budget ${measurement.maxRawBytes} B`,
  );
  assert.ok(
    measurement.gzipBytes <= measurement.maxGzipBytes,
    `${measurement.id} gzipped wire payload ${measurement.gzipBytes} B exceeds budget ${measurement.maxGzipBytes} B`,
  );
}

const AUTH_TOKEN = "w".repeat(43);
const AUTH_HEADERS = {
  authorization: `Bearer ${AUTH_TOKEN}`,
  "aiden-protocol-version": "1",
};
const BASE_TIMESTAMP = Date.UTC(2026, 0, 15, 12, 0, 0);

function buildDeterministicChats(count: number, messagesPerChat: number): Chat[] {
  const chats: Chat[] = [];
  for (let index = 1; index <= count; index += 1) {
    const id = `chat-${String(index).padStart(2, "0")}`;
    const createdAt = BASE_TIMESTAMP + index * 60_000;
    const updatedAt = createdAt + 30_000;
    const messages: ChatMessage[] = [];
    for (let msgIndex = 1; msgIndex <= messagesPerChat; msgIndex += 1) {
      const isUser = msgIndex % 2 === 1;
      messages.push({
        id: `${id}-msg-${String(msgIndex).padStart(2, "0")}`,
        role: isUser ? "user" : "assistant",
        content: isUser
          ? `Investigate remote sync issue #${msgIndex} in module ${index}.`
          : `Checked module ${index} for issue #${msgIndex}. Verified bounded payload framing, cursor ordering, and deterministic wire serialization without extra fields.`,
        createdAt: createdAt + msgIndex * 1_000,
      });
    }
    chats.push({
      id,
      title: `Remote workspace task ${String(index).padStart(2, "0")}`,
      workspaceId: `workspace-${((index - 1) % 4) + 1}`,
      providerId: "provider-1",
      model: "model-1",
      createdAt,
      updatedAt,
      messages,
    });
  }
  return chats;
}

async function readHttpText(url: string): Promise<{ status: number; body: string }> {
  return await new Promise((resolve, reject) => {
    const request = httpGet(
      url,
      { headers: { ...AUTH_HEADERS, connection: "close" } },
      (response) => {
        const chunks: Buffer[] = [];
        response.on("data", (chunk: Buffer) => chunks.push(chunk));
        response.on("end", () => {
          resolve({
            status: response.statusCode ?? 0,
            body: Buffer.concat(chunks).toString("utf8"),
          });
        });
        response.on("error", reject);
      },
    );
    request.on("error", reject);
  });
}

async function readSseUntil(
  url: string,
  stopWhen: (accumulated: string) => boolean,
  timeoutMs = 5_000,
): Promise<{ status: number; body: string }> {
  return await new Promise((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      request.destroy();
      reject(
        new Error(
          `SSE timeout after ${timeoutMs}ms for ${url}; received: ${accumulated.slice(0, 300)}`,
        ),
      );
    }, timeoutMs);
    let accumulated = "";
    const request = httpGet(
      url,
      { headers: { ...AUTH_HEADERS, connection: "close" } },
      (response) => {
        const status = response.statusCode ?? 0;
        const finish = () => {
          if (settled) return;
          settled = true;
          clearTimeout(timer);
          request.destroy();
          response.destroy();
          resolve({ status, body: accumulated });
        };
        response.setEncoding("utf8");
        response.on("data", (chunk: string) => {
          accumulated += chunk;
          if (stopWhen(accumulated)) {
            finish();
          }
        });
        response.on("end", finish);
        response.on("error", (error) => {
          if (!settled) {
            settled = true;
            clearTimeout(timer);
            reject(error);
          }
        });
      },
    );
    request.on("error", (error) => {
      if (settled || (error as NodeJS.ErrnoException).code === "ECONNRESET") return;
      settled = true;
      clearTimeout(timer);
      reject(error);
    });
  });
}

async function createWireBudgetServer() {
  const chatsData = buildDeterministicChats(50, 2);
  chatsData[0] = buildDeterministicChats(1, 40)[0]!;

  const streams = new AidenRemoteStreamService({
    now: () => BASE_TIMESTAMP,
    cancel: () => false,
    approve: () => false,
  });

  const chats = new AidenRemoteChatService({
    application: {
      list: async () => structuredClone(chatsData),
      listRegular: async () => structuredClone(chatsData),
      listSummaryMetadata: async () =>
        chatsData.map(({ id, workspaceId, title, createdAt, updatedAt }) => ({
          id,
          workspaceId,
          title,
          createdAt,
          updatedAt,
        })),
      get: async (chatId) => ({
        chat: structuredClone(chatsData.find((chat) => chat.id === chatId) ?? null),
        imageArtifactRecoveryPending: false,
        imageArtifactRecoveryUnavailable: false,
        reconciliation: null,
      }),
      create: async () => structuredClone(chatsData[0]!),
      rename: async () => structuredClone(chatsData[0]!),
      moveEmptyToWorkspace: async () => structuredClone(chatsData[0]!),
      remove: async () => undefined,
    },
    chatStore: {
      get: async (chatId) => structuredClone(chatsData.find((chat) => chat.id === chatId) ?? null),
      appendMessage: async () => structuredClone(chatsData[0]!),
    },
    generation: {
      beginChatTurn: () => null,
      start: async () => false,
    },
    streams,
    models: {
      resolve: async () => ({
        providerId: "provider-1",
        modelId: "model-1",
        thinkingLevels: [],
        supportsImages: true,
      }),
    },
    bots: { get: async () => null },
    botMutations: new BotMutationGate(),
    now: () => BASE_TIMESTAMP,
    summaryCursorSecret: Buffer.alloc(32, 7),
  });

  const hostFeed = new AidenRemoteHostFeedService({
    now: () => BASE_TIMESTAMP,
    heartbeatMs: 60_000,
    source: {
      read: async () => ({
        summaries: chatsData.slice(0, 25).map((chat) => ({
          id: chat.id,
          workspaceId: chat.workspaceId ?? "workspace-1",
          title: chat.title,
          titlePending: false,
          createdAt: new Date(chat.createdAt).toISOString(),
          updatedAt: new Date(chat.updatedAt).toISOString(),
          revision: `rev_${chat.id}`,
          activity: "idle" as const,
        })),
        botChatIds: new Set<string>(),
        workspaces: [1, 2, 3, 4].map((index) => ({
          id: `workspace-${index}`,
          name: `Project ${index}`,
          permission: "ask" as const,
          memoryEnabled: true,
          hasFolder: true,
          isManagedWorktree: false,
          createdAt: new Date(BASE_TIMESTAMP).toISOString(),
          updatedAt: new Date(BASE_TIMESTAMP + 60_000).toISOString(),
          revision: `rev_workspace-${index}`,
          repository: { canonicalKey: "github.com/example/aiden", relativePath: "" },
        })),
        bots: [],
      }),
    },
  });

  const handler = createAidenRemoteRequestHandler({
    instanceId: "instance-wire-budget",
    displayName: () => "Wire Budget Host",
    appVersion: "0.73.0",
    devices: {
      acquireDeviceAuthorization: () => () => undefined,
      authenticate: async (credential) =>
        credential === AUTH_TOKEN
          ? {
              id: "device-wire-budget",
              type: "mac" as const,
              revoked: false,
              capabilities: new Set([
                "chat:read",
                "chat:write",
                "workspace:read",
                "host:events",
              ] as const),
            }
          : null,
    },
    pairing: {
      exchange: async () => {
        throw new Error("unused");
      },
    },
    chats,
    streams,
    hostFeed,
    connectionMode: () => "lan",
    now: () => BASE_TIMESTAMP,
    log: () => undefined,
  });

  const server = createServer(handler);
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address();
  if (!address || typeof address === "string") {
    throw new Error("wire-budget server failed to bind");
  }

  return {
    baseUrl: `http://127.0.0.1:${address.port}/api/aiden/v1`,
    streams,
    close: async () => {
      hostFeed.close();
      server.closeAllConnections();
      await new Promise<void>((resolve, reject) => {
        server.close((error) => (error ? reject(error) : resolve()));
      });
    },
  };
}

const recordedScenarios: WireBudgetScenarioReport[] = [];

after(async () => {
  const reportPath = process.env.AIDEN_WIRE_BUDGET_REPORT?.trim();
  if (!reportPath) return;
  const sorted = [...recordedScenarios].sort((a, b) => a.id.localeCompare(b.id));
  const report: WireBudgetReport = { version: 1, scenarios: sorted };
  await mkdir(path.dirname(reportPath), { recursive: true });
  await writeFile(reportPath, `${JSON.stringify(report, null, 2)}\n`, "utf8");
});

test("assertWireBudget fails when raw or gzipped bytes exceed configured ceilings", () => {
  assert.throws(
    () =>
      assertWireBudget({
        id: "over-raw",
        label: "Over raw ceiling",
        rawBytes: 1_001,
        gzipBytes: 400,
        maxRawBytes: 1_000,
        maxGzipBytes: 500,
      }),
    /raw wire payload 1001 B exceeds budget 1000 B/u,
  );
  assert.throws(
    () =>
      assertWireBudget({
        id: "over-gzip",
        label: "Over gzip ceiling",
        rawBytes: 900,
        gzipBytes: 501,
        maxRawBytes: 1_000,
        maxGzipBytes: 500,
      }),
    /gzipped wire payload 501 B exceeds budget 500 B/u,
  );
});

test("HTTP and SSE remote wire payloads stay within raw UTF-8 and gzipped byte budgets", async () => {
  const app = await createWireBudgetServer();
  try {
    // 1. Chat summary page (50 chats)
    const summaryResponse = await readHttpText(`${app.baseUrl}/chat-summaries?limit=50`);
    assert.equal(summaryResponse.status, 200);
    const summarySizes = measureWirePayload(summaryResponse.body);
    const summaryReport: WireBudgetScenarioReport = {
      id: "chat-summary-page",
      label: "GET /chat-summaries?limit=50 (50 summaries)",
      rawBytes: summarySizes.rawBytes,
      gzipBytes: summarySizes.gzipBytes,
      maxRawBytes: 22_000,
      maxGzipBytes: 3_600,
    };
    recordedScenarios.push(summaryReport);
    assertWireBudget(summaryReport);

    // 2. Bounded chat snapshot (40 messages)
    const snapshotResponse = await readHttpText(`${app.baseUrl}/chats/chat-01`);
    assert.equal(snapshotResponse.status, 200);
    const snapshotSizes = measureWirePayload(snapshotResponse.body);
    const snapshotReport: WireBudgetScenarioReport = {
      id: "bounded-chat-snapshot",
      label: "GET /chats/chat-01 (40 messages)",
      rawBytes: snapshotSizes.rawBytes,
      gzipBytes: snapshotSizes.gzipBytes,
      maxRawBytes: 10_000,
      maxGzipBytes: 1_200,
    };
    recordedScenarios.push(snapshotReport);
    assertWireBudget(snapshotReport);

    // 3. Host feed initial SSE snapshot (25 chats + 4 workspaces)
    const feedResponse = await readSseUntil(
      `${app.baseUrl}/host/events`,
      (text) => text.includes("event: snapshot\n") && text.includes("\n\n"),
    );
    assert.equal(feedResponse.status, 200);
    const feedSizes = measureWirePayload(feedResponse.body);
    const feedReport: WireBudgetScenarioReport = {
      id: "host-feed-snapshot",
      label: "GET /host/events (initial snapshot)",
      rawBytes: feedSizes.rawBytes,
      gzipBytes: feedSizes.gzipBytes,
      maxRawBytes: 9_500,
      maxGzipBytes: 1_400,
    };
    recordedScenarios.push(feedReport);
    assertWireBudget(feedReport);

    // 4. Live SSE stream frames (deltas, reasoning, tool call/result, done)
    const streamId = "stream-wire-budget-1";
    const owner = app.streams.create("device-wire-budget", streamId, "chat-01", "turn-1");
    for (let index = 1; index <= 20; index += 1) {
      owner.owner.send("chat:reasoning-delta", {
        streamId,
        delta: `Checking wire frame ${index}. `,
      });
    }
    owner.owner.send("chat:tool", { streamId, phase: "call", toolName: "read_file" });
    owner.owner.send("chat:tool", { streamId, phase: "result", toolName: "read_file" });
    for (let index = 1; index <= 25; index += 1) {
      owner.owner.send("chat:delta", {
        streamId,
        delta: `Chunk ${index}: deterministic remote response text. `,
      });
    }
    owner.owner.send("chat:done", {
      streamId,
      chat: {
        messages: [{ id: "assistant-wire-budget-1", role: "assistant" }],
      },
    });

    const sseResponse = await readSseUntil(
      `${app.baseUrl}/streams/${streamId}/events`,
      (text) => text.includes("event: done\n") || text.includes('"type":"done"'),
    );
    assert.equal(sseResponse.status, 200);
    assert.ok(sseResponse.body.includes("assistant-wire-budget-1"));
    const sseSizes = measureWirePayload(sseResponse.body);
    const sseReport: WireBudgetScenarioReport = {
      id: "live-sse-stream-frames",
      label: "GET /streams/:id/events (48 SSE frames)",
      rawBytes: sseSizes.rawBytes,
      gzipBytes: sseSizes.gzipBytes,
      maxRawBytes: 4_500,
      maxGzipBytes: 900,
    };
    recordedScenarios.push(sseReport);
    assertWireBudget(sseReport);
  } finally {
    await app.close();
  }
});
