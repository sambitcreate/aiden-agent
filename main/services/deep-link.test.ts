import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { formatCopyableChatDeepLink } from "../../renderer/shared/deep-link.js";
import {
  AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV,
  DEEP_LINK_CHAT_NOT_FOUND_PATH,
  createDeepLinkCoordinator,
  extractDeepLinkCandidateFromArgv,
  formatChatDeepLink,
  parseChatDeepLink,
  shouldRegisterDeepLinkProtocol,
} from "./deep-link.js";

describe("parseChatDeepLink", () => {
  test("accepts canonical aiden://chat/<id> links with SAFE_CHAT_ID characters", () => {
    assert.deepEqual(parseChatDeepLink("aiden://chat/abc-123_45.6:78"), {
      kind: "chat",
      chatId: "abc-123_45.6:78",
    });
    assert.deepEqual(parseChatDeepLink("AIDEN://CHAT/CaseSensitiveId"), {
      kind: "chat",
      chatId: "CaseSensitiveId",
    });
    const maxLenId = "a".repeat(160);
    assert.deepEqual(parseChatDeepLink(`aiden://chat/${maxLenId}`), {
      kind: "chat",
      chatId: maxLenId,
    });
  });

  test("rejects non-allowlisted schemes, hosts, paths, queries, fragments, and unsafe IDs", () => {
    const rejected = [
      "",
      "not a url",
      "https://chat/abc",
      "file:///etc/passwd",
      "aiden:chat/abc",
      "aiden://settings",
      "aiden://settings/general",
      "aiden://chat",
      "aiden://chat/",
      "aiden://chat/.",
      "aiden://chat/..",
      "aiden://chat/../etc/passwd",
      "aiden://chat/foo/../bar",
      "aiden://chat/abc/extra",
      "aiden://chat/abc/",
      "aiden://chat/abc?cmd=foo",
      "aiden://chat/abc?",
      "aiden://chat/abc#section",
      "aiden://chat/abc#",
      "aiden://chat/%2e%2e",
      "aiden://chat/abc%20def",
      "aiden://user@chat/abc",
      "aiden://chat:8080/abc",
      "aiden://chat/has space",
      "aiden://chat/bad\\slash",
      `aiden://chat/${"a".repeat(161)}`,
      // Non-NFKC fullwidth character
      "aiden://chat/\uFF21bc",
    ];
    for (const candidate of rejected) {
      assert.equal(parseChatDeepLink(candidate), null, `Expected rejection for ${candidate}`);
    }
  });
});

describe("formatChatDeepLink", () => {
  test("formats valid IDs and rejects invalid ones", () => {
    assert.equal(formatChatDeepLink("chat-123"), "aiden://chat/chat-123");
    assert.equal(formatChatDeepLink(""), null);
    assert.equal(formatChatDeepLink(".."), null);
    assert.equal(formatChatDeepLink("a/b"), null);
    assert.equal(formatChatDeepLink("a".repeat(161)), null);
  });
});

describe("extractDeepLinkCandidateFromArgv", () => {
  test("returns the first aiden: argument and ignores unrelated flags", () => {
    assert.equal(extractDeepLinkCandidateFromArgv(["--inspect", "/tmp/file"]), null);
    assert.equal(
      extractDeepLinkCandidateFromArgv(["--flag", "aiden://chat/abc-1", "aiden://chat/abc-2"]),
      "aiden://chat/abc-1",
    );
    assert.equal(extractDeepLinkCandidateFromArgv(["AIDEN://settings"]), "AIDEN://settings");
  });
});

describe("shouldRegisterDeepLinkProtocol", () => {
  test("packaged builds register the OS handler; dev/E2E runs only with explicit opt-in", () => {
    assert.equal(shouldRegisterDeepLinkProtocol(true, {}), true);
    assert.equal(shouldRegisterDeepLinkProtocol(false, {}), false);
    assert.equal(
      shouldRegisterDeepLinkProtocol(false, { [AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV]: "0" }),
      false,
    );
    assert.equal(
      shouldRegisterDeepLinkProtocol(false, { [AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV]: "1" }),
      true,
    );
  });
});

describe("formatCopyableChatDeepLink", () => {
  test("only saved ordinary chats in an existing workspace can copy a link", () => {
    assert.equal(
      formatCopyableChatDeepLink({ id: "chat-regular", workspaceId: "ws-1" }, true),
      "aiden://chat/chat-regular",
    );
    // Temporary chats are hidden from deep-link intake and listRegular.
    assert.equal(
      formatCopyableChatDeepLink({ id: "chat-temp", workspaceId: "ws-1", ephemeral: true }, true),
      null,
    );
    assert.equal(
      formatCopyableChatDeepLink({ id: "chat-assistant", workspaceId: "assistant" }, true),
      null,
    );
    assert.equal(
      formatCopyableChatDeepLink({ id: "chat-bot", workspaceId: "ws-1", botId: "bot-1" }, true),
      null,
    );
    assert.equal(
      formatCopyableChatDeepLink(
        {
          id: "chat-feature",
          workspaceId: "ws-1",
          owner: { kind: "design-project", projectId: "project-1" },
        },
        true,
      ),
      null,
    );
    assert.equal(
      formatCopyableChatDeepLink({ id: "chat-orphan", workspaceId: "removed" }, false),
      null,
    );
    assert.equal(formatCopyableChatDeepLink(undefined, true), null);
  });
});

describe("createDeepLinkCoordinator", () => {
  const workspace = { id: "ws-1" };

  test("queues cold-start deep links until markReadyAndFlush and navigates when regular chat exists", async () => {
    const navigated: string[] = [];
    const warnings: unknown[][] = [];
    const coordinator = createDeepLinkCoordinator({
      listRegularChats: async () => [{ id: "chat-valid", workspaceId: workspace.id }],
      listWorkspaces: async () => [workspace],
      navigateToPath: async (targetPath) => {
        navigated.push(targetPath);
      },
      logWarn: (...args) => warnings.push(args),
    });

    assert.equal(coordinator.handleIncomingUrl("aiden://chat/chat-valid"), "queued");
    assert.equal(coordinator.hasPending(), true);
    assert.deepEqual(navigated, []);

    await coordinator.markReadyAndFlush();
    assert.equal(coordinator.hasPending(), false);
    assert.deepEqual(navigated, ["/chat/chat-valid"]);
    assert.deepEqual(warnings, []);
  });

  test("keeps every cold-start link queued before readiness and flushes them in order", async () => {
    const navigated: string[] = [];
    const coordinator = createDeepLinkCoordinator({
      listRegularChats: async () => [
        { id: "chat-first", workspaceId: workspace.id },
        { id: "chat-second", workspaceId: workspace.id },
      ],
      listWorkspaces: async () => [workspace],
      navigateToPath: async (targetPath) => {
        navigated.push(targetPath);
      },
      logWarn: () => {},
    });

    assert.equal(coordinator.handleIncomingUrl("aiden://chat/chat-first"), "queued");
    assert.equal(coordinator.handleIncomingUrl("aiden://chat/chat-second"), "queued");
    await coordinator.markReadyAndFlush();
    assert.deepEqual(navigated, ["/chat/chat-first", "/chat/chat-second"]);
  });

  test("rejects invalid deep links with a warning and zero navigation side effects", async () => {
    const navigated: string[] = [];
    const warnings: unknown[][] = [];
    const coordinator = createDeepLinkCoordinator({
      listRegularChats: async () => [{ id: "chat-valid", workspaceId: workspace.id }],
      listWorkspaces: async () => [workspace],
      navigateToPath: async (targetPath) => {
        navigated.push(targetPath);
      },
      logWarn: (...args) => warnings.push(args),
    });

    await coordinator.markReadyAndFlush();
    assert.equal(coordinator.handleIncomingUrl("aiden://settings"), "rejected");
    assert.equal(coordinator.handleIncomingUrl("aiden://chat/../etc/passwd"), "rejected");
    assert.equal(coordinator.handleIncomingUrl("aiden://chat/chat-valid?cmd=foo"), "rejected");
    assert.equal(coordinator.handleArgv(["--arg", "aiden://bad"]), "rejected");
    assert.deepEqual(navigated, []);
    assert.equal(warnings.length, 4);
  });

  test("routes well-formed missing or non-regular chat IDs to the not-found toast path", async () => {
    const navigated: string[] = [];
    const coordinator = createDeepLinkCoordinator({
      listRegularChats: async () => [{ id: "regular-1", workspaceId: workspace.id }],
      listWorkspaces: async () => [workspace],
      navigateToPath: async (targetPath) => {
        navigated.push(targetPath);
      },
      logWarn: () => {},
    });

    await coordinator.markReadyAndFlush();
    assert.equal(coordinator.handleArgv(["--flag", "aiden://chat/missing-chat"]), "dispatched");
    await coordinator.markReadyAndFlush();
    assert.deepEqual(navigated, [DEEP_LINK_CHAT_NOT_FOUND_PATH]);
  });

  test("routes Assistant threads and removed-workspace chats to not-found instead of opening them", async () => {
    const navigated: string[] = [];
    const coordinator = createDeepLinkCoordinator({
      // listRegular includes Assistant threads and stale chats from removed workspaces.
      listRegularChats: async () => [
        { id: "assistant-thread", workspaceId: "assistant" },
        { id: "removed-workspace-chat", workspaceId: "removed-workspace" },
        { id: "chat-live", workspaceId: workspace.id },
      ],
      listWorkspaces: async () => [workspace],
      navigateToPath: async (targetPath) => {
        navigated.push(targetPath);
      },
      logWarn: () => {},
    });

    await coordinator.markReadyAndFlush();
    assert.equal(coordinator.handleIncomingUrl("aiden://chat/assistant-thread"), "dispatched");
    await coordinator.markReadyAndFlush();
    assert.equal(
      coordinator.handleIncomingUrl("aiden://chat/removed-workspace-chat"),
      "dispatched",
    );
    await coordinator.markReadyAndFlush();
    assert.deepEqual(navigated, [DEEP_LINK_CHAT_NOT_FOUND_PATH, DEEP_LINK_CHAT_NOT_FOUND_PATH]);
  });

  test("handles second-instance argv with no deep link as 'none' and warm deep link as 'dispatched'", async () => {
    const navigated: string[] = [];
    const coordinator = createDeepLinkCoordinator({
      listRegularChats: async () => [{ id: "chat-42", workspaceId: workspace.id }],
      listWorkspaces: async () => [workspace],
      navigateToPath: async (targetPath) => {
        navigated.push(targetPath);
      },
      logWarn: () => {},
    });

    await coordinator.markReadyAndFlush();
    assert.equal(coordinator.handleArgv(["--second-instance"]), "none");
    assert.deepEqual(navigated, []);

    assert.equal(
      coordinator.handleArgv(["--second-instance", "aiden://chat/chat-42"]),
      "dispatched",
    );
    await coordinator.markReadyAndFlush();
    assert.deepEqual(navigated, ["/chat/chat-42"]);
  });
});
