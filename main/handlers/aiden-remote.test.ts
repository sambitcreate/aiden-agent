import assert from "node:assert/strict";
import test from "node:test";
import { readFile } from "node:fs/promises";
import {
  parseAidenPairingRequestDecision,
  parseAidenPairingRequestId,
  parseAidenRemoteConnectionMode,
  parseAidenRemoteScopedIdentifier,
  parseAidenRemoteTakeoverToken,
  parseAidenRemoteTransport,
} from "./aiden-remote-parse.js";
import { createLazyIpcGroup, type IpcInvokeHandler, type LazyIpcPorts } from "./lazy-ipc-core.js";
import { loadRemoteCompanionHandlerGroups } from "./remote-companion-groups.js";

test("Remote Access IPC parsers accept only exact transport values", () => {
  assert.equal(parseAidenRemoteConnectionMode("lan"), "lan");
  assert.equal(parseAidenRemoteConnectionMode("tailscale"), "tailscale");
  assert.equal(parseAidenRemoteConnectionMode("both"), "both");
  assert.equal(parseAidenRemoteTransport("lan"), "lan");
  assert.equal(parseAidenRemoteTransport("tailscale"), "tailscale");
  for (const invalid of [undefined, null, true, "LAN", "both", ["lan"], { value: "lan" }]) {
    assert.throws(() => parseAidenRemoteTransport(invalid), /invalid/iu);
  }
});

test("Remote approval IPC identifiers are bounded and path-safe", () => {
  for (const value of ["chat-1", "approval_1", "stream:one", "chat.fixture"]) {
    assert.equal(parseAidenRemoteScopedIdentifier(value), value);
  }
  for (const invalid of ["", "../chat", "chat/one", "chat one", "A".repeat(129), null]) {
    assert.throws(() => parseAidenRemoteScopedIdentifier(invalid), /invalid/iu);
  }
});

test("Tailscale takeover IPC accepts only one exact opaque review token", () => {
  const token = "A".repeat(32);
  assert.equal(parseAidenRemoteTakeoverToken(token), token);
  for (const invalid of [
    undefined,
    null,
    "A".repeat(31),
    "A".repeat(33),
    `${"A".repeat(31)}+`,
    { token },
  ]) {
    assert.throws(() => parseAidenRemoteTakeoverToken(invalid), /invalid/iu);
  }
});

test("Remote approval IPC is bound to the current main-frame document across awaits", async () => {
  const source = await readFile(new URL("./aiden-remote.ts", import.meta.url), "utf8");
  const approvalHandlers = source.slice(
    source.indexOf('"remote:getPendingApproval": {'),
    source.indexOf('"remote:setEnabled": {'),
  );
  assert.match(approvalHandlers, /rendererDocumentOwner\(/u);
  assert.match(approvalHandlers, /owner\.isDestroyed\(\)/u);
  assert.doesNotMatch(approvalHandlers, /async \(_event/u);
});

test("saved endpoint repair is an explicit IPC action", async () => {
  const source = await readFile(new URL("./aiden-remote.ts", import.meta.url), "utf8");
  assert.match(source, /"remote:moveToAvailablePort": \{/u);
  assert.match(source, /service\.moveToAvailablePort\(\)/u);
});

test("pairing TLS probe failures resolve as a structured IPC outcome", async () => {
  const source = await readFile(new URL("./aiden-remote.ts", import.meta.url), "utf8");
  const handler = source.slice(
    source.indexOf('"remote:beginPairing": {'),
    source.indexOf('"remote:closePairing": {'),
  );
  assert.match(handler, /AidenRemoteTlsEndpointError/u);
  assert.match(handler, /ok: false as const/u);
  assert.match(handler, /code: error\.code/u);
});

test("guided setup IPC binds the acknowledgement to its live document and settings", async () => {
  const source = await readFile(new URL("./aiden-remote.ts", import.meta.url), "utf8");
  const handler = source.slice(
    source.indexOf('"remote:setupPairing": {'),
    source.indexOf('"remote:beginPairing": {'),
  );
  assert.match(handler, /rendererDocumentOwner/u);
  assert.match(handler, /parseAidenRemoteTransport\(transport\)/u);
  assert.match(handler, /typeof review.enabled !== "boolean"/u);
  assert.match(handler, /parseAidenRemoteConnectionMode\(review.connectionMode\)/u);
  assert.match(handler, /service.setupPairing/u);
  assert.match(handler, /AidenRemoteTlsEndpointError/u);
  assert.match(handler, /ok: false as const/u);
  assert.match(handler, /!owner.isDestroyed\(\)/u);
});

test("connection request IPC accepts only well-formed request ids and an explicit decision", () => {
  const requestId = `pairreq_${"A".repeat(32)}`;
  assert.equal(parseAidenPairingRequestId(requestId), requestId);
  for (const invalid of [
    undefined,
    `pairreq_${"A".repeat(31)}`,
    `pairing_${"A".repeat(32)}`,
    `pairreq_${"A".repeat(31)}/`,
    [requestId],
  ]) {
    assert.throws(() => parseAidenPairingRequestId(invalid), /invalid/iu);
  }
  assert.equal(parseAidenPairingRequestDecision("allow"), "allow");
  assert.equal(parseAidenPairingRequestDecision("deny"), "deny");
  for (const invalid of [undefined, true, "Allow", "approve", { decision: "allow" }]) {
    assert.throws(() => parseAidenPairingRequestDecision(invalid), /invalid/iu);
  }
});

test("turning Remote on loads the devices handler group so paired devices can reach Simulators", async () => {
  const ports: LazyIpcPorts = {
    handle: () => {},
    capture: (register) => {
      const captured = new Map<string, IpcInvokeHandler>();
      register();
      captured.set("devices:get-state", () => null);
      return captured;
    },
    beforeLoad: () => undefined,
  };
  const registered: string[] = [];
  const groupFor = (name: string) =>
    createLazyIpcGroup(
      ports,
      {
        name,
        channels: ["devices:get-state"],
        policies: { "devices:get-state": "main-window" },
      },
      async () => () => {
        registered.push(name);
      },
    );
  const groups = [groupFor("chats"), groupFor("devices")];

  await loadRemoteCompanionHandlerGroups(groups, { devicesEnabled: false });
  assert.deepEqual(registered, [], "With Simulators off, Remote loads no extra handler group");

  await loadRemoteCompanionHandlerGroups(groups, { devicesEnabled: true });
  await loadRemoteCompanionHandlerGroups(groups, { devicesEnabled: true });
  assert.deepEqual(
    registered,
    ["devices"],
    "Only the devices group registers, once, however often Remote is enabled",
  );
  assert.equal(groups[1]?.isLoaded(), true);
  assert.equal(groups[0]?.isLoaded(), false);
});
