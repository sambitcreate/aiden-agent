import { readFile } from "node:fs/promises";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  MAX_MODELS_DEV_SNAPSHOT_BYTES,
  serializeModelsDevSnapshot,
  validateModelsDevSnapshot,
  writeFileAtomically,
} from "./model-snapshot-core.mjs";

const modulePath = fileURLToPath(import.meta.url);
const projectRoot = resolve(dirname(modulePath), "..");
const destination = resolve(projectRoot, "resources", "model-capabilities.json");
const MODELS_DEV_ENDPOINT = "https://models.dev/api.json";
const DEFAULT_TIMEOUT_MS = 30_000;
const DEFAULT_MAX_ATTEMPTS = 3;
const MAX_ALLOWED_ATTEMPTS = 10;
const DEFAULT_RETRY_DELAY_MS = 500;
const MAX_RETRY_DELAY_MS = 5_000;

export const CURATED_MODEL_IDS = Object.freeze({
  azure: Object.freeze(["gpt-6.2-astra", "gpt-6.2-sol"]),
  openai: Object.freeze(["gpt-6.2-astra", "gpt-6.2-sol"]),
});

function isRetryableStatus(status) {
  return status === 429 || (status >= 500 && status <= 599);
}

function markNonRetryable(error) {
  error.retryable = false;
  return error;
}

function defaultSleep(ms) {
  return new Promise((resolvePromise) => {
    setTimeout(resolvePromise, ms);
  });
}

async function readBoundedBody(response, signal) {
  const declaredLength = Number(response.headers.get("content-length"));
  if (Number.isFinite(declaredLength) && declaredLength > MAX_MODELS_DEV_SNAPSHOT_BYTES) {
    throw markNonRetryable(
      new Error("models.dev returned more data than the release refresh can safely process."),
    );
  }
  if (!response.body) return "";

  const reader = response.body.getReader();
  const chunks = [];
  let totalBytes = 0;
  const abort = () => {
    void reader.cancel(signal.reason).catch(() => undefined);
  };
  signal.addEventListener("abort", abort, { once: true });
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (signal.aborted) throw signal.reason;
      if (done) break;
      totalBytes += value.byteLength;
      if (totalBytes > MAX_MODELS_DEV_SNAPSHOT_BYTES) {
        await reader.cancel();
        throw markNonRetryable(
          new Error("models.dev returned more data than the release refresh can safely process."),
        );
      }
      chunks.push(Buffer.from(value));
    }
    return Buffer.concat(chunks, totalBytes).toString("utf8");
  } finally {
    signal.removeEventListener("abort", abort);
  }
}

async function fetchModelsDevOnce(fetchImpl, timeoutMs) {
  const controller = new AbortController();
  const deadlineError = new Error(
    "models.dev did not respond before the release refresh deadline.",
  );
  deadlineError.retryable = true;
  let timer;
  const deadline = new Promise((_, reject) => {
    timer = setTimeout(() => {
      reject(deadlineError);
      controller.abort(deadlineError);
    }, timeoutMs);
  });
  const request = (async () => {
    const response = await fetchImpl(MODELS_DEV_ENDPOINT, {
      method: "GET",
      headers: { accept: "application/json" },
      redirect: "error",
      credentials: "omit",
      referrerPolicy: "no-referrer",
      signal: controller.signal,
    });
    const body = await readBoundedBody(response, controller.signal);
    if (!response.ok) {
      const error = new Error(
        `models.dev request failed: ${response.status} ${response.statusText}${body ? ` — ${body.slice(0, 240)}` : ""}`,
      );
      error.retryable = isRetryableStatus(response.status);
      throw error;
    }
    let payload;
    try {
      payload = JSON.parse(body);
    } catch {
      throw markNonRetryable(new Error("models.dev returned malformed JSON."));
    }
    try {
      return validateModelsDevSnapshot(payload);
    } catch (error) {
      throw error instanceof Error ? markNonRetryable(error) : error;
    }
  })();
  try {
    return await Promise.race([request, deadline]);
  } finally {
    clearTimeout(timer);
  }
}

async function fetchModelsDev(fetchImpl, timeoutMs, { maxAttempts, retryDelayMs, sleep }) {
  if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) {
    throw new Error("models.dev refresh timeout must be positive.");
  }
  if (!Number.isSafeInteger(maxAttempts) || maxAttempts < 1 || maxAttempts > MAX_ALLOWED_ATTEMPTS) {
    throw new Error(
      `models.dev refresh maxAttempts must be an integer between 1 and ${MAX_ALLOWED_ATTEMPTS}.`,
    );
  }
  if (!Number.isFinite(retryDelayMs) || retryDelayMs < 0) {
    throw new Error("models.dev refresh retryDelayMs must be a non-negative number.");
  }

  let lastError;
  for (let attempt = 1; attempt <= maxAttempts; attempt += 1) {
    try {
      return await fetchModelsDevOnce(fetchImpl, timeoutMs);
    } catch (error) {
      lastError = error;
      const shouldRetry =
        attempt < maxAttempts && !(error && typeof error === "object" && error.retryable === false);
      if (!shouldRetry) throw error;
      const delayMs = Math.min(retryDelayMs * 2 ** (attempt - 1), MAX_RETRY_DELAY_MS);
      if (delayMs > 0) await sleep(delayMs);
    }
  }
  throw lastError;
}

async function readPriorSnapshot(destinationPath) {
  try {
    const parsed = JSON.parse(await readFile(destinationPath, "utf8"));
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

export function preserveCuratedModels(
  upstreamSnapshot,
  priorSnapshot,
  curatedModelIds = CURATED_MODEL_IDS,
) {
  if (!priorSnapshot || typeof priorSnapshot !== "object" || Array.isArray(priorSnapshot)) {
    return upstreamSnapshot;
  }
  let merged = upstreamSnapshot;
  for (const [providerId, modelIds] of Object.entries(curatedModelIds)) {
    const priorProvider = priorSnapshot[providerId];
    const priorModels = priorProvider?.models;
    if (!priorModels || typeof priorModels !== "object" || Array.isArray(priorModels)) continue;
    const upstreamProvider = merged[providerId];
    const upstreamModels =
      upstreamProvider &&
      typeof upstreamProvider.models === "object" &&
      upstreamProvider.models !== null &&
      !Array.isArray(upstreamProvider.models)
        ? upstreamProvider.models
        : null;
    for (const modelId of modelIds) {
      if (
        (upstreamModels && Object.prototype.hasOwnProperty.call(upstreamModels, modelId)) ||
        !Object.prototype.hasOwnProperty.call(priorModels, modelId)
      ) {
        continue;
      }
      if (merged === upstreamSnapshot) {
        merged = structuredClone(upstreamSnapshot);
      }
      if (
        !merged[providerId] ||
        typeof merged[providerId] !== "object" ||
        Array.isArray(merged[providerId])
      ) {
        merged[providerId] = { ...structuredClone(priorProvider), models: {} };
      } else if (
        !merged[providerId].models ||
        typeof merged[providerId].models !== "object" ||
        Array.isArray(merged[providerId].models)
      ) {
        merged[providerId].models = {};
      }
      merged[providerId].models[modelId] = structuredClone(priorModels[modelId]);
    }
  }
  return merged === upstreamSnapshot ? upstreamSnapshot : validateModelsDevSnapshot(merged);
}

export async function writeSnapshot(
  snapshot,
  destinationPath,
  maximumBytes = MAX_MODELS_DEV_SNAPSHOT_BYTES,
) {
  const serialized = serializeModelsDevSnapshot(snapshot, maximumBytes);
  await writeFileAtomically(serialized, destinationPath);
}

export async function updateModelCapabilities(options = {}) {
  const destinationPath = options.destination ?? destination;
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const maxAttempts = options.maxAttempts ?? DEFAULT_MAX_ATTEMPTS;
  const retryDelayMs = options.retryDelayMs ?? DEFAULT_RETRY_DELAY_MS;
  const sleep = options.sleep ?? defaultSleep;
  const upstreamSnapshot = await fetchModelsDev(options.fetch ?? globalThis.fetch, timeoutMs, {
    maxAttempts,
    retryDelayMs,
    sleep,
  });
  const priorSnapshot = options.priorSnapshot ?? (await readPriorSnapshot(destinationPath));
  const snapshot = preserveCuratedModels(
    upstreamSnapshot,
    priorSnapshot,
    options.curatedModelIds ?? CURATED_MODEL_IDS,
  );
  await writeSnapshot(snapshot, destinationPath);
  try {
    (options.log ?? console.log)(
      `Updated models.dev capability snapshot for ${Object.keys(snapshot).length} providers.`,
    );
  } catch {
    // A diagnostic failure cannot turn an already committed snapshot into a failed refresh.
  }
  return snapshot;
}

if (process.argv[1] && resolve(process.argv[1]) === modulePath) {
  updateModelCapabilities().catch((error) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  });
}
