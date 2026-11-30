import assert from "node:assert/strict";
import test from "node:test";
import {
  attachImageAssetToChat,
  dispatchSendImageToChat,
  loadImageAssetAsAttachment,
  parseSendImageToChatDetail,
  SEND_IMAGE_TO_CHAT_EVENT,
  subscribeSendImageToChat,
  uint8ArrayToBase64,
} from "./send-image-to-chat";
import type { Attachment } from "./types";

const PNG_BYTES = new Uint8Array([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a,
  0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
]);
const JPEG_BYTES = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46]);

test("parseSendImageToChatDetail accepts valid assetId details and rejects malformed payloads", () => {
  assert.deepEqual(parseSendImageToChatDetail({ assetId: "abc123", name: "Hero" }), {
    assetId: "abc123",
    name: "Hero",
  });
  assert.equal(parseSendImageToChatDetail(null), null);
  assert.equal(parseSendImageToChatDetail({}), null);
  assert.equal(parseSendImageToChatDetail({ assetId: "   " }), null);
  assert.equal(parseSendImageToChatDetail(["abc"]), null);
});

test("loadImageAssetAsAttachment loads bytes via read-bytes IPC by default without fetch", async () => {
  const requests: unknown[] = [];
  const attachment = await loadImageAssetAsAttachment(
    { assetId: "deadbeef12345678", name: "Poster" },
    {
      imageAction: async (req) => {
        requests.push(req);
        return { ok: true, bytes: PNG_BYTES, mimeType: "image/png" };
      },
      nextId: () => "att-ipc",
    },
  );

  assert.deepEqual(requests, [{ op: "read-bytes", assetId: "deadbeef12345678" }]);
  assert.deepEqual(attachment, {
    id: "att-ipc",
    name: "Poster.png",
    mimeType: "image/png",
    size: PNG_BYTES.byteLength,
    kind: "image",
    data: uint8ArrayToBase64(PNG_BYTES),
  });
});

test("loadImageAssetAsAttachment resolves asset bytes via view action when fetchImpl is injected and sniffs raster MIME type", async () => {
  const requests: unknown[] = [];
  const fetchedUrls: string[] = [];
  const attachment = await loadImageAssetAsAttachment(
    { assetId: "deadbeef12345678", name: "Poster" },
    {
      imageAction: async (req) => {
        requests.push(req);
        return { ok: true, url: "aiden-asset://studio/deadbeef12345678" };
      },
      fetchImpl: (async (url: string | URL | Request) => {
        fetchedUrls.push(String(url));
        return new Response(PNG_BYTES, { status: 200, headers: { "content-type": "application/octet-stream" } });
      }) as typeof fetch,
      nextId: () => "att-1",
    },
  );

  assert.deepEqual(requests, [{ op: "view", assetId: "deadbeef12345678" }]);
  assert.deepEqual(fetchedUrls, ["aiden-asset://studio/deadbeef12345678"]);
  assert.deepEqual(attachment, {
    id: "att-1",
    name: "Poster.png",
    mimeType: "image/png",
    size: PNG_BYTES.byteLength,
    kind: "image",
    data: uint8ArrayToBase64(PNG_BYTES),
  });
});

test("loadImageAssetAsAttachment fails clearly when asset view or fetch fails", async () => {
  await assert.rejects(
    loadImageAssetAsAttachment(
      { assetId: "missing" },
      {
        imageAction: async () => ({ ok: false, reason: "not-found", message: "Image not found." }),
      },
    ),
    /Image not found/u,
  );

  await assert.rejects(
    loadImageAssetAsAttachment(
      { assetId: "broken" },
      {
        imageAction: async () => ({ ok: true, url: "aiden-asset://broken" }),
        fetchImpl: (async () => new Response(null, { status: 500 })) as typeof fetch,
      },
    ),
    /couldn't read the image bytes/u,
  );
});

test("attachImageAssetToChat opens a chat draft in the active workspace with the loaded attachment", async () => {
  const opened: Array<{ workspaceId: string; attachments?: readonly Attachment[] }> = [];
  const chatId = await attachImageAssetToChat(
    { assetId: "cafe0123456789" },
    {
      workspaceId: "ws-42",
      imageAction: async () => ({ ok: true, url: "aiden-asset://cafe" }),
      fetchImpl: (async () => new Response(JPEG_BYTES, { status: 200 })) as typeof fetch,
      nextId: () => "att-jpeg",
      openNewChatIn: async (workspaceId, _initialText, options) => {
        opened.push({ workspaceId, attachments: options?.attachments });
        return "draft-1";
      },
    },
  );

  assert.equal(chatId, "draft-1");
  assert.equal(opened.length, 1);
  assert.equal(opened[0]!.workspaceId, "ws-42");
  assert.equal(opened[0]!.attachments?.length, 1);
  assert.equal(opened[0]!.attachments![0]!.mimeType, "image/jpeg");
  assert.equal(opened[0]!.attachments![0]!.name, "studio-image-cafe0123.jpg");
});

test("subscribeSendImageToChat receives dispatched custom events and ignores invalid details", () => {
  const target = new EventTarget();
  const received: Array<{ assetId: string; name?: string }> = [];
  const unsubscribe = subscribeSendImageToChat((detail) => received.push(detail), target);

  dispatchSendImageToChat({ assetId: "asset-1", name: "Banner" }, target);
  target.dispatchEvent(new CustomEvent(SEND_IMAGE_TO_CHAT_EVENT, { detail: { assetId: "" } }));
  unsubscribe();
  dispatchSendImageToChat({ assetId: "asset-2" }, target);

  assert.deepEqual(received, [{ assetId: "asset-1", name: "Banner" }]);
});
