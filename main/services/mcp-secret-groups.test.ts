import assert from "node:assert/strict";
import test from "node:test";
import { redactModelText } from "../shared/redaction.js";
import {
  clearMcpServerRegisteredSecrets,
  openMcpServerSecretScope,
  registerLiveMcpServerSecrets,
  replaceMcpServerOAuthSecrets,
} from "./mcp-secret-groups.js";

const LIVE = "live-opaque-mcp-secret-1111";
const DRAFT = "draft-opaque-mcp-secret-2222";
const OAUTH = "oauth-opaque-token-3333";

test("a status draft scope never replaces or un-redacts a live server's registered secrets", (t) => {
  const serverId = "test-mcp-secret-groups-draft";
  t.after(() => clearMcpServerRegisteredSecrets(serverId));
  registerLiveMcpServerSecrets({ id: serverId, headers: { "X-Api-Key": LIVE } });
  replaceMcpServerOAuthSecrets(serverId, { access_token: OAUTH });
  assert.equal(redactModelText(`live ${LIVE}`).includes(LIVE), false);
  assert.equal(redactModelText(`oauth ${OAUTH}`).includes(OAUTH), false);

  // Settings "test" draft registers a different token in a disposable scope.
  const draft = openMcpServerSecretScope(serverId);
  draft.replace({ id: serverId, headers: { "X-Api-Key": DRAFT } });
  assert.equal(redactModelText(`live ${LIVE}`).includes(LIVE), false);
  assert.equal(redactModelText(`draft ${DRAFT}`).includes(DRAFT), false);
  draft.release();
  assert.equal(redactModelText(`live ${LIVE}`).includes(LIVE), false);
  assert.equal(redactModelText(`draft ${DRAFT}`), `draft ${DRAFT}`);
  assert.equal(redactModelText(`oauth ${OAUTH}`).includes(OAUTH), false);

  clearMcpServerRegisteredSecrets(serverId);
  assert.equal(redactModelText(`live ${LIVE}`), `live ${LIVE}`);
  assert.equal(redactModelText(`oauth ${OAUTH}`), `oauth ${OAUTH}`);
});

test("disconnect cleanup also drops an unreleased scope group", (t) => {
  const serverId = "test-mcp-secret-groups-clear";
  t.after(() => clearMcpServerRegisteredSecrets(serverId));
  const scope = openMcpServerSecretScope(serverId);
  scope.replace({ id: serverId, headers: { "X-Api-Key": DRAFT } });
  assert.equal(redactModelText(`draft ${DRAFT}`).includes(DRAFT), false);
  clearMcpServerRegisteredSecrets(serverId);
  assert.equal(redactModelText(`draft ${DRAFT}`), `draft ${DRAFT}`);
  scope.release();
});
