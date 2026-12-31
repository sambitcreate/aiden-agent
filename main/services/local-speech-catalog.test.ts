import { test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import {
  engineLanguageCode,
  PORTABLE_SPEECH_MODELS,
  SPEECH_MODELS,
  SILERO_VAD,
  formatSizeLabel,
  languagesLabel,
  recommendedSpeechModelId,
  speechModel,
  speechModelsForHost,
} from "./local-speech-catalog.js";

test("Apple silicon Macs are recommended the Metal Parakeet v3; every other host the sherpa one", () => {
  assert.equal(
    recommendedSpeechModelId(speechModelsForHost({ platform: "darwin", arch: "arm64" })),
    "parakeet-v3-metal",
  );
  assert.equal(
    recommendedSpeechModelId(speechModelsForHost({ platform: "darwin", arch: "x64" })),
    "parakeet-v3",
  );
  // The streaming models are English-only or less accurate, so Linux keeps multilingual Parakeet v3.
  assert.equal(
    recommendedSpeechModelId(speechModelsForHost({ platform: "linux", arch: "x64" })),
    "parakeet-v3",
  );
  assert.equal(
    recommendedSpeechModelId(speechModelsForHost({ platform: "linux", arch: "arm64" })),
    "parakeet-v3",
  );
  assert.equal(recommendedSpeechModelId(PORTABLE_SPEECH_MODELS), "parakeet-v3");
});

test("host-limited models are offered on their hosts only, and never to the portable (CLI) catalog", () => {
  const ids = (models: readonly { id: string }[]) => models.map((model) => model.id);
  const streaming = ["parakeet-unified-en-0.6b", "nemotron-3.5-asr-streaming-0.6b"];
  // Parakeet v3 on Metal is Apple silicon only.
  assert.ok(
    ids(speechModelsForHost({ platform: "darwin", arch: "arm64" })).includes("parakeet-v3-metal"),
  );
  for (const host of [
    { platform: "darwin", arch: "x64" },
    { platform: "linux", arch: "arm64" },
    { platform: "linux", arch: "x64" },
  ] as const) {
    assert.ok(
      !ids(speechModelsForHost(host)).includes("parakeet-v3-metal"),
      `${host.platform}-${host.arch}`,
    );
  }
  // The streaming models run wherever transcribe.cpp ships.
  for (const host of [
    { platform: "darwin", arch: "arm64" },
    { platform: "linux", arch: "x64" },
    { platform: "linux", arch: "arm64" },
  ] as const) {
    for (const id of streaming)
      assert.ok(
        ids(speechModelsForHost(host)).includes(id),
        `${id} on ${host.platform}-${host.arch}`,
      );
  }
  for (const host of [
    { platform: "darwin", arch: "x64" },
    { platform: "win32", arch: "x64" },
    { platform: "linux", arch: "ia32" },
  ] as const) {
    for (const id of streaming)
      assert.ok(
        !ids(speechModelsForHost(host)).includes(id),
        `${id} on ${host.platform}-${host.arch}`,
      );
  }
  assert.ok(
    PORTABLE_SPEECH_MODELS.every((model) => model.family !== "parakeet-gguf" && !model.streaming),
  );
  // Only Apple silicon's models may say "Metal".
  for (const model of speechModelsForHost({ platform: "linux", arch: "x64" })) {
    assert.doesNotMatch(`${model.name} ${model.description}`, /Metal/u, model.id);
  }
});

test("streaming models are pinned to their upstream files, and Nemotron hears its locales through Aiden's language codes", () => {
  const unified = speechModel("parakeet-unified-en-0.6b")!;
  assert.equal(unified.archive.bytes, 731_357_568);
  assert.equal(
    unified.archive.sha256,
    "4b50b6dd862bf6e346929aaf4f5eaacec003bfa3f56462d6c874b41ef2f38795",
  );
  assert.ok(unified.archive.url.includes("/resolve/7e948f21b7bdbac698d3318db9d350f1096f3b6c/"));
  const nemotron = speechModel("nemotron-3.5-asr-streaming-0.6b")!;
  assert.equal(nemotron.archive.bytes, 751_094_240);
  assert.equal(
    nemotron.archive.sha256,
    "b94545b313b3223fda7b2857a52681da813935c2127643d1e9ff0c23d988089c",
  );
  assert.ok(nemotron.archive.url.includes("/resolve/6d44e540bc31b0de1dbe174a3cea87f53a7f22fb/"));
  assert.ok(
    unified.streaming && nemotron.streaming && !speechModel("parakeet-v3-metal")!.streaming,
  );

  // Every language Settings can offer maps to a locale the model takes.
  for (const language of nemotron.languages) {
    assert.match(language, /^[a-z]{2,3}$/u);
    assert.match(engineLanguageCode(nemotron, language), /^[a-z]{2}-[A-Z]{2}$/u, language);
  }
  assert.equal(engineLanguageCode(nemotron, "en"), "en-US");
  assert.equal(engineLanguageCode(nemotron, "no"), "nb-NO");
  assert.equal(engineLanguageCode(unified, "en"), "en");
});

test("ids are unique, path-safe and resolvable", () => {
  const ids = SPEECH_MODELS.map((m) => m.id);
  assert.equal(new Set(ids).size, ids.length);
  for (const id of ids) {
    // A model's directory name, and an Aiden Remote path segment (`^[A-Za-z0-9._-]{1,64}$`).
    assert.match(id, /^[a-z0-9][a-z0-9.-]{0,63}$/);
    assert.ok(!id.includes(".."), id);
    assert.equal(speechModel(id)?.id, id);
  }
  assert.equal(speechModel("nope"), undefined);
});

test("downloads are pinned to a fixed source with real digests and sizes", () => {
  for (const m of SPEECH_MODELS) {
    if (m.archive.format === "file") {
      // One GGUF at a fixed Hugging Face revision, and it is the model's only file.
      assert.match(
        m.archive.url,
        /^https:\/\/huggingface\.co\/handy-computer\/[a-z0-9.-]+\/resolve\/[0-9a-f]{40}\/[^/]+\.gguf$/,
        m.id,
      );
      assert.deepEqual(
        Object.values(m.files),
        [m.archive.url.slice(m.archive.url.lastIndexOf("/") + 1)],
        m.id,
      );
    } else {
      assert.ok(
        m.archive.url.startsWith(
          "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/",
        ),
        m.id,
      );
    }
    assert.match(m.archive.sha256, /^[0-9a-f]{64}$/, m.id);
    assert.ok(Number.isSafeInteger(m.archive.bytes) && m.archive.bytes > 1_000_000, m.id);
  }
});

test("capability claims are internally consistent", () => {
  for (const m of SPEECH_MODELS) {
    if (m.capabilities.translateToEnglish)
      assert.ok(
        m.languages.some((l) => l !== "en"),
        m.id,
      );
    // A model that can neither detect nor be told the language must be single-language.
    if (!m.capabilities.autoDetect && !m.capabilities.languageHint)
      assert.equal(m.languages.length, 1, m.id);
    assert.ok(m.accuracy > 0 && m.accuracy <= 1 && m.speed > 0 && m.speed <= 1, m.id);
  }
});

test("size labels are derived from bytes in decimal units", () => {
  assert.equal(formatSizeLabel(487_170_055), "487 MB");
  assert.equal(formatSizeLabel(153_692_328), "154 MB");
  assert.equal(formatSizeLabel(1_699_791_751), "1.7 GB");
});

test("language labels read naturally", () => {
  assert.equal(languagesLabel({ languages: ["en"] }), "English");
  assert.equal(
    languagesLabel({ languages: ["zh", "yue", "en", "ja", "ko"] }),
    "Chinese, Cantonese, English, Japanese, Korean",
  );
  assert.equal(
    languagesLabel({ languages: Array.from({ length: 25 }, (_, i) => `l${i}`) }),
    "25 languages",
  );
});

test("the bundled Silero VAD matches its pinned digest", () => {
  const file = fileURLToPath(new URL(`../../resources/speech/${SILERO_VAD.file}`, import.meta.url));
  assert.equal(statSync(file).size, SILERO_VAD.bytes);
  assert.equal(createHash("sha256").update(readFileSync(file)).digest("hex"), SILERO_VAD.sha256);
});
