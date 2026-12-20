import assert from "node:assert/strict";
import test from "node:test";
import { AppProposalService, type StoredAppProposal } from "./app-proposals/service.js";
import { providerEditDigest } from "./app-proposals/provider-edit-digest.js";
import { createAidenManageProvidersTool } from "./provider-manage-tool.js";
import type { StoredProvider } from "./types.js";
import type { AppProposalRef } from "../../renderer/shared/app-proposals.js";
import { isCustomProviderId } from "./custom-provider-id.js";

test("aiden_manage_providers lists providers, validates baseUrl, and creates custom: provider cards", async () => {
  let stored: StoredAppProposal[] = [];
  const proposals = new AppProposalService({
    load: async () => structuredClone(stored),
    save: async (items) => {
      stored = structuredClone(items);
    },
    onChanged: () => undefined,
  });
  const presented: AppProposalRef[] = [];
  const saved: StoredProvider = {
    id: "custom:saved",
    label: "Saved",
    kind: "openai",
    baseUrl: "https://saved.example.com/v1",
    needsKey: false,
    models: ["one"],
  };
  const tool = createAidenManageProvidersTool({
    chatId: "chat-1",
    workspaceId: "ws-1",
    createProposal: (input) => proposals.create(input),
    present: (ref) => presented.push(ref),
    port: {
      listProviders: async () => [
        {
          id: "ollama",
          label: "Ollama",
          kind: "openai",
          baseUrl: "http://127.0.0.1:11434/v1",
          needsKey: false,
          hasKey: false,
          models: ["qwen3:8b"],
        },
      ],
      getStoredProvider: async (id) => (id === saved.id ? saved : undefined),
      getModelSettings: async () => ({ pinnedModels: [], hiddenModelsByProvider: {} }),
    },
  });

  const listed = JSON.parse(
    (
      (await tool.execute("p1", { action: "list" }, undefined, undefined)).content[0] as {
        text: string;
      }
    ).text,
  );
  assert.equal(listed.providers.length, 1);

  // Rejects credential-bearing baseUrl.
  await assert.rejects(
    tool.execute(
      "p-bad",
      {
        action: "propose_add_custom",
        label: "Bad",
        kind: "openai",
        baseUrl: "https://user:secret@openrouter.ai/api/v1",
      },
      undefined,
      undefined,
    ),
    /must not contain embedded credentials/u,
  );

  const proposed = JSON.parse(
    (
      (
        await tool.execute(
          "p2",
          {
            action: "propose_add_custom",
            label: "OpenRouter",
            kind: "openai",
            baseUrl: "https://openrouter.ai/api/v1",
            needsKey: true,
          },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  assert.equal(proposed.status, "proposal_shown");
  assert.equal(proposed.requiresApiKey, true);
  assert.equal(isCustomProviderId(proposed.providerId), true);
  assert.equal(presented.length, 1);

  const view = await proposals.get(proposed.proposalId);
  assert.equal(view?.kind, "provider.save");
  assert.equal(view?.secretFields?.[0].key, "apiKey");

  // An edit card pins the saved provider, but not its discovered models.
  const edited = JSON.parse(
    (
      (
        await tool.execute(
          "p3",
          { action: "propose_edit_custom", providerId: saved.id, label: "Renamed" },
          undefined,
          undefined,
        )
      ).content[0] as { text: string }
    ).text,
  );
  const payload = stored.find((p) => p.id === edited.proposalId)?.payload as {
    editOfDigest?: string;
  };
  assert.equal(payload.editOfDigest, providerEditDigest({ ...saved, models: ["two"] }));
  assert.notEqual(
    payload.editOfDigest,
    providerEditDigest({ ...saved, baseUrl: "https://moved.example.com/v1" }),
  );
});
