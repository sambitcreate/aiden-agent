import assert from "node:assert/strict";

/** The pinned OpenAI serializer accepts string or structured text content. */
export function decodeSetupTextContent(content) {
  if (typeof content === "string" && content.length > 0) return content;
  assert.ok(Array.isArray(content) && content.length === 1, "Expected exactly one text part.");
  const part = content[0];
  assert.ok(part && typeof part === "object" && !Array.isArray(part), "Expected a plain text part.");
  assert.deepEqual(Object.keys(part).sort(), ["text", "type"], "Unexpected text-part fields.");
  assert.equal(part.type, "text"); assert.equal(typeof part.text, "string"); assert.ok(part.text.length > 0);
  return part.text;
}

export function assertSetupPrompt(messages) {
  assert.ok(Array.isArray(messages));
  assert.ok(messages.every(message => message && typeof message === "object" && !Array.isArray(message)));
  const users = messages.filter(message => message.role === "user");
  assert.equal(users.length, 1, "Expected exactly one foreground user message.");
  assert.deepEqual(Object.keys(users[0]).sort(), ["content", "role"], "Unexpected user-message fields.");
  const text = decodeSetupTextContent(users[0].content);
  assert.equal(text, "Verify managed setup");
  return text;
}

/** Original remote.json stores numeric revocation timestamps for distinct devices. */
export function assertStoppedSetupLaunches(devices) {
  assert.ok(Array.isArray(devices)); assert.equal(devices.length, 2);
  const ids = new Set();
  for (const device of devices) {
    assert.equal(typeof device.id, "string"); assert.ok(device.id.length > 0); assert.equal(ids.has(device.id), false);
    ids.add(device.id);
    assert.ok(Number.isSafeInteger(device.revokedAt) && device.revokedAt >= 0, "A launch must have its original numeric revocation timestamp.");
  }
  return [...ids];
}
