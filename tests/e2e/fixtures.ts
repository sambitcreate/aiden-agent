import { type ElectronApplication, type Locator, type Page } from "@playwright/test";
import playwrightTest from "@playwright/test";
import type * as PlaywrightTestModule from "@playwright/test";
import { execFile, type ChildProcess } from "node:child_process";
import { access, mkdtemp, mkdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import {
  createServer,
  type IncomingHttpHeaders,
  type IncomingMessage,
  type Server,
} from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { describeStuckShutdown } from "../../scripts/e2e-shutdown-diagnostics.mjs";
import { patchElectronEvaluate } from "./electron-evaluate";
import { startFakeOpenRouter, type FakeOpenRouter } from "./fake-openrouter";

export const REPOSITORY_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

export async function expectSquircleButtons(page: Page): Promise<void> {
  const actions = page.locator('button, [role="button"], [data-slot="button"]');
  const failures = await actions.evaluateAll((elements) =>
    elements
      .filter((element) => {
        if (["switch", "radio", "checkbox"].includes(element.getAttribute("role") ?? ""))
          return false;
        if (["circle", "flush"].includes(element.getAttribute("data-shape") ?? "")) return false;
        if (!element.getClientRects().length) return false;
        const style = getComputedStyle(element);
        if (element.parentElement?.classList.contains("squircle-action-group")) {
          const first = element === element.parentElement.firstElementChild;
          const last = element === element.parentElement.lastElementChild;
          return (
            style.getPropertyValue("corner-shape") !== "squircle" ||
            style.borderStartStartRadius !== (first ? "16px" : "0px") ||
            style.borderEndStartRadius !== (first ? "16px" : "0px") ||
            style.borderStartEndRadius !== (last ? "16px" : "0px") ||
            style.borderEndEndRadius !== (last ? "16px" : "0px")
          );
        }
        return (
          style.getPropertyValue("corner-shape") !== "squircle" ||
          style.borderTopLeftRadius !== "16px"
        );
      })
      .map((element) => element.getAttribute("aria-label") ?? element.textContent?.trim()),
  );
  playwrightTest.expect(failures).toEqual([]);
}

export const LM_STUDIO_PROVIDER_ID = "custom:lmstudio";
export const E2E_MODEL_ID = "aiden-e2e-vision";
export const E2E_MODEL_DISPLAY_NAME = "Aiden E2E Vision";
export const E2E_PROFILE_NAME = "E2E Local User";
export const E2E_ASSISTANT_RESPONSE = "Deterministic E2E response received.";
export const E2E_WORKSPACE_ID = "aiden-e2e-workspace";
export const LIVE_LM_STUDIO_ACCEPTANCE = process.env.AIDEN_E2E_LIVE_LMSTUDIO === "1";

// Playwright's config loader currently resolves its test package through the
// CommonJS condition in this ESM repository. The default runtime object carries
// the named APIs; this module-type assertion keeps every destructured API strict.
const {
  _electron: electron,
  expect,
  test: base,
} = playwrightTest as unknown as typeof PlaywrightTestModule;

const MAX_REQUEST_BYTES = 16 * 1024 * 1024;
const PROCESS_EXIT_TIMEOUT_MS = 10_000;
// Production shutdown owns sequential bounded drains for foreground generation
// (6s), subagents (5s), an optional packaged-soak receipt (5s), and remaining
// service cleanup. Hosted macOS runners can reach those bounds under load even
// when Electron exits cleanly, so keep the harness bound above their aggregate.
const ELECTRON_EXIT_TIMEOUT_MS = 35_000;
const EXITED_PROCESS_REAP_MS = 1_000;
const DEFAULT_LIVE_LM_STUDIO_BASE_URL = "http://127.0.0.1:1234/v1";
const DEFAULT_LM_STUDIO_ORIGIN = new URL(DEFAULT_LIVE_LM_STUDIO_BASE_URL).origin;
const LM_STUDIO_REDIRECT_ENV = "AIDEN_E2E_LMSTUDIO_REDIRECT_ORIGIN";
const ELECTRON_TEST_BOOTSTRAP = path.join(
  REPOSITORY_ROOT,
  "tests",
  "e2e",
  "electron-test-bootstrap.cjs",
);
const APP_ENV_PASSTHROUGH = [
  "LANG",
  "LC_ALL",
  "LC_CTYPE",
  "LOGNAME",
  "PATH",
  "SHELL",
  "TEMP",
  "TMP",
  "TMPDIR",
  "TZ",
  "USER",
] as const;
const LINUX_DISPLAY_ENV_PASSTHROUGH = [
  "DISPLAY",
  "WAYLAND_DISPLAY",
  "XAUTHORITY",
  "XDG_RUNTIME_DIR",
  "XDG_SESSION_TYPE",
] as const;
const PI_AMBIENT_AUTH_ENV_NAMES = new Set([
  "AWS_ACCESS_KEY_ID",
  "AWS_BEARER_TOKEN_BEDROCK",
  "AWS_CONTAINER_CREDENTIALS_FULL_URI",
  "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
  "AWS_PROFILE",
  "AWS_SECRET_ACCESS_KEY",
  "AWS_WEB_IDENTITY_TOKEN_FILE",
  "GCLOUD_PROJECT",
  "GOOGLE_APPLICATION_CREDENTIALS",
  "GOOGLE_CLOUD_API_KEY",
  "GOOGLE_CLOUD_LOCATION",
  "GOOGLE_CLOUD_PROJECT",
]);
const OS_INJECTED_ENV_NAMES = new Set([
  "__CF_USER_TEXT_ENCODING",
  // Chromium/GTK add these inside the launched Linux process even when they
  // are absent from electron.launch's explicit environment.
  ...(process.platform === "linux"
    ? ["CHROME_DESKTOP", "DBUS_SESSION_BUS_ADDRESS", "FC_FONTATIONS", "GDK_BACKEND", "NO_AT_BRIDGE"]
    : []),
]);
const CREDENTIAL_ENV_NAME =
  /(?:^|_)(?:API_KEY|ACCESS_KEY(?:_ID)?|TOKEN|CREDENTIALS?|SECRET(?:_ACCESS)?_KEY|PASSWORD)$/u;

export type PortableConfigSeed = "empty" | "lmstudio";

export type CapturedLmStudioRequest = {
  method: string;
  url: string;
  headers: IncomingHttpHeaders;
  body: unknown;
};

export type LmStudioEndpoint = {
  baseUrl: string;
  live: boolean;
  requests: CapturedLmStudioRequest[];
  holdCompletions?: () => void;
  releaseCompletions?: () => void;
  /** Exact prompt-matched scripts, available only on the disposable deterministic model. */
  enqueueToolScenario?: (scenario: DeterministicToolScenario) => DeterministicToolScenarioState;
  /**
   * Answers the agent completion whose prompt contains `prompt` with a reply
   * the test streams one delta at a time, available only on the deterministic model.
   */
  enqueueStreamedReply?: (prompt: string) => StreamedReplyController;
  /**
   * Turns away the next `count` agent completions whose prompt contains
   * `prompt` with `429` and these headers, as a provider at its rate limit
   * does, available only on the deterministic model.
   */
  rateLimitCompletions?: (prompt: string, count: number, headers: Record<string, string>) => void;
  /**
   * Fails the next `count` agent completions whose prompt contains `prompt`
   * with `status`: a server error as a provider having a bad moment sends, or
   * a client error such as a rejected key. Deterministic model only.
   */
  failCompletions?: (prompt: string, count: number, status: number) => void;
  /**
   * Answers the agent completions of the conversation that contains `prompt`
   * with these parts in order, each ending at the model's output limit, with a
   * dropped connection, or normally. Deterministic model only.
   */
  cutOffCompletions?: (prompt: string, parts: readonly CutOffCompletionPart[]) => void;
  /**
   * Answers every tool-free completion whose latest user message contains
   * `prompt` with `text`: a side call such as a goal review, which a model
   * without a prompt cache sends as an isolated request. With `times`, the
   * answer is used that many times and then the next one for the prompt
   * applies. Deterministic model only.
   */
  answerToolFreeCompletions?: (prompt: string, text: string, options?: { times?: number }) => void;
};

export type CutOffCompletionPart = { text: string; end: "length" | "drop" | "stop" };

export type StreamedReplyController = {
  /** Sends one content delta, or buffers it until the completion request arrives. */
  push: (text: string) => void;
  pushDelta: (delta: Record<string, unknown>) => void;
  /** Completes this model message so the agent can settle or execute its tool call. */
  finish: (reason?: "stop" | "tool_calls") => void;
};

export type DeterministicToolScenario = {
  prompt: string;
  calls: ReadonlyArray<{ name: string; arguments: Record<string, unknown> }>;
  finalText: string;
};
export type DeterministicToolScenarioState = {
  issuedToolNames: string[];
  results: Array<{ name: string; content: unknown }>;
  completed: boolean;
  error?: string;
};

export type AidenE2e = {
  app: ElectronApplication;
  page: Page;
  userDataDir: string;
  configDir: string;
  rootDir: string;
  workspaceDir: string;
  lmStudio: LmStudioEndpoint;
  /** Present only when the spec opts into the fake OpenRouter. */
  openRouter?: FakeOpenRouter;
  /** Relaunches the app; `appEnvironment` replaces the test's extra app environment. */
  relaunch: (
    afterClose?: () => Promise<void>,
    appEnvironment?: Record<string, string>,
  ) => Promise<Page>;
};

type AidenE2eOptions = {
  portableConfigSeed: PortableConfigSeed;
  /**
   * Seeds a full-access workspace. A string names it and its folder (default
   * "Aiden E2E workspace" in `workspace/`); a list seeds one per name, the first
   * being `workspaceDir`.
   */
  workspaceSeed: boolean | string | readonly string[];
  /** Extra variables for the app process, such as experimental feature flags. */
  appEnvironment: Record<string, string>;
  /** Extra test-only Chromium switches for the app process, before the app path. */
  appArgs: string[];
  /**
   * Routes OpenRouter to a loopback fake and provides a test-only image-generation
   * key via env (the image registry never reads the chat OPENROUTER_API_KEY).
   */
  fakeOpenRouter: boolean;
  /**
   * macOS only: gives the isolated HOME its own unlocked default keychain, so the
   * real Bot store can write its rollback authority without touching the
   * developer's login keychain or changing production secure-storage policy.
   */
  isolatedKeychain: boolean;
  /**
   * Display names for the mock LM Studio catalog. The first renames the
   * deterministic model (its id and scripts are unchanged); the rest are
   * listed but never answer. Used by the README hero capture.
   */
  lmStudioCatalog: readonly string[] | undefined;
};

type MockLmStudio = LmStudioEndpoint & {
  server: Server;
};

async function assertBuiltElectronApp(): Promise<void> {
  try {
    await Promise.all([
      access(path.join(REPOSITORY_ROOT, "build", "main", "index.js")),
      access(path.join(REPOSITORY_ROOT, "build", "renderer", "main-window.html")),
    ]);
  } catch {
    throw new Error("Electron bundles are missing. Run `npm run build` before Playwright.");
  }
}

function resolveLiveLmStudioBaseUrl(): string {
  const input = process.env.AIDEN_E2E_LMSTUDIO_BASE_URL?.trim() || DEFAULT_LIVE_LM_STUDIO_BASE_URL;
  const url = new URL(input);
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    throw new Error("AIDEN_E2E_LMSTUDIO_BASE_URL must use HTTP or HTTPS.");
  }
  url.pathname = url.pathname.replace(/\/+$/u, "");
  url.search = "";
  url.hash = "";
  return url.toString().replace(/\/$/u, "");
}

async function readJsonBody(request: IncomingMessage): Promise<unknown> {
  const chunks: Buffer[] = [];
  let total = 0;
  for await (const chunk of request) {
    total += chunk.length;
    if (total > MAX_REQUEST_BYTES) {
      throw new Error(`E2E model request exceeded ${MAX_REQUEST_BYTES} bytes.`);
    }
    chunks.push(chunk);
  }
  const text = Buffer.concat(chunks).toString("utf8");
  return text ? (JSON.parse(text) as unknown) : null;
}

function writeJson(response: import("node:http").ServerResponse, value: unknown): void {
  response.writeHead(200, {
    "cache-control": "no-store",
    "content-type": "application/json; charset=utf-8",
  });
  response.end(JSON.stringify(value));
}

function writeCompletion(
  response: import("node:http").ServerResponse,
  reply: { text: string } | { id: string; name: string; arguments: Record<string, unknown> } = {
    text: E2E_ASSISTANT_RESPONSE,
  },
  hold?: (finish: () => void) => void,
): void {
  const common = {
    id: "chatcmpl-aiden-e2e",
    object: "chat.completion.chunk",
    created: 0,
    model: E2E_MODEL_ID,
  };
  response.writeHead(200, {
    "cache-control": "no-store",
    "content-type": "text/event-stream; charset=utf-8",
  });
  response.write(
    `data: ${JSON.stringify({
      ...common,
      choices: [
        {
          index: 0,
          delta:
            "text" in reply
              ? { role: "assistant", content: reply.text }
              : {
                  role: "assistant",
                  tool_calls: [
                    {
                      index: 0,
                      id: reply.id,
                      type: "function",
                      function: { name: reply.name, arguments: JSON.stringify(reply.arguments) },
                    },
                  ],
                },
          finish_reason: null,
        },
      ],
    })}\n\n`,
  );
  const finish = () => {
    response.write(
      `data: ${JSON.stringify({
        ...common,
        choices: [{ index: 0, delta: {}, finish_reason: "text" in reply ? "stop" : "tool_calls" }],
      })}\n\n`,
    );
    response.end("data: [DONE]\n\n");
  };
  if (hold) hold(finish);
  else finish();
}

type StreamedReply = {
  prompt: string;
  pending: Record<string, unknown>[];
  finishReason?: "stop" | "tool_calls";
  response?: import("node:http").ServerResponse;
};

function streamedChunk(delta: Record<string, unknown>, finishReason: string | null): string {
  return `data: ${JSON.stringify({
    id: "chatcmpl-aiden-e2e-stream",
    object: "chat.completion.chunk",
    created: 0,
    model: E2E_MODEL_ID,
    choices: [{ index: 0, delta, finish_reason: finishReason }],
  })}\n\n`;
}

function flushStreamedReply(reply: StreamedReply): void {
  const response = reply.response;
  if (!response || response.writableEnded) return;
  for (const delta of reply.pending.splice(0)) response.write(streamedChunk(delta, null));
  if (reply.finishReason) {
    response.write(streamedChunk({}, reply.finishReason));
    response.end("data: [DONE]\n\n");
  }
}

async function startMockLmStudio(catalog?: readonly string[]): Promise<MockLmStudio> {
  const requests: CapturedLmStudioRequest[] = [];
  const streamedReplies: StreamedReply[] = [];
  const toolFreeAnswers: Array<{ prompt: string; text: string; remaining?: number }> = [];
  const enqueueStreamedReply = (prompt: string): StreamedReplyController => {
    if (!prompt.trim() || streamedReplies.some((reply) => reply.prompt === prompt)) {
      throw new Error("A streamed reply needs a unique, non-empty prompt.");
    }
    const reply: StreamedReply = { prompt, pending: [] };
    streamedReplies.push(reply);
    const pushDelta = (delta: Record<string, unknown>) => {
      reply.pending.push(delta);
      flushStreamedReply(reply);
    };
    return {
      push: (text) => pushDelta({ content: text }),
      pushDelta,
      finish: (reason = "stop") => {
        reply.finishReason = reason;
        flushStreamedReply(reply);
      },
    };
  };
  let holding = false;
  const held = new Set<() => void>();
  const rateLimits: Array<{ prompt: string; remaining: number; headers: Record<string, string> }> =
    [];
  const serverFailures: Array<{ prompt: string; remaining: number; status: number }> = [];
  const cutOffScripts: Array<{ prompt: string; parts: CutOffCompletionPart[] }> = [];
  const scenarios: Array<{
    script: DeterministicToolScenario;
    state: DeterministicToolScenarioState;
    id: string;
  }> = [];
  const enqueueToolScenario = (
    scenario: DeterministicToolScenario,
  ): DeterministicToolScenarioState => {
    if (!scenario.prompt.trim() || scenario.calls.length > 16 || scenarios.length >= 8) {
      throw new Error(
        "A deterministic tool scenario needs a unique prompt and 0–16 calls; at most 8 scenarios may be queued.",
      );
    }
    if (scenarios.some(({ script }) => script.prompt === scenario.prompt))
      throw new Error("A deterministic tool scenario prompt must be unique.");
    const state: DeterministicToolScenarioState = {
      issuedToolNames: [],
      results: [],
      completed: false,
    };
    scenarios.push({
      script: structuredClone(scenario),
      state,
      id: `aiden-e2e-script-${scenarios.length}`,
    });
    return state;
  };
  const nativeModel = {
    key: E2E_MODEL_ID,
    display_name: catalog?.[0] ?? E2E_MODEL_DISPLAY_NAME,
    type: "llm",
    state: "loaded",
    loaded_instances: [{ id: "aiden-e2e-loaded-instance" }],
    capabilities: {
      vision: true,
      trained_for_tool_use: true,
      reasoning: false,
    },
    max_context_length: 32_768,
    params_string: "1B",
    quantization: { name: "Q4_K_M" },
  };
  const listedModels = [
    nativeModel,
    ...(catalog ?? []).slice(1).map((display_name) => ({
      ...nativeModel,
      key: display_name.toLowerCase().replace(/[^a-z0-9.]+/gu, "-"),
      display_name,
      state: "not-loaded",
      loaded_instances: [],
    })),
  ];
  const server = createServer(async (request, response) => {
    const method = request.method ?? "GET";
    const url = request.url ?? "/";
    try {
      if (method === "GET" && url === "/api/v1/models") {
        requests.push({ method, url, headers: { ...request.headers }, body: null });
        writeJson(response, { models: listedModels });
        return;
      }
      if (method === "GET" && url === "/api/v0/models") {
        requests.push({ method, url, headers: { ...request.headers }, body: null });
        writeJson(response, { data: listedModels.map(({ key, state }) => ({ id: key, state })) });
        return;
      }
      if (method === "GET" && url === "/v1/models") {
        requests.push({ method, url, headers: { ...request.headers }, body: null });
        writeJson(response, { data: listedModels.map(({ key }) => ({ id: key, type: "llm" })) });
        return;
      }
      if (method === "POST" && url === "/v1/chat/completions") {
        const body = await readJsonBody(request);
        requests.push({ method, url, headers: { ...request.headers }, body });
        const sendCompletion = (
          reply:
            | { text: string }
            | { id: string; name: string; arguments: Record<string, unknown> } = {
            text: E2E_ASSISTANT_RESPONSE,
          },
        ) =>
          writeCompletion(
            response,
            reply,
            holding
              ? (finish) => {
                  held.add(finish);
                  response.once("close", () => held.delete(finish));
                }
              : undefined,
          );
        const completion = body as {
          messages?: Array<{ role?: string; content?: unknown; tool_call_id?: string }>;
          tools?: Array<{ function?: { name?: string; description?: string } }>;
        } | null;
        // pi-ai forwards tool-result images as a follow-up user message, and
        // Aiden follows a prompt with hidden host messages (a chat state
        // update, a turn note); none of those is the user's prompt.
        const hostCarrier = (content: unknown) => {
          const text = typeof content === "string" ? content : JSON.stringify(content ?? "");
          return (
            text.includes("Attached image(s) from tool result:") ||
            /^(?:\[\{"type":"text","text":")?<(?:state_update|turn_note)>/u.test(text)
          );
        };
        const latestUser = [...(completion?.messages ?? [])]
          .reverse()
          .find(({ role, content }) => role === "user" && !hostCarrier(content));
        const userText =
          typeof latestUser?.content === "string"
            ? latestUser.content
            : JSON.stringify(latestUser?.content ?? "");
        const toolFree = completion?.tools?.length
          ? undefined
          : toolFreeAnswers.find((answer) => userText.includes(answer.prompt));
        if (toolFree) {
          if (toolFree.remaining !== undefined && --toolFree.remaining <= 0)
            toolFreeAnswers.splice(toolFreeAnswers.indexOf(toolFree), 1);
          sendCompletion({ text: toolFree.text });
          return;
        }
        const rateLimit = completion?.tools?.length
          ? rateLimits.find((limit) => limit.remaining > 0 && userText.includes(limit.prompt))
          : undefined;
        if (rateLimit) {
          rateLimit.remaining -= 1;
          response.writeHead(429, {
            ...rateLimit.headers,
            "content-type": "application/json; charset=utf-8",
          });
          response.end(
            JSON.stringify({
              error: { message: "Rate limit reached for requests", type: "rate_limit_exceeded" },
            }),
          );
          return;
        }
        const serverFailure = completion?.tools?.length
          ? serverFailures.find(
              (failure) => failure.remaining > 0 && userText.includes(failure.prompt),
            )
          : undefined;
        if (serverFailure) {
          serverFailure.remaining -= 1;
          response.writeHead(serverFailure.status, {
            "content-type": "application/json; charset=utf-8",
          });
          response.end(
            JSON.stringify({
              error: { message: "The fixture turned this request away", type: "fixture_error" },
            }),
          );
          return;
        }
        // A continuation's latest user message is Aiden's request to continue,
        // so a cut-off script follows the whole conversation, not that message.
        const conversation = JSON.stringify(
          (completion?.messages ?? [])
            .filter(({ role }) => role === "user")
            .map(({ content }) => content),
        );
        const cutOff = completion?.tools?.length
          ? cutOffScripts.find(
              (script) => script.parts.length > 0 && conversation.includes(script.prompt),
            )
          : undefined;
        if (cutOff) {
          const part = cutOff.parts.shift()!;
          response.writeHead(200, {
            "cache-control": "no-store",
            "content-type": "text/event-stream; charset=utf-8",
          });
          response.write(streamedChunk({ role: "assistant", content: part.text }, null));
          if (part.end === "drop") {
            // Let the text reach the client before the connection goes away.
            setTimeout(() => response.destroy(), 100);
            return;
          }
          response.write(streamedChunk({}, part.end));
          response.end("data: [DONE]\n\n");
          return;
        }
        const streamed = streamedReplies.find(
          (reply) => !reply.response && userText.includes(reply.prompt),
        );
        if (streamed && completion?.tools?.length) {
          streamed.response = response;
          response.writeHead(200, {
            "cache-control": "no-store",
            "content-type": "text/event-stream; charset=utf-8",
          });
          response.write(streamedChunk({ role: "assistant", content: "" }, null));
          flushStreamedReply(streamed);
          return;
        }
        const scenario = scenarios.find(({ script }) => userText.includes(script.prompt));
        // A title request can quote the prompt but has no tool definitions. Only
        // the agent completion with its actual available schema consumes a script.
        if (scenario && completion?.tools?.length) {
          const { script, state, id } = scenario;
          const results = new Map(
            (completion.messages ?? [])
              .filter(
                ({ role, tool_call_id }) => role === "tool" && tool_call_id?.startsWith(`${id}-`),
              )
              .map((message) => [message.tool_call_id!, message.content]),
          );
          let next = 0;
          while (next < script.calls.length && results.has(`${id}-${next}`)) next += 1;
          state.results = script.calls
            .slice(0, next)
            .map((call, index) => ({ name: call.name, content: results.get(`${id}-${index}`) }));
          if (next === script.calls.length) {
            state.completed = true;
            sendCompletion({ text: script.finalText });
            return;
          }
          const call = script.calls[next]!;
          if (!completion.tools.some((tool) => tool.function?.name === call.name)) {
            // A tool held back until loaded: load it first, as a real model
            // does from the `load_tools` catalog, then make the scripted call.
            const loadId = `${id}-load-${next}`;
            const catalog =
              completion.tools.find((tool) => tool.function?.name === "load_tools")?.function
                ?.description ?? "";
            const loaded = (completion.messages ?? []).some(
              ({ role, tool_call_id }) => role === "tool" && tool_call_id === loadId,
            );
            if (!loaded && catalog.includes(`- ${call.name}:`)) {
              sendCompletion({ id: loadId, name: "load_tools", arguments: { names: [call.name] } });
              return;
            }
            state.error = `The real generation did not advertise required tool ${call.name}.`;
            sendCompletion({ text: state.error });
            return;
          }
          // Correlate progress with returned call IDs so a retried request cannot
          // skip a browser action or consume a second queued scenario.
          if (state.issuedToolNames.length === next) state.issuedToolNames.push(call.name);
          sendCompletion({ id: `${id}-${next}`, ...call });
          return;
        }
        sendCompletion();
        return;
      }
      response.writeHead(404, { "content-type": "application/json; charset=utf-8" });
      response.end(JSON.stringify({ error: { message: `Unhandled E2E route: ${method} ${url}` } }));
    } catch (error) {
      if (!response.headersSent) {
        response.writeHead(500, { "content-type": "application/json; charset=utf-8" });
      }
      response.end(
        JSON.stringify({
          error: { message: error instanceof Error ? error.message : String(error) },
        }),
      );
    }
  });
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      server.off("error", reject);
      resolve();
    });
  });
  const address = server.address() as AddressInfo | null;
  if (!address) throw new Error("The deterministic LM Studio server did not bind a TCP port.");
  return {
    baseUrl: `http://127.0.0.1:${address.port}/v1`,
    live: false,
    requests,
    holdCompletions: () => {
      holding = true;
    },
    releaseCompletions: () => {
      holding = false;
      for (const finish of held) finish();
      held.clear();
    },
    enqueueToolScenario,
    enqueueStreamedReply,
    answerToolFreeCompletions: (prompt: string, text: string, options?: { times?: number }) => {
      if (!prompt.trim()) throw new Error("A tool-free answer needs a prompt to match.");
      if (options?.times !== undefined && (!Number.isInteger(options.times) || options.times < 1))
        throw new Error("times must be a positive count.");
      toolFreeAnswers.push({
        prompt,
        text,
        ...(options?.times !== undefined ? { remaining: options.times } : {}),
      });
    },
    rateLimitCompletions: (prompt, count, headers) => {
      if (!prompt.trim() || !Number.isInteger(count) || count < 1)
        throw new Error("A rate limit needs a prompt and a positive count.");
      rateLimits.push({ prompt, remaining: count, headers: { ...headers } });
    },
    failCompletions: (prompt, count, status) => {
      if (
        !prompt.trim() ||
        !Number.isInteger(count) ||
        count < 1 ||
        status < 400 ||
        status === 429
      ) {
        throw new Error(
          "A failure needs a prompt, a positive count and a 4xx (not 429) or 5xx status.",
        );
      }
      serverFailures.push({ prompt, remaining: count, status });
    },
    cutOffCompletions: (prompt, parts) => {
      if (
        !prompt.trim() ||
        parts.length === 0 ||
        cutOffScripts.some((script) => script.prompt === prompt)
      ) {
        throw new Error("A cut-off script needs a unique prompt and at least one part.");
      }
      cutOffScripts.push({ prompt, parts: parts.map((part) => ({ ...part })) });
    },
    server,
  };
}

async function closeMockLmStudio(mock: MockLmStudio): Promise<void> {
  const closed = new Promise<void>((resolve, reject) => {
    mock.server.close((error) => (error ? reject(error) : resolve()));
  });
  mock.server.closeAllConnections();
  await withTimeout(closed, "deterministic LM Studio server shutdown", PROCESS_EXIT_TIMEOUT_MS);
}

export function isolatedAppEnvironment(): Record<string, string> {
  const environment: Record<string, string> = {};
  const passthrough =
    process.platform === "linux"
      ? [...APP_ENV_PASSTHROUGH, ...LINUX_DISPLAY_ENV_PASSTHROUGH]
      : APP_ENV_PASSTHROUGH;
  for (const key of passthrough) {
    const value = process.env[key];
    if (value !== undefined) environment[key] = value;
  }
  return environment;
}

async function writePrivateJson(filePath: string, value: unknown): Promise<void> {
  await writeFile(filePath, `${JSON.stringify(value, null, 2)}\n`, {
    encoding: "utf8",
    mode: 0o600,
  });
}

async function seedPortableConfig(
  configDir: string,
  baseUrl: string,
  seed: PortableConfigSeed,
): Promise<void> {
  await writePrivateJson(path.join(configDir, "config.json"), {
    providers:
      seed === "lmstudio"
        ? [
            {
              id: LM_STUDIO_PROVIDER_ID,
              kind: "openai",
              label: "LM Studio (local)",
              baseUrl,
              needsKey: false,
              deployment: "local",
            },
          ]
        : [],
    providerIdAliases: {},
    mcpServers: [],
    skills: [],
  });
}

async function seedWorkspace(
  userDataDir: string,
  workspaceDir: string,
  name = "Aiden E2E workspace",
  extraNames: readonly string[] = [],
): Promise<void> {
  const now = Date.now();
  const extras = await Promise.all(
    extraNames.map(async (extraName, index) => {
      const folderPath = path.join(path.dirname(workspaceDir), extraName);
      await mkdir(folderPath, { recursive: true, mode: 0o700 });
      return {
        id: `${E2E_WORKSPACE_ID}-${index + 2}`,
        name: extraName,
        folderPath,
        permission: "full",
        createdAt: now,
        updatedAt: now,
      };
    }),
  );
  await writePrivateJson(path.join(userDataDir, "config.json"), {
    workspaces: [
      {
        id: E2E_WORKSPACE_ID,
        name,
        folderPath: workspaceDir,
        permission: "full",
        createdAt: now,
        updatedAt: now,
      },
      ...extras,
    ],
    seeded: true,
    aidenDirMigratedAt: now,
  });
}

/** Wait for the one main window without assuming its initial route or title. */
export async function firstAidenWindow(
  app: ElectronApplication,
  rawEvaluate?: ElectronApplication["evaluate"],
): Promise<Page> {
  let page = app.windows()[0];
  if (!page) {
    try {
      page = await app.firstWindow();
    } catch (error) {
      throw await withStartupMilestones(app, error, rawEvaluate);
    }
  }
  await page.waitForLoadState("domcontentloaded");
  await expect(page.locator("body")).toBeVisible();
  // Wait for main-process startup reconciliation (openProcessStartupIpcAdmission)
  // via a zero-side-effect IPC read so tests never mutate workspaces or invoke
  // ElectronApplication.evaluate while main is still dynamically importing
  // startup ESM chunks (which triggers V8's "Promise was collected" inspector
  // failure on macOS).
  await page.evaluate(async () => {
    const api = (window as { aidenAPI?: { nativeTheme?: { getInfo?: () => Promise<unknown> } } })
      .aidenAPI;
    if (api?.nativeTheme?.getInfo) {
      await api.nativeTheme.getInfo();
    }
  });
  return page;
}

type StartupMilestones = Record<
  "willFinishLaunching" | "nativeReady" | "playwrightRun",
  number | null
>;

/**
 * Name the startup step a launch that opened no window stopped at, from the
 * milestones electron-test-bootstrap.cjs records: whether Electron's native
 * will-finish-launching and ready events arrived, and when Playwright released
 * the held "ready" to Aiden.
 */
async function withStartupMilestones(
  app: ElectronApplication,
  error: unknown,
  rawEvaluate?: ElectronApplication["evaluate"],
): Promise<unknown> {
  if (!(error instanceof Error)) return error;
  let detail: string;
  const evaluate = rawEvaluate ?? app.evaluate.bind(app);
  try {
    const milestones = await withTimeout(
      evaluate(() => ({
        ...(globalThis as unknown as { __aidenE2eStartupMilestones: StartupMilestones })
          .__aidenE2eStartupMilestones,
        now: Math.round(process.uptime() * 1000),
      })),
      "Reading Electron startup milestones",
      2_000,
    );
    const at = (value: number | null) => (value === null ? "never" : `${value} ms`);
    detail =
      `Electron startup milestones after ${milestones.now} ms: will-finish-launching ${at(milestones.willFinishLaunching)}, ` +
      `native ready ${at(milestones.nativeReady)}, Playwright run ${at(milestones.playwrightRun)}.`;
  } catch (readError) {
    detail = `Electron startup milestones could not be read: ${formatFailure(readError)}`;
  }
  error.message = `${error.message}\n${detail}`;
  return error;
}

async function assertRuntimeIsolation(
  app: ElectronApplication,
  expected: {
    userDataDir: string;
    configDir: string;
    homeDir: string;
    xdgCacheDir: string;
    xdgConfigDir: string;
    xdgDataDir: string;
    environment: Record<string, string>;
    runtimeProfile: "development" | "production";
    /** Credential names this launch deliberately provides; every other one is still forbidden. */
    allowedCredentialKeys: readonly string[];
  },
): Promise<void> {
  const runtime = await app.evaluate(({ app: electronApp }) => ({
    userDataDir: electronApp.getPath("userData"),
    sessionDataDir: electronApp.getPath("sessionData"),
    appHomeDir: electronApp.getPath("home"),
    picturesDir: electronApp.getPath("pictures"),
    configDir: process.env.AIDEN_CONFIG_DIR ?? "",
    homeDir: process.env.HOME ?? "",
    xdgCacheDir: process.env.XDG_CACHE_HOME ?? "",
    xdgConfigDir: process.env.XDG_CONFIG_HOME ?? "",
    xdgDataDir: process.env.XDG_DATA_HOME ?? "",
    runtimeProfile: process.env.AIDEN_RUNTIME_PROFILE ?? "",
    environmentKeys: Object.keys(process.env),
  }));
  const userDataDir = path.resolve(expected.userDataDir);
  const configDir = path.resolve(expected.configDir);
  const homeDir = path.resolve(expected.homeDir);
  const xdgCacheDir = path.resolve(expected.xdgCacheDir);
  const xdgConfigDir = path.resolve(expected.xdgConfigDir);
  const xdgDataDir = path.resolve(expected.xdgDataDir);
  if (path.resolve(runtime.userDataDir) !== userDataDir) {
    throw new Error(
      `Electron ignored the E2E user-data root: expected ${userDataDir}, received ${runtime.userDataDir}.`,
    );
  }
  if (path.resolve(runtime.sessionDataDir) !== userDataDir) {
    throw new Error(
      `Electron ignored the isolated session-data root: expected ${userDataDir}, received ${runtime.sessionDataDir}.`,
    );
  }
  if (path.resolve(runtime.configDir) !== configDir) {
    throw new Error(
      `Aiden ignored the E2E portable-config root: expected ${configDir}, received ${runtime.configDir}.`,
    );
  }
  if (path.resolve(runtime.homeDir) !== homeDir) {
    throw new Error(
      `The E2E app inherited the developer home: expected ${homeDir}, received ${runtime.homeDir}.`,
    );
  }
  if (path.resolve(runtime.appHomeDir) !== homeDir) {
    throw new Error(
      `Electron ignored the isolated home root: expected ${homeDir}, received ${runtime.appHomeDir}.`,
    );
  }
  // Create Images auto-saves generated images under Pictures; it must stay inside the fixture.
  if (!path.resolve(runtime.picturesDir).startsWith(`${homeDir}${path.sep}`)) {
    throw new Error(
      `Electron's Pictures folder escaped the isolated home: expected inside ${homeDir}, received ${runtime.picturesDir}.`,
    );
  }
  if (
    path.resolve(runtime.xdgCacheDir) !== xdgCacheDir ||
    path.resolve(runtime.xdgConfigDir) !== xdgConfigDir ||
    path.resolve(runtime.xdgDataDir) !== xdgDataDir
  ) {
    throw new Error("The E2E app ignored one or more isolated XDG roots.");
  }
  if (userDataDir === configDir || runtime.runtimeProfile !== expected.runtimeProfile) {
    throw new Error(
      `The E2E launch did not establish distinct ${expected.runtimeProfile} profile roots.`,
    );
  }
  const expectedEnvironmentKeys = Object.keys(expected.environment).sort();
  const runtimeEnvironmentKeys = runtime.environmentKeys
    .filter((key) => !OS_INJECTED_ENV_NAMES.has(key))
    .sort();
  if (JSON.stringify(runtimeEnvironmentKeys) !== JSON.stringify(expectedEnvironmentKeys)) {
    throw new Error(
      `The E2E app environment was not hermetic: expected ${expectedEnvironmentKeys.join(", ")}; received ${runtimeEnvironmentKeys.join(", ")}.`,
    );
  }
  const allowedKeys = new Set(expected.allowedCredentialKeys);
  const forbiddenAuthKeys = runtime.environmentKeys.filter(
    (key) =>
      !allowedKeys.has(key) &&
      (PI_AMBIENT_AUTH_ENV_NAMES.has(key) || CREDENTIAL_ENV_NAME.test(key)),
  );
  if (forbiddenAuthKeys.length > 0) {
    throw new Error(
      `The E2E app inherited ambient provider auth: ${forbiddenAuthKeys.join(", ")}.`,
    );
  }
}

/** Connect through the same local discovery and checkpoint as a first-run user. */
export async function connectOnboardingLmStudio(onboarding: Locator): Promise<void> {
  await expect(onboarding.getByRole("heading", { name: "Connect your AI" })).toBeVisible();
  const lmStudio = onboarding.getByRole("button", {
    name: /LM Studio.*Use models running in LM Studio/u,
  });
  await lmStudio.click();
  await expect(lmStudio).toHaveAttribute("aria-pressed", "true");
  await onboarding.getByRole("button", { name: /^Continue/u }).click();
  await expect(onboarding.getByRole("heading", { name: "Project folder & safety" })).toBeVisible();
}

/** Complete the 3-step first-run setup gate with the disposable keyless LM Studio connection. */
export async function finishLmStudioOnboarding(page: Page): Promise<void> {
  const onboarding = page.locator('section[aria-label="Set up Aiden"]');
  await expect(onboarding).toBeVisible();
  const continueButton = onboarding.getByRole("button", { name: /^Continue/u });
  await expect(continueButton).toBeDisabled();
  await onboarding.getByPlaceholder("Your name").fill(E2E_PROFILE_NAME);
  await continueButton.click();

  await connectOnboardingLmStudio(onboarding);
  await onboarding.getByRole("button", { name: /^Start using Aiden/u }).click();
  await expect(onboarding).toBeHidden();
  await expect(
    page.getByRole("button", {
      name: /^Selected model: .+\. Choose a model\.$/u,
    }),
  ).toBeVisible();
}

/** Finish onboarding and open the post-onboarding Capability Studio dialog from Get started. */
export async function openCapabilityStudio(page: Page): Promise<Locator> {
  await finishLmStudioOnboarding(page);
  const getStarted = page.getByRole("region", { name: "Get started" });
  await expect(getStarted).toBeVisible();
  await getStarted.getByRole("button", { name: "Explore capabilities" }).click();
  const studio = page.getByRole("dialog", { name: "Capabilities" });
  await expect(studio).toBeVisible();
  return studio;
}

/**
 * The composer's last button once nothing is running: Send (or Queue), or,
 * when Aiden Live is offered and the draft is empty, the Live button that
 * takes Send's place.
 */
export const COMPOSER_PRIMARY_NAME =
  /^(Send message|Queue message|Set up Aiden Live|Start Aiden Live)$/u;

export function composerPrimaryButton(page: Page): Locator {
  return page.getByRole("button", { name: COMPOSER_PRIMARY_NAME });
}

/**
 * Moves the new chat into a workspace with no folder. A fresh install starts
 * in No workspace, which has a hidden folder, so folder-free states need a
 * folderless workspace of their own.
 */
export async function chooseFolderlessWorkspace(page: Page, name = "Notes"): Promise<void> {
  await page.evaluate(async (workspaceName) => {
    const bridge = (
      window as unknown as {
        aidenAPI: { ipc: { invoke<T>(channel: string, ...args: unknown[]): Promise<T> } };
      }
    ).aidenAPI.ipc;
    await bridge.invoke("workspaces:create", { name: workspaceName, permission: "ask" });
  }, name);
  await page.reload();
  const picker = page.getByRole("button", { name: "Choose a workspace" });
  await picker.click();
  const option = page.getByRole("option", { name: new RegExp(`^${name}`, "u") });
  await option.click();
  await expect(picker).toHaveText(name);
  // Let the menu finish closing and the composer settle before the caller moves on.
  await expect(option).toHaveCount(0);
  await expect(page.getByText(`What should we build in ${name}?`)).toBeVisible();
  await page.locator("textarea").focus();
  await expect(page.locator("textarea")).toBeFocused();
}

/**
 * Lets the onboarding "provider added" toast leave, as a user who moves on
 * would. Sonner pins a toast for as long as the pointer rests on it, and the
 * top-center toast overlaps the floating Environment panel's browser and tab
 * controls, so a click aimed there can hover it forever. Park the pointer
 * away from it and wait for it to expire before working the panel.
 */
export async function waitForToastsToClear(page: Page): Promise<void> {
  await page.mouse.move(1, 1);
  await expect(page.locator("[data-sonner-toast]")).toHaveCount(0);
}

function withTimeout<T>(promise: Promise<T>, label: string, timeoutMs: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timeout = setTimeout(
      () => reject(new Error(`${label} timed out after ${timeoutMs} ms.`)),
      timeoutMs,
    );
    promise.then(
      (value) => {
        clearTimeout(timeout);
        resolve(value);
      },
      (error: unknown) => {
        clearTimeout(timeout);
        reject(error);
      },
    );
  });
}

function processIsAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

async function waitForProcessExit(pid: number, timeoutMs: number): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!processIsAlive(pid)) return true;
    await new Promise<void>((resolve) => setTimeout(resolve, 50));
  }
  return !processIsAlive(pid);
}

async function terminateOwnedProcess(child: ChildProcess): Promise<void> {
  const pid = child.pid;
  if (!pid || !processIsAlive(pid)) return;
  child.kill("SIGTERM");
  if (await waitForProcessExit(pid, 2_000)) return;
  child.kill("SIGKILL");
  if (!(await waitForProcessExit(pid, 2_000))) {
    throw new Error(`Test-owned Electron process ${pid} survived SIGKILL.`);
  }
}

/**
 * Close Electron and fail observably if its test-owned main process leaks.
 * `devLogPath` is the app's development dev log: a quit that never finishes
 * prints its quit records from it, with the stuck process's threads.
 */
export async function closeAiden(
  app: ElectronApplication | undefined,
  devLogPath?: string,
): Promise<void> {
  if (!app) return;
  let child: ReturnType<ElectronApplication["process"]>;
  try {
    child = app.process();
  } catch {
    // Playwright drops the process handle of an app a test crashed on purpose.
    return;
  }
  const pid = child.pid;
  let closeError: unknown;
  try {
    if (pid) {
      const closed = await Promise.race([
        app.close().then(() => true),
        waitForProcessExit(pid, ELECTRON_EXIT_TIMEOUT_MS),
      ]);
      if (!closed) {
        // Hosted runs keep only the job log, so say there where the quit stopped.
        process.stderr.write(
          `Electron PID ${pid} did not quit:\n${await describeStuckShutdown({ pid, devLogPath })}\n`,
        );
        throw new Error(`Electron shutdown timed out after ${ELECTRON_EXIT_TIMEOUT_MS} ms.`);
      }
    } else {
      await withTimeout(app.close(), "Electron shutdown", ELECTRON_EXIT_TIMEOUT_MS);
    }
  } catch (error) {
    closeError = error;
  }
  // close() can settle when Playwright's connection drops, before this
  // process has reaped the exited main PID: right after a test's own SIGKILL
  // the PID still reads alive. Give the reap a moment, not a longer shutdown.
  const leaked = Boolean(pid && !(await waitForProcessExit(pid, EXITED_PROCESS_REAP_MS)));
  if (leaked) await terminateOwnedProcess(child);
  // Playwright can miss Electron's child-process exit event on macOS even
  // after the owned main PID has already terminated. The PID is the
  // authoritative leak check; do not turn that bookkeeping timeout into a
  // false test failure when the process is verifiably gone.
  if (leaked) {
    const detail = closeError instanceof Error ? ` ${closeError.message}` : "";
    throw new Error(
      `Electron teardown did not finish cleanly${pid ? ` for PID ${pid}` : ""}.${detail}`,
    );
  }
}

export async function readJsonFile<T = unknown>(filePath: string): Promise<T> {
  return JSON.parse(await readFile(filePath, "utf8")) as T;
}

async function readOptionalJson(filePath: string): Promise<unknown | undefined> {
  try {
    return await readJsonFile(filePath);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

/** Fresh keyless profiles must contain no encrypted provider credential entries. */
export async function assertNoPersistedProviderCredentials(aiden: AidenE2e): Promise<void> {
  const providerKeys = await readOptionalJson(path.join(aiden.userDataDir, "provider-keys.json"));
  if (providerKeys !== undefined) {
    if (!providerKeys || typeof providerKeys !== "object" || Array.isArray(providerKeys)) {
      throw new Error("provider-keys.json has an unexpected shape.");
    }
    const entries = Object.keys(providerKeys);
    if (entries.length > 0) {
      throw new Error(`The keyless E2E profile persisted provider keys: ${entries.join(", ")}.`);
    }
  }

  const piCredentials = await readOptionalJson(
    path.join(aiden.userDataDir, "pi-provider-credentials.json"),
  );
  if (piCredentials !== undefined) {
    const entries =
      piCredentials && typeof piCredentials === "object" && !Array.isArray(piCredentials)
        ? (piCredentials as Record<string, unknown>).entries
        : undefined;
    if (!entries || typeof entries !== "object" || Array.isArray(entries)) {
      throw new Error("pi-provider-credentials.json has an unexpected shape.");
    }
    const providerIds = Object.keys(entries);
    if (providerIds.length > 0) {
      throw new Error(
        `The keyless E2E profile persisted Pi credentials: ${providerIds.join(", ")}.`,
      );
    }
  }
}

const runSecurity = promisify(execFile);
const SECURITY = "/usr/bin/security";
const ISOLATED_KEYCHAIN_NAME = "aiden-e2e.keychain-db";

/**
 * `security` resolves the user keychain domain (search list and default) from
 * `$HOME/Library/Preferences`, so every command here runs with HOME pinned to
 * the fixture root. Before writing any domain setting, the search list must be
 * empty: a non-empty list would mean HOME was not honoured and the developer's
 * own keychain preferences are in reach.
 */
async function provisionIsolatedKeychain(homeDir: string): Promise<string> {
  if (process.platform !== "darwin") throw new Error("The isolated E2E keychain is macOS-only.");
  const env = { HOME: homeDir, PATH: "/usr/bin:/bin" };
  const security = async (...args: string[]) =>
    (await runSecurity(SECURITY, args, { env, timeout: 10_000 })).stdout.trim();
  await mkdir(path.join(homeDir, "Library", "Preferences"), { recursive: true, mode: 0o700 });
  await mkdir(path.join(homeDir, "Library", "Keychains"), { recursive: true, mode: 0o700 });
  if (await security("list-keychains", "-d", "user")) {
    throw new Error(
      "The fixture HOME already resolves a keychain search list; refusing to change it.",
    );
  }
  const keychain = path.join(
    await realpath(homeDir),
    "Library",
    "Keychains",
    ISOLATED_KEYCHAIN_NAME,
  );
  await security("create-keychain", "-p", "", keychain);
  // No auto-lock timeout: a slow hosted run must not see the keychain lock mid-test.
  await security("set-keychain-settings", keychain);
  await security("unlock-keychain", "-p", "", keychain);
  await security("list-keychains", "-d", "user", "-s", keychain);
  await security("default-keychain", "-d", "user", "-s", keychain);
  const resolved = await security("default-keychain", "-d", "user");
  if (resolved !== JSON.stringify(keychain)) {
    throw new Error(`The isolated keychain did not become the fixture default: ${resolved}`);
  }
  return keychain;
}

async function deleteIsolatedKeychain(homeDir: string, keychain: string): Promise<void> {
  await runSecurity(SECURITY, ["delete-keychain", keychain], {
    env: { HOME: homeDir, PATH: "/usr/bin:/bin" },
    timeout: 10_000,
  });
}

function formatFailure(error: unknown): string {
  return error instanceof Error ? `${error.name}: ${error.message}` : String(error);
}

const MAX_PRINTED_DEV_LOG_PROBLEMS = 40;

function devLogFile(rootDir: string): string {
  return path.join(
    rootDir,
    "user-data",
    "logs",
    process.env.AIDEN_E2E_RUNTIME_PROFILE === "production" ? "aiden.log" : "aiden-dev.log",
  );
}

/** Only the development journal keeps the quit records; production drops them by design. */
function quitRecordsLog(rootDir: string): string | undefined {
  return process.env.AIDEN_E2E_RUNTIME_PROFILE === "production" ? undefined : devLogFile(rootDir);
}

/** The dev log's warn and error records, one short line each (the log is already redacted). */
function devLogProblems(devLog: string): string[] {
  const problems: string[] = [];
  for (const line of devLog.split("\n")) {
    let record: {
      at?: unknown;
      level?: unknown;
      area?: unknown;
      event?: unknown;
      fields?: Record<string, unknown>;
    };
    try {
      record = JSON.parse(line) as typeof record;
    } catch {
      continue;
    }
    if (record.level !== "warn" && record.level !== "error") continue;
    const message =
      typeof record.fields?.message === "string" ? record.fields.message.slice(0, 240) : "";
    const errorType =
      typeof record.fields?.errorType === "string" ? ` [${record.fields.errorType}]` : "";
    problems.push(
      `  ${String(record.at)} ${String(record.level)} ${String(record.area)}/${String(record.event)}${errorType} ${message}`.trimEnd(),
    );
  }
  return problems.slice(-MAX_PRINTED_DEV_LOG_PROBLEMS);
}

export const test = base.extend<AidenE2eOptions & { aiden: AidenE2e }>({
  portableConfigSeed: ["lmstudio", { option: true }],
  workspaceSeed: [false, { option: true }],
  appEnvironment: [{}, { option: true }],
  appArgs: [[], { option: true }],
  fakeOpenRouter: [false, { option: true }],
  isolatedKeychain: [false, { option: true }],
  lmStudioCatalog: [undefined, { option: true }],
  aiden: async (
    {
      browserName: _browserName,
      portableConfigSeed,
      workspaceSeed,
      appEnvironment,
      appArgs,
      fakeOpenRouter,
      isolatedKeychain,
      lmStudioCatalog,
    },
    use,
    testInfo,
  ) => {
    let extraAppEnvironment = appEnvironment;
    let rootDir: string | undefined;
    let mock: MockLmStudio | undefined;
    let openRouter: FakeOpenRouter | undefined;
    let keychain: string | undefined;
    let app: ElectronApplication | undefined;
    let state: AidenE2e | undefined;
    let primaryFailure: unknown;
    let failed = false;
    try {
      await assertBuiltElectronApp();
      const testRootDir = await mkdtemp(path.join(tmpdir(), "aiden-e2e-"));
      const testUserDataDir = path.join(testRootDir, "user-data");
      const testConfigDir = path.join(testRootDir, "portable-config");
      const testXdgCacheDir = path.join(testRootDir, "xdg-cache");
      const testXdgConfigDir = path.join(testRootDir, "xdg-config");
      const testXdgDataDir = path.join(testRootDir, "xdg-data");
      const seedNames =
        typeof workspaceSeed === "string"
          ? [workspaceSeed]
          : Array.isArray(workspaceSeed)
            ? workspaceSeed
            : [];
      const testWorkspaceDir = path.join(testRootDir, seedNames[0] ?? "workspace");
      rootDir = testRootDir;
      await Promise.all([
        mkdir(testUserDataDir, { recursive: true, mode: 0o700 }),
        mkdir(testConfigDir, { recursive: true, mode: 0o700 }),
        mkdir(testXdgCacheDir, { recursive: true, mode: 0o700 }),
        mkdir(testXdgConfigDir, { recursive: true, mode: 0o700 }),
        mkdir(testXdgDataDir, { recursive: true, mode: 0o700 }),
        mkdir(testWorkspaceDir, { recursive: true, mode: 0o700 }),
      ]);
      if (workspaceSeed) {
        await seedWorkspace(testUserDataDir, testWorkspaceDir, seedNames[0], seedNames.slice(1));
      }
      if (isolatedKeychain) keychain = await provisionIsolatedKeychain(testRootDir);

      mock = LIVE_LM_STUDIO_ACCEPTANCE ? undefined : await startMockLmStudio(lmStudioCatalog);
      const lmStudio: LmStudioEndpoint = mock ?? {
        baseUrl: resolveLiveLmStudioBaseUrl(),
        live: true,
        requests: [],
      };
      await seedPortableConfig(testConfigDir, lmStudio.baseUrl, portableConfigSeed);

      const redirectDefaultLmStudio = portableConfigSeed === "empty" && !lmStudio.live;
      const redirectOrigin = redirectDefaultLmStudio ? new URL(lmStudio.baseUrl).origin : undefined;
      if (redirectOrigin === DEFAULT_LM_STUDIO_ORIGIN) {
        throw new Error(
          "The deterministic LM Studio fixture did not receive a random loopback port.",
        );
      }

      if (fakeOpenRouter) openRouter = await startFakeOpenRouter();
      const fakeOpenRouterEnvironment: Record<string, string> = openRouter
        ? {
            AIDEN_E2E_OPENROUTER_REDIRECT_ORIGIN: openRouter.origin,
            AIDEN_IMAGE_OPENROUTER_API_KEY: "sk-or-v1-aiden-e2e-not-a-real-key",
          }
        : {};
      const launch = async (): Promise<Page> => {
        const runtimeProfile =
          process.env.AIDEN_E2E_RUNTIME_PROFILE === "production" ? "production" : "development";
        const launchEnvironment: Record<string, string> = {
          ...isolatedAppEnvironment(),
          AIDEN_CONFIG_DIR: testConfigDir,
          // crashReporter.start() launches Crashpad, whose macOS helper can
          // retain Playwright's worker transport after Electron main exits.
          // E2E still verifies the owned main PID directly during teardown.
          AIDEN_E2E_DISABLE_CRASH_REPORTER: "1",
          // The default session's webRequest has one owner; observers subscribe through it.
          AIDEN_E2E_WEB_REQUEST_OBSERVER: "1",
          // The production candidate stays acceptance-gated. E2E opts in only
          // to exercise its local setup/UI contract; it never connects Google.
          AIDEN_EXPERIMENTAL_GEMINI_LIVE: "1",
          AIDEN_RUNTIME_PROFILE: runtimeProfile,
          HOME: testRootDir,
          XDG_CACHE_HOME: testXdgCacheDir,
          XDG_CONFIG_HOME: testXdgConfigDir,
          XDG_DATA_HOME: testXdgDataDir,
          ...(redirectOrigin ? { [LM_STUDIO_REDIRECT_ENV]: redirectOrigin } : {}),
          ...fakeOpenRouterEnvironment,
          // Kill-switch runs (design mode v2 Phase 7): every launch gets live apps off,
          // and a test's own environment still decides.
          ...(process.env.AIDEN_E2E_DESIGN_LIVE_OFF_ALL === "1" ? { AIDEN_DESIGN_LIVE: "0" } : {}),
          ...extraAppEnvironment,
        };
        const launchArgs = [
          "-r",
          ELECTRON_TEST_BOOTSTRAP,
          // Hosted macOS runners have no stable foreground/GPU presentation.
          // Keep interaction timing deterministic without changing production.
          "--disable-backgrounding-occluded-windows",
          "--disable-gpu",
          "--disable-renderer-backgrounding",
          "--force-renderer-accessibility",
          "--force-prefers-reduced-motion=reduce",
          `--user-data-dir=${testUserDataDir}`,
          ...appArgs,
          REPOSITORY_ROOT,
        ];
        const launchedApp = await electron.launch({
          args: launchArgs,
          cwd: REPOSITORY_ROOT,
          env: launchEnvironment,
        });
        const rawEvaluate = patchElectronEvaluate(launchedApp);
        app = launchedApp;
        await assertRuntimeIsolation(launchedApp, {
          userDataDir: testUserDataDir,
          configDir: testConfigDir,
          homeDir: testRootDir,
          xdgCacheDir: testXdgCacheDir,
          xdgConfigDir: testXdgConfigDir,
          xdgDataDir: testXdgDataDir,
          environment: launchEnvironment,
          runtimeProfile,
          allowedCredentialKeys: openRouter ? ["AIDEN_IMAGE_OPENROUTER_API_KEY"] : [],
        });
        const page = await firstAidenWindow(launchedApp, rawEvaluate);
        if (state) {
          state.app = launchedApp;
          state.page = page;
        }
        return page;
      };

      const firstPage = await launch();
      const aidenState: AidenE2e = {
        app: app!,
        page: firstPage,
        userDataDir: testUserDataDir,
        configDir: testConfigDir,
        rootDir: testRootDir,
        workspaceDir: testWorkspaceDir,
        lmStudio,
        openRouter,
        relaunch: async (afterClose, nextAppEnvironment) => {
          if (nextAppEnvironment) extraAppEnvironment = nextAppEnvironment;
          const previous = app;
          app = undefined;
          await closeAiden(previous, quitRecordsLog(testRootDir));
          await afterClose?.();
          return launch();
        },
      };
      state = aidenState;
      await use(aidenState);
      failed = testInfo.status !== testInfo.expectedStatus;
    } catch (error) {
      primaryFailure = error;
      failed = true;
    }

    if (failed && rootDir) {
      try {
        const child = app?.process();
        await testInfo.attach("electron-process-state", {
          body: Buffer.from(
            `${JSON.stringify({
              pid: child?.pid,
              exitCode: child?.exitCode,
              signalCode: child?.signalCode,
              killed: child?.killed,
            })}\n`,
            "utf8",
          ),
          contentType: "application/json",
        });
      } catch (error) {
        process.stderr.write(`Could not attach Electron process state: ${formatFailure(error)}\n`);
      }
      try {
        // Errors the app surfaced to the user (a failed response, a paused
        // queue) are often the missing half of an intermittent failure.
        const window = app?.windows()[0];
        const notices = window
          ? await withTimeout(
              window.evaluate(() =>
                [...document.querySelectorAll("[role=alert], [role=status], [data-sonner-toast]")]
                  .map(
                    (element) =>
                      element.textContent?.replace(/\s+/gu, " ").trim().slice(0, 200) ?? "",
                  )
                  .filter(Boolean)
                  .slice(0, 20),
              ),
              "Reading on-screen notices",
              2_000,
            )
          : [];
        if (notices.length > 0) {
          process.stderr.write(
            `On-screen notices (${testInfo.title}):\n${notices.map((notice) => `  ${notice}`).join("\n")}\n`,
          );
        }
      } catch {
        // A closed or crashed window has nothing more to report.
      }
      try {
        const devLog = await readFile(devLogFile(rootDir));
        await testInfo.attach("aiden-dev-log", {
          body: devLog,
          contentType: "text/plain",
        });
        // Hosted runs keep only a sanitized receipt and the job log, where the
        // reporter truncates this attachment; print the main-process warnings
        // and errors so an intermittent failure still names what went wrong.
        const problems = devLogProblems(devLog.toString("utf8"));
        if (problems.length > 0) {
          process.stderr.write(
            `Aiden dev-log warnings and errors (${testInfo.title}):\n${problems.join("\n")}\n`,
          );
        }
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") {
          process.stderr.write(`Could not attach Aiden dev log: ${formatFailure(error)}\n`);
        }
      }
    }

    const teardownFailures: unknown[] = [];
    try {
      await closeAiden(app, rootDir ? quitRecordsLog(rootDir) : undefined);
    } catch (error) {
      teardownFailures.push(error);
    }
    if (openRouter) {
      try {
        await openRouter.close();
      } catch (error) {
        teardownFailures.push(error);
      }
    }
    if (mock) {
      try {
        await closeMockLmStudio(mock);
      } catch (error) {
        teardownFailures.push(error);
      }
    }
    if (rootDir && keychain) {
      try {
        await deleteIsolatedKeychain(rootDir, keychain);
      } catch (error) {
        teardownFailures.push(error);
      }
    }
    if (rootDir) {
      try {
        await rm(rootDir, { recursive: true, force: true, maxRetries: 3, retryDelay: 150 });
      } catch (error) {
        teardownFailures.push(error);
      }
    }

    if (teardownFailures.length > 0) {
      const details = teardownFailures.map(formatFailure).join("\n");
      try {
        await testInfo.attach("e2e-teardown-failures", {
          body: Buffer.from(`${details}\n`, "utf8"),
          contentType: "text/plain",
        });
      } catch (error) {
        process.stderr.write(
          `Could not attach E2E teardown diagnostics: ${formatFailure(error)}\n`,
        );
      }
      process.stderr.write(`E2E teardown failures:\n${details}\n`);
      if (!failed) throw new Error(`E2E teardown failed:\n${details}`);
    }
    if (primaryFailure !== undefined) throw primaryFailure;
  },
});

export { expect };
