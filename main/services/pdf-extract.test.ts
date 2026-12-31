import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { deflateSync } from "node:zlib";
import type { Api, Model } from "@earendil-works/pi-ai";
import {
  detectPdfEncryption,
  extractPdfTextBounded,
  formatExtractedPdfForPrompt,
  isPdfMagicBytes,
  DEFAULT_MAX_PDF_TEXT_CHARS,
} from "./pdf-extract-core.js";
import {
  extractPdfTextFromBase64ForPrompt,
  extractPdfTextIsolated,
  getPdfBase64CacheStatsForTests,
  resetPdfExtractionCachesForTests,
  warmPdfTextCacheFromBase64,
} from "./pdf-extract.js";
import { MAX_PDF_BYTES, readPickedAttachments } from "./attachments.js";
import {
  attachmentInlineBytes,
  attachmentRepresentationBytes,
  parseAttachments,
  safeStoredAttachments,
  withReadableImages,
} from "./attachment-contract.js";
import { createChatStore } from "./chat-store-core.js";
import { chatForRenderer } from "./visible-chat-projection.js";
import {
  chatDocumentUrl,
  createChatAttachmentRequestHandler,
  parseChatAttachmentUrl,
  parseChatImageUrl,
} from "./chat-attachment-request-handler.js";
import { resolveProviderRuntimeLimits, resolveRuntimeLimits } from "./models-catalog-core.js";
import { runtimeSupportsPdf } from "./generation-runtime.js";
import {
  chatMessageToPiMessage,
  draftAttachmentsForProjection,
  draftUserPiMessage,
  toPiMessages,
} from "./generation-messages.js";
import { projectMessagesForModel } from "./generation-context.js";
import { measureInlineMedia, trimScreenshots } from "./screenshot-trimming.js";
import { transformNativePdfPayload } from "./pi-provider-compatibility.js";
import { buildCodingTools, buildSubagentCodingTools } from "./coding-tools.js";
import { inlineDocumentSource } from "../../renderer/components/message-attachments.js";

function escapePdfLiteral(text: string): string {
  return text.replace(/\\/gu, "\\\\").replace(/\(/gu, "\\(").replace(/\)/gu, "\\)");
}

/** Build a valid minimal PDF with one or more pages (optionally FlateDecode-compressed). */
function buildSyntheticPdf(
  pages: readonly string[],
  options: { compress?: boolean; encrypt?: "open-password" | "permissions-only" } = {},
): Buffer {
  const objects: Array<{ id: number; body: Buffer }> = [];
  const pageIds: number[] = [];
  let nextId = 3; // 1 = Catalog, 2 = Pages

  const fontId = nextId++;
  objects.push({
    id: fontId,
    body: Buffer.from("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>", "latin1"),
  });

  for (const pageText of pages) {
    const contentId = nextId++;
    const pageId = nextId++;
    pageIds.push(pageId);
    const streamSource = pageText
      ? `BT /F1 12 Tf 72 720 Td (${escapePdfLiteral(pageText)}) Tj ET\n`
      : "q 100 0 0 100 0 0 cm Q\n"; // image-only / no text operators
    const streamBytes = options.compress
      ? deflateSync(Buffer.from(streamSource, "latin1"))
      : Buffer.from(streamSource, "latin1");
    const dict = options.compress
      ? `<< /Length ${streamBytes.length} /Filter /FlateDecode >>`
      : `<< /Length ${streamBytes.length} >>`;
    objects.push({
      id: contentId,
      body: Buffer.concat([
        Buffer.from(`${dict}\nstream\n`, "latin1"),
        streamBytes,
        Buffer.from("\nendstream", "latin1"),
      ]),
    });
    objects.push({
      id: pageId,
      body: Buffer.from(
        `<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 ${fontId} 0 R >> >> /MediaBox [0 0 612 792] /Contents ${contentId} 0 R >>`,
        "latin1",
      ),
    });
  }

  let encryptId: number | undefined;
  const trailerIdHex = "0123456789abcdef0123456789abcdef";
  if (options.encrypt === "open-password") {
    encryptId = nextId++;
    const oHex = "aa".repeat(32);
    const uHex = "bb".repeat(32); // Does not match empty-password U computation
    objects.push({
      id: encryptId,
      body: Buffer.from(
        `<< /Filter /Standard /V 2 /R 3 /Length 128 /P -4 /O <${oHex}> /U <${uHex}> >>`,
        "latin1",
      ),
    });
  } else if (options.encrypt === "permissions-only") {
    encryptId = nextId++;
    // Compute exact R=3 /U entry for an empty user password (Algorithm 3.2 + 3.5)
    const padding = Buffer.from([
      0x28, 0xbf, 0x4e, 0x5e, 0x4e, 0x75, 0x8a, 0x41, 0x64, 0x00, 0x4e, 0x56, 0xff, 0xfa, 0x01,
      0x08, 0x2e, 0x2e, 0x00, 0xb6, 0xd0, 0x68, 0x3e, 0x80, 0x2f, 0x0c, 0xa9, 0xfe, 0x64, 0x53,
      0x69, 0x7a,
    ]);
    const oBytes = Buffer.alloc(32, 0xaa);
    const pBuf = Buffer.alloc(4);
    pBuf.writeInt32LE(-4, 0);
    const idBytes = Buffer.from(trailerIdHex, "hex");
    let key = createHash("md5")
      .update(padding)
      .update(oBytes)
      .update(pBuf)
      .update(idBytes)
      .digest();
    for (let i = 0; i < 50; i += 1) {
      key = createHash("md5").update(key.subarray(0, 16)).digest();
    }
    const encKey = key.subarray(0, 16);
    const rc4 = (k: Buffer, data: Buffer): Buffer => {
      const s = new Uint8Array(256);
      for (let i = 0; i < 256; i += 1) s[i] = i;
      let j = 0;
      for (let i = 0; i < 256; i += 1) {
        j = (j + s[i]! + k[i % k.length]!) & 0xff;
        const tmp = s[i]!;
        s[i] = s[j]!;
        s[j] = tmp;
      }
      const out = Buffer.allocUnsafe(data.length);
      let x = 0;
      let y = 0;
      for (let n = 0; n < data.length; n += 1) {
        x = (x + 1) & 0xff;
        y = (y + s[x]!) & 0xff;
        const tmp = s[x]!;
        s[x] = s[y]!;
        s[y] = tmp;
        out[n] = data[n]! ^ s[(s[x]! + s[y]!) & 0xff]!;
      }
      return out;
    };
    const uHash = createHash("md5").update(padding).update(idBytes).digest();
    let uVal = rc4(encKey, uHash);
    for (let i = 1; i <= 19; i += 1) {
      const iterKey = Buffer.alloc(encKey.length);
      for (let j = 0; j < encKey.length; j += 1) iterKey[j] = encKey[j]! ^ i;
      uVal = rc4(iterKey, uVal);
    }
    const uFull = Buffer.concat([uVal, Buffer.alloc(16, 0)]);
    objects.push({
      id: encryptId,
      body: Buffer.from(
        `<< /Filter /Standard /V 2 /R 3 /Length 128 /P -4 /O <${oBytes.toString("hex")}> /U <${uFull.toString("hex")}> >>`,
        "latin1",
      ),
    });
  }

  objects.unshift(
    { id: 1, body: Buffer.from("<< /Type /Catalog /Pages 2 0 R >>", "latin1") },
    {
      id: 2,
      body: Buffer.from(
        `<< /Type /Pages /Kids [${pageIds.map((id) => `${id} 0 R`).join(" ")}] /Count ${pageIds.length} >>`,
        "latin1",
      ),
    },
  );
  objects.sort((a, b) => a.id - b.id);

  const chunks: Buffer[] = [Buffer.from("%PDF-1.4\n%\xff\xff\xff\xff\n", "latin1")];
  const offsets: number[] = [0];
  let cursor = chunks[0]!.length;
  for (const obj of objects) {
    offsets[obj.id] = cursor;
    const header = Buffer.from(`${obj.id} 0 obj\n`, "latin1");
    const footer = Buffer.from("\nendobj\n", "latin1");
    chunks.push(header, obj.body, footer);
    cursor += header.length + obj.body.length + footer.length;
  }

  const xrefOffset = cursor;
  const maxId = objects[objects.length - 1]!.id;
  let xref = `xref\n0 ${maxId + 1}\n0000000000 65535 f \n`;
  for (let id = 1; id <= maxId; id += 1) {
    xref += `${String(offsets[id] ?? 0).padStart(10, "0")} 00000 n \n`;
  }
  const encryptEntry = encryptId ? ` /Encrypt ${encryptId} 0 R` : "";
  const idEntry = options.encrypt ? ` /ID [<${trailerIdHex}> <${trailerIdHex}>]` : "";
  const trailer = `trailer\n<< /Size ${maxId + 1} /Root 1 0 R${encryptEntry}${idEntry} >>\nstartxref\n${xrefOffset}\n%%EOF\n`;
  chunks.push(Buffer.from(xref + trailer, "latin1"));
  return Buffer.concat(chunks);
}

test("pdf-extract-core extracts multi-page FlateDecode text, handles scanned PDFs, and caps output", async () => {
  const multiPage = buildSyntheticPdf(["Hello from page one.", "Second page details."], {
    compress: true,
  });
  assert.equal(isPdfMagicBytes(multiPage), true);
  assert.equal(detectPdfEncryption(multiPage).encrypted, false);

  const extracted = extractPdfTextBounded(multiPage);
  assert.equal(extracted.status, "ok");
  assert.equal(extracted.pageCount, 2);
  assert.equal(extracted.truncated, false);
  assert.match(extracted.text, /--- Page 1 ---/u);
  assert.match(extracted.text, /Hello from page one\./u);
  assert.match(extracted.text, /--- Page 2 ---/u);
  assert.match(extracted.text, /Second page details\./u);

  const isolated = await extractPdfTextIsolated(multiPage);
  assert.equal(isolated.status, "ok");
  assert.equal(isolated.text, extracted.text);

  const scanned = buildSyntheticPdf(["", ""]);
  const scannedResult = extractPdfTextBounded(scanned);
  assert.equal(scannedResult.status, "no-text");
  assert.equal(scannedResult.pageCount, 2);
  const notice = formatExtractedPdfForPrompt("scan.pdf", scannedResult);
  assert.match(notice, /no selectable text/iu);
  assert.match(notice, /PDF-capable model/iu);

  const huge = buildSyntheticPdf(["A".repeat(DEFAULT_MAX_PDF_TEXT_CHARS + 5_000)]);
  const capped = extractPdfTextBounded(huge);
  assert.equal(capped.status, "ok");
  assert.equal(capped.truncated, true);
  assert.ok(capped.text.length <= DEFAULT_MAX_PDF_TEXT_CHARS);
});

test("pdf encryption detection rejects open-password PDFs and admits permissions-only PDFs", () => {
  const locked = buildSyntheticPdf(["Secret"], { encrypt: "open-password" });
  const lockedState = detectPdfEncryption(locked);
  assert.equal(lockedState.encrypted, true);
  assert.equal(lockedState.requiresOpenPassword, true);

  const permOnly = buildSyntheticPdf(["Public"], { encrypt: "permissions-only" });
  const permState = detectPdfEncryption(permOnly);
  assert.equal(permState.encrypted, true);
  assert.equal(permState.requiresOpenPassword, false);
});

test("readPickedAttachments and attachment-contract admit valid PDFs and reject invalid/encrypted/oversized PDFs", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pdf-att-"));
  try {
    const validPdf = buildSyntheticPdf(["Architecture RFC content"], { compress: true });
    const validPath = path.join(dir, "architecture-rfc.pdf");
    const extensionlessPath = path.join(dir, "unnamed-doc");
    const fakePdfPath = path.join(dir, "fake.pdf");
    const lockedPath = path.join(dir, "locked.pdf");
    const permOnlyPath = path.join(dir, "perm-only.pdf");
    const oversizedPath = path.join(dir, "huge.pdf");

    await fs.writeFile(validPath, validPdf);
    await fs.writeFile(extensionlessPath, validPdf);
    await fs.writeFile(fakePdfPath, "not actually a pdf");
    await fs.writeFile(lockedPath, buildSyntheticPdf(["Locked"], { encrypt: "open-password" }));
    await fs.writeFile(
      permOnlyPath,
      buildSyntheticPdf(["Permissions only"], { encrypt: "permissions-only" }),
    );
    await fs.writeFile(
      oversizedPath,
      Buffer.concat([Buffer.from("%PDF-1.4\n"), Buffer.alloc(MAX_PDF_BYTES)]),
    );

    const [attached, extensionless, permOnly] = await readPickedAttachments([
      validPath,
      extensionlessPath,
      permOnlyPath,
    ]);
    assert.equal(attached?.kind, "document");
    assert.equal(attached?.mimeType, "application/pdf");
    assert.equal(attached?.size, validPdf.length);
    assert.equal(extensionless?.kind, "document");
    assert.equal(extensionless?.mimeType, "application/pdf");
    assert.equal(permOnly?.kind, "document");

    const parsed = parseAttachments([attached]);
    assert.equal(parsed?.length, 1);
    assert.equal(parsed?.[0]?.kind, "document");
    assert.equal(attachmentInlineBytes(parsed), validPdf.length);
    assert.ok(attachmentRepresentationBytes(parsed) > validPdf.length);
    assert.equal(withReadableImages(parsed).length, 1);
    assert.equal(
      withReadableImages([{ ...attached!, data: undefined, sha256: "a".repeat(64) }]).length,
      0,
    );

    await assert.rejects(() => readPickedAttachments([fakePdfPath]), /valid PDF/u);
    await assert.rejects(() => readPickedAttachments([lockedPath]), /password-protected/u);
    await assert.rejects(() => readPickedAttachments([oversizedPath]), /too large/u);
    assert.throws(
      () =>
        parseAttachments([
          {
            id: "bad-pdf",
            name: "bad.pdf",
            mimeType: "application/pdf",
            kind: "document",
            size: 10,
            data: Buffer.from("0123456789").toString("base64"),
          },
        ]),
      /not a valid PDF/u,
    );
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("chat store externalizes PDFs, projects aiden-attachment://document URLs, and protocol handler serves them", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pdf-store-"));
  try {
    const store = createChatStore(async () => dir);
    const pdfBytes = buildSyntheticPdf(["Stored PDF body"]);
    const pdfBase64 = pdfBytes.toString("base64");

    const created = await store.create({ title: "PDF test" });
    const chatId = created.id;
    await store.appendMessage(chatId, {
      role: "user",
      content: "Summarize this PDF",
      attachments: [
        {
          id: "doc-1",
          name: "report.pdf",
          mimeType: "application/pdf",
          kind: "document",
          size: pdfBytes.length,
          data: pdfBase64,
        },
      ],
    });

    // Disk JSON stores sha256 without inline base64 data
    const rawChat = JSON.parse(await fs.readFile(path.join(dir, `${chatId}.json`), "utf8")) as {
      messages: Array<{ attachments?: Array<{ sha256?: string; data?: string; kind: string }> }>;
    };
    const storedAtt = rawChat.messages[0]?.attachments?.[0];
    assert.equal(storedAtt?.kind, "document");
    assert.equal(storedAtt?.data, undefined);
    assert.ok(storedAtt?.sha256);

    // safeStoredAttachments round-trips stored reference
    const safe = safeStoredAttachments(rawChat.messages[0]?.attachments);
    assert.equal(safe?.[0]?.kind, "document");
    assert.equal(safe?.[0]?.sha256, storedAtt?.sha256);

    // Hydrated chat restores base64 bytes, while renderer projection emits aiden-attachment://document URL
    const hydrated = await store.get(chatId);
    assert.equal(hydrated?.messages[0]?.attachments?.[0]?.data, pdfBase64);

    const visible = chatForRenderer(hydrated);
    const projected = visible?.messages[0]?.attachments?.[0];
    assert.equal(projected?.data, undefined);
    assert.equal(projected?.url, chatDocumentUrl(chatId, storedAtt!.sha256!));
    assert.equal(inlineDocumentSource(projected!), projected?.url);

    // URL parsing & protocol handler
    assert.deepEqual(parseChatAttachmentUrl(projected!.url!), {
      kind: "document",
      chatId,
      sha256: storedAtt!.sha256!,
    });
    assert.equal(parseChatImageUrl(projected!.url!), undefined);

    const handler = createChatAttachmentRequestHandler(store);

    const okResponse = await handler(new Request(projected!.url!));
    assert.equal(okResponse.status, 200);
    assert.equal(okResponse.headers.get("content-type"), "application/pdf");
    assert.equal(okResponse.headers.get("content-disposition"), "inline");
    assert.equal(okResponse.headers.get("x-content-type-options"), "nosniff");
    assert.deepEqual(Buffer.from(await okResponse.arrayBuffer()), pdfBytes);

    const notModified = await handler(
      new Request(projected!.url!, {
        headers: { "if-none-match": `"${storedAtt!.sha256!}"` },
      }),
    );
    assert.equal(notModified.status, 304);

    // Cross-kind request (asking for a PDF under image/ host) must 404
    const wrongHost = await handler(
      new Request(`aiden-attachment://image/${chatId}/${storedAtt!.sha256!}`),
    );
    assert.equal(wrongHost.status, 404);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("model capability resolution, native payload rewriting, and mid-thread fallback work end-to-end", () => {
  const catalog = {
    anthropic: {
      models: {
        "claude-sonnet-4-5": {
          name: "Claude Sonnet 4.5",
          modalities: { input: ["text", "image", "pdf"], output: ["text"] },
          limit: { context: 200_000, output: 8_192 },
        },
      },
    },
  };
  const limits = resolveRuntimeLimits(catalog, "anthropic", "claude-sonnet-4-5");
  assert.deepEqual(limits.input, ["text", "image", "pdf"]);

  const overrideLimits = resolveProviderRuntimeLimits(
    catalog,
    {
      id: "anthropic",
      kind: "anthropic",
      baseUrl: "https://api.anthropic.com",
      modelMetadata: { "claude-sonnet-4-5": { source: "provider", overrides: { maxImages: 0 } } },
    },
    "claude-sonnet-4-5",
  );
  assert.deepEqual(overrideLimits.input, ["text", "pdf"]);

  const anthropicModel = {
    id: "claude-sonnet-4-5",
    name: "Claude Sonnet 4.5",
    api: "anthropic-messages",
    provider: "anthropic",
    baseUrl: "https://api.anthropic.com",
    reasoning: false,
    input: ["text", "image"],
    cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
    contextWindow: 200_000,
    maxTokens: 8_192,
  } as unknown as Model<Api>;

  const openaiResponsesModel = { ...anthropicModel, api: "openai-responses" } as Model<Api>;
  const googleModel = { ...anthropicModel, api: "google-generative-ai" } as Model<Api>;
  const completionsModel = { ...anthropicModel, api: "openai-completions" } as Model<Api>;

  assert.equal(runtimeSupportsPdf(anthropicModel, limits.input), true);
  assert.equal(runtimeSupportsPdf(openaiResponsesModel, ["text", "image", "pdf"]), true);
  assert.equal(runtimeSupportsPdf(googleModel, ["text", "image", "pdf"]), true);
  assert.equal(runtimeSupportsPdf(completionsModel, ["text", "image", "pdf"]), false);

  const pdfBytes = buildSyntheticPdf(["Quarterly earnings grew 24%."]);
  const pdfBase64 = pdfBytes.toString("base64");
  const attachment = {
    id: "doc-q4",
    name: "q4-earnings.pdf",
    mimeType: "application/pdf",
    kind: "document" as const,
    size: pdfBytes.length,
    data: pdfBase64,
  };

  // Native PDF path
  const nativeMsg = chatMessageToPiMessage(
    { id: "m1", role: "user", content: "Analyze this", createdAt: 1, attachments: [attachment] },
    anthropicModel,
    true,
    undefined,
    true,
  );
  assert.ok(Array.isArray(nativeMsg.content));
  const pdfPart = nativeMsg.content.find(
    (part) => part.type === "image" && part.mimeType === "application/pdf",
  );
  assert.ok(pdfPart);

  // Anthropic onPayload rewrite: image -> document, preserving cache_control
  const anthropicRewritten = transformNativePdfPayload(
    {
      messages: [
        {
          role: "user",
          content: [
            {
              type: "image",
              source: { type: "base64", media_type: "application/pdf", data: pdfBase64 },
              cache_control: { type: "ephemeral" },
            },
          ],
        },
      ],
    },
    anthropicModel,
  ) as { messages: Array<{ content: Array<Record<string, unknown>> }> };
  assert.equal(anthropicRewritten.messages[0]?.content[0]?.type, "document");
  assert.deepEqual(anthropicRewritten.messages[0]?.content[0]?.cache_control, {
    type: "ephemeral",
  });

  // OpenAI Responses onPayload rewrite: input_image -> input_file with original filename
  const openaiRewritten = transformNativePdfPayload(
    {
      input: [
        {
          role: "user",
          content: [
            {
              type: "input_image",
              detail: "auto",
              image_url: `data:application/pdf;base64,${pdfBase64}`,
            },
          ],
        },
      ],
    },
    openaiResponsesModel,
  ) as { input: Array<{ content: Array<Record<string, unknown>> }> };
  assert.deepEqual(openaiRewritten.input[0]?.content[0], {
    type: "input_file",
    filename: "q4-earnings.pdf",
    file_data: `data:application/pdf;base64,${pdfBase64}`,
  });

  // Mid-thread model switch: journal holds native PDF part, switching to text-only model extracts text
  const switched = projectMessagesForModel([nativeMsg], false, false);
  const switchedUser = switched[0];
  assert.ok(switchedUser && "content" in switchedUser && Array.isArray(switchedUser.content));
  assert.equal(
    switchedUser.content.some((part) => part.type === "image"),
    false,
  );
  const joinedSwitchedText = switchedUser.content
    .filter((part): part is { type: "text"; text: string } => part.type === "text")
    .map((part) => part.text)
    .join("\n");
  assert.match(joinedSwitchedText, /q4-earnings\.pdf/u);
  assert.match(joinedSwitchedText, /Quarterly earnings grew 24%\./u);

  // Direct fallback path via toPiMessages(..., supportsPdf=false)
  const fallbackMsgs = toPiMessages(
    {
      chatId: "c1",
      providerId: "ollama",
      model: "llama3",
      messages: [{ role: "user", content: "Read it", attachments: [attachment] }],
    },
    completionsModel,
    false,
    false,
  );
  assert.match(JSON.stringify(fallbackMsgs[0]?.content), /Quarterly earnings grew 24%\./u);

  // Unavailable document notice
  const unavailable = chatMessageToPiMessage(
    {
      id: "m2",
      role: "user",
      content: "Missing",
      createdAt: 2,
      attachments: [{ ...attachment, data: undefined }],
    },
    anthropicModel,
    true,
    undefined,
    true,
  );
  assert.match(JSON.stringify(unavailable.content), /\[Document unavailable: q4-earnings\.pdf\]/u);
});

test("workspace read_file extracts bounded page-delimited text from PDFs for parent and subagent tools", async () => {
  const dir = await fs.mkdtemp(path.join(os.tmpdir(), "aiden-pdf-readfile-"));
  try {
    await fs.writeFile(
      path.join(dir, "spec.pdf"),
      buildSyntheticPdf(["Workspace PDF page one.", "Workspace PDF page two."], { compress: true }),
    );
    const parentTools = buildCodingTools(dir);
    const parentReadFile = parentTools.find((tool) => tool.name === "read_file");
    assert.ok(parentReadFile);
    const parentResult = await parentReadFile.execute("call-1", { path: "spec.pdf" });
    const parentText = parentResult.content
      .filter((part): part is { type: "text"; text: string } => part.type === "text")
      .map((part) => part.text)
      .join("\n");
    assert.match(parentText, /--- Page 1 ---/u);
    assert.match(parentText, /Workspace PDF page one\./u);
    assert.match(parentText, /--- Page 2 ---/u);
    assert.match(parentText, /Workspace PDF page two\./u);

    const subagentTools = buildSubagentCodingTools(dir, ["read_file"]);
    const subagentReadFile = subagentTools.find((tool) => tool.name === "read_file");
    assert.ok(subagentReadFile);
    const subagentResult = await subagentReadFile.execute("call-2", { path: "spec.pdf" });
    const subagentText = subagentResult.content
      .filter((part): part is { type: "text"; text: string } => part.type === "text")
      .map((part) => part.text)
      .join("\n");
    assert.match(subagentText, /Workspace PDF page one\./u);
  } finally {
    await fs.rm(dir, { recursive: true, force: true });
  }
});

test("bundled PDF capability survives vision-only provider metadata and non-vision PDF models fall back to text", () => {
  const catalog = {
    google: {
      models: {
        "gemini-2.5-pro": {
          modalities: { input: ["text", "image", "pdf"] },
          limit: { context: 1_048_576, output: 65_536 },
          reasoning: true,
        },
      },
    },
  };
  const limitsWithProviderVision = resolveProviderRuntimeLimits(
    catalog,
    {
      id: "google",
      kind: "openai",
      baseUrl: "https://generativelanguage.googleapis.com",
      modelMetadata: { "gemini-2.5-pro": { source: "provider", vision: true } },
    },
    "gemini-2.5-pro",
    { input: ["text", "image"] },
  );
  assert.deepEqual(limitsWithProviderVision.input, ["text", "image", "pdf"]);

  const nonVisionVertexModel = {
    id: "deepseek-v3.1-maas",
    provider: "google-vertex",
    api: "google-vertex",
    input: ["text"] as Array<"text" | "image">,
  } as unknown as Model<Api>;
  assert.equal(runtimeSupportsPdf(nonVisionVertexModel, ["text", "pdf"]), false);

  const visionVertexModel = {
    id: "gemini-2.5-pro",
    provider: "google-vertex",
    api: "google-vertex",
    input: ["text", "image"] as Array<"text" | "image">,
  } as unknown as Model<Api>;
  assert.equal(runtimeSupportsPdf(visionVertexModel, ["text", "image", "pdf"]), true);
});

test("screenshot trimming preserves native PDF parts while trimming older screenshots", () => {
  const pdfPart = { type: "image", mimeType: "application/pdf", data: "JVBERi0xLjQ=" };
  const imgA = { type: "image", mimeType: "image/png", data: "a".repeat(200) };
  const imgB = { type: "image", mimeType: "image/png", data: "b".repeat(200) };
  const messages = [{ role: "user", content: [pdfPart, imgA, imgB], timestamp: 1 }];
  const measured = measureInlineMedia(messages);
  assert.equal(measured.imageCount, 2);

  const trimmed = trimScreenshots(messages, undefined, {
    maxImages: 1,
    maxBytes: 1024,
    keepImages: 1,
    keepBytes: 1024,
  });
  const content = trimmed[0]!.content;
  assert.deepEqual(content[0], pdfPart);
  assert.equal(content[1]?.type, "text");
  assert.deepEqual(content[2], imgB);
});

test("context pressure draft projection charges bounded fallback text for staged PDFs on non-PDF models", async () => {
  const nonPdfDraft = draftAttachmentsForProjection(
    [
      {
        id: "doc-1",
        name: "report.pdf",
        kind: "document",
        mimeType: "application/pdf",
        textLength: 24_000,
      },
    ],
    false,
  );
  assert.equal(nonPdfDraft.extraTextChars, 23_999);
  assert.equal(nonPdfDraft.attachments?.[0]?.kind, "text");

  const nonPdfWithoutLength = draftAttachmentsForProjection(
    [{ id: "doc-2", name: "scan.pdf", kind: "document", mimeType: "application/pdf" }],
    false,
  );
  assert.equal(nonPdfWithoutLength.extraTextChars, DEFAULT_MAX_PDF_TEXT_CHARS - 1);

  const nativePdfDraft = draftAttachmentsForProjection(
    [
      {
        id: "doc-1",
        name: "report.pdf",
        kind: "document",
        mimeType: "application/pdf",
        textLength: 24_000,
      },
    ],
    true,
  );
  assert.equal(nativePdfDraft.extraTextChars, 0);
  assert.equal(nativePdfDraft.attachments?.[0]?.kind, "document");
  const nativeMsg = draftUserPiMessage(
    "Check this",
    nativePdfDraft.attachments,
    true,
    undefined,
    true,
  );
  assert.ok(
    Array.isArray(nativeMsg.content) &&
      nativeMsg.content.some(
        (part) => part.type === "image" && part.mimeType === "application/pdf",
      ),
  );

  // Verify async worker cache warming populates extraction for synchronous prompt projection
  const pdfBase64 = buildSyntheticPdf(["Warmed worker text."]).toString("base64");
  await warmPdfTextCacheFromBase64([pdfBase64]);
  const fallbackMsg = draftUserPiMessage(
    "Summarize",
    [
      {
        id: "doc-3",
        name: "warmed.pdf",
        kind: "document",
        mimeType: "application/pdf",
        size: Buffer.from(pdfBase64, "base64").length,
        data: pdfBase64,
      },
    ],
    false,
    undefined,
    false,
  );
  assert.match(JSON.stringify(fallbackMsg.content), /Warmed worker text\./u);
});

test("extractPdfTextFromBase64ForPrompt and warmPdfTextCacheFromBase64 reuse a bounded collision-free base64 LRU cache", async () => {
  resetPdfExtractionCachesForTests();

  // 1) Cache hit avoids re-decoding/hashing while formatting each caller's filename cleanly.
  const pdfBase64 = buildSyntheticPdf(["Alpha beta gamma delta epsilon."]).toString("base64");
  const first = extractPdfTextFromBase64ForPrompt(pdfBase64, "first.pdf");
  assert.match(first, /first\.pdf/u);
  assert.match(first, /Alpha beta gamma delta epsilon\./u);
  let stats = getPdfBase64CacheStatsForTests();
  assert.equal(stats.entries, 1);
  assert.equal(stats.totalChars, pdfBase64.length);
  assert.equal(stats.misses, 1);
  assert.equal(stats.hits, 0);

  const second = extractPdfTextFromBase64ForPrompt(pdfBase64, "renamed.pdf");
  assert.match(second, /renamed\.pdf/u);
  assert.match(second, /Alpha beta gamma delta epsilon\./u);
  stats = getPdfBase64CacheStatsForTests();
  assert.equal(stats.hits, 1);
  assert.equal(stats.misses, 1);

  // Repeated warmPdfTextCacheFromBase64 on an already-cached payload is a pure hit.
  await warmPdfTextCacheFromBase64([pdfBase64]);
  stats = getPdfBase64CacheStatsForTests();
  assert.equal(stats.hits, 2);
  assert.equal(stats.misses, 1);

  // 2) Distinct maxChars values stay isolated without double-counting cached base64 chars.
  const longPdfBase64 = buildSyntheticPdf(["W".repeat(500)]).toString("base64");
  const full = extractPdfTextFromBase64ForPrompt(longPdfBase64, "long.pdf", 2_000);
  const short = extractPdfTextFromBase64ForPrompt(longPdfBase64, "long.pdf", 40);
  assert.ok(full.length > short.length);
  assert.match(short, /truncated/iu);
  const shortAgain = extractPdfTextFromBase64ForPrompt(longPdfBase64, "long.pdf", 40);
  assert.equal(shortAgain, short);
  stats = getPdfBase64CacheStatsForTests();
  assert.equal(stats.entries, 2);
  assert.equal(stats.totalChars, pdfBase64.length + longPdfBase64.length);

  // 3) Corrupt / non-PDF base64 payloads cache error results deterministically.
  const corruptBase64 = Buffer.from("not-a-valid-pdf-payload", "utf8").toString("base64");
  const corrupt1 = extractPdfTextFromBase64ForPrompt(corruptBase64, "broken.pdf");
  const corrupt2 = extractPdfTextFromBase64ForPrompt(corruptBase64, "broken.pdf");
  assert.equal(corrupt1, corrupt2);
  assert.match(corrupt1, /broken\.pdf/u);

  // 4) Entry-count cap enforces strict LRU eviction (touching oldest promotes it).
  resetPdfExtractionCachesForTests();
  const maxEntries = getPdfBase64CacheStatsForTests().maxEntries;
  const smallPayloads: string[] = [];
  for (let i = 0; i < maxEntries; i += 1) {
    const b64 = buildSyntheticPdf([`Doc number ${i}`]).toString("base64");
    smallPayloads.push(b64);
    extractPdfTextFromBase64ForPrompt(b64, `doc_${i}.pdf`);
  }
  // Touch payload 0 so payload 1 becomes the LRU victim.
  extractPdfTextFromBase64ForPrompt(smallPayloads[0]!, "doc_0.pdf");
  const extraPayload = buildSyntheticPdf(["Doc overflow"]).toString("base64");
  extractPdfTextFromBase64ForPrompt(extraPayload, "overflow.pdf");

  stats = getPdfBase64CacheStatsForTests();
  assert.equal(stats.entries, maxEntries);
  const hitsBefore = stats.hits;
  const missesBefore = stats.misses;
  // Payload 0 must still be a hit; payload 1 must have been evicted (miss).
  extractPdfTextFromBase64ForPrompt(smallPayloads[0]!, "doc_0.pdf");
  assert.equal(getPdfBase64CacheStatsForTests().hits, hitsBefore + 1);
  extractPdfTextFromBase64ForPrompt(smallPayloads[1]!, "doc_1.pdf");
  assert.equal(getPdfBase64CacheStatsForTests().misses, missesBefore + 1);

  // 5) Byte/char cap bounds total retained memory across repeated multi-MB PDFs.
  resetPdfExtractionCachesForTests();
  const maxCharsCap = getPdfBase64CacheStatsForTests().maxChars;
  // Each padded PDF is ~3.5 MiB raw (~4.67M base64 chars), so 8 distinct PDFs
  // total ~37M chars (> 24 MiB cap) and must evict older entries to stay bounded.
  const pad = Buffer.alloc(3_500_000, 0x41);
  for (let i = 0; i < 8; i += 1) {
    const bigPdf = Buffer.concat([
      Buffer.from(`%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n% doc-${i}-`),
      pad,
      Buffer.from("\n%%EOF\n"),
    ]);
    const bigB64 = bigPdf.toString("base64");
    extractPdfTextFromBase64ForPrompt(bigB64, `big_${i}.pdf`);
    const current = getPdfBase64CacheStatsForTests();
    assert.ok(
      current.totalChars <= maxCharsCap,
      `base64 cache chars ${current.totalChars} exceeded cap ${maxCharsCap} after doc ${i}`,
    );
    assert.ok(current.entries <= current.maxEntries);
  }
  const afterBig = getPdfBase64CacheStatsForTests();
  assert.ok(afterBig.entries > 0 && afterBig.entries < 8);
  assert.ok(afterBig.totalChars <= maxCharsCap);

  // 6) A single payload larger than maxCharsCap must NOT evict existing entries
  //    and still returns the exact extracted result via the SHA-256 cache.
  const entriesBeforeOversized = afterBig.entries;
  const charsBeforeOversized = afterBig.totalChars;
  const oversizedBase64 = "A".repeat(maxCharsCap + 1024);
  const oversizedOut = extractPdfTextFromBase64ForPrompt(oversizedBase64, "giant.pdf");
  assert.match(oversizedOut, /giant\.pdf/u);
  const afterOversized = getPdfBase64CacheStatsForTests();
  assert.equal(afterOversized.entries, entriesBeforeOversized);
  assert.equal(afterOversized.totalChars, charsBeforeOversized);

  resetPdfExtractionCachesForTests();
});
