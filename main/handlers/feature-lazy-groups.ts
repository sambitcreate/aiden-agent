// Typed lazy IPC group descriptors for feature subsystems (Wave 3).
//
// IMPORTANT: Keep this module dependency-light (ONLY `import type` for domain
// modules) so `main/handlers/index.ts` can register every lazy group at cold
// startup without eagerly loading any subsystem implementation.

import { defineIpcGroup } from "./define-ipc-group.js";
import type { BrowserMenuItem } from "../../renderer/shared/browser.js";

// ── 1. Analytics ─────────────────────────────────────────────────────────────

export type AnalyticsEndpoints = {
  "analytics:status": { readonly args: readonly []; readonly result: unknown };
  "analytics:setEnabled": { readonly args: readonly [enabled: unknown]; readonly result: unknown };
  "analytics:markNoticeShown": {
    readonly args: readonly [choice: unknown];
    readonly result: unknown;
  };
  "analytics:registry": { readonly args: readonly []; readonly result: unknown };
};

export const ANALYTICS_IPC_GROUP = defineIpcGroup<AnalyticsEndpoints>("analytics", {
  "analytics:status": "main-window",
  "analytics:setEnabled": "main-window",
  "analytics:markNoticeShown": "main-window",
  "analytics:registry": "main-window",
});

// ── 2. Browser ───────────────────────────────────────────────────────────────

export type BrowserEndpoints = {
  "browser:popup-menu": {
    readonly args: readonly [id: string, point: { x: number; y: number }, items: BrowserMenuItem[]];
    readonly result: unknown;
  };
  "browser:dismiss-menu": { readonly args: readonly [id: string]; readonly result: void };
  "browser:get-state": { readonly args: readonly [workspaceId: unknown]; readonly result: unknown };
  "browser:command": {
    readonly args: readonly [workspaceId: unknown, command: unknown, presentationChatId: unknown];
    readonly result: unknown;
  };
  "browser:recording": {
    readonly args: readonly [recordingId: unknown];
    readonly result: unknown;
  };
  "browser:reveal-recording": {
    readonly args: readonly [recordingId: unknown];
    readonly result: void;
  };
  "browser:link-preference": { readonly args: readonly []; readonly result: unknown };
  "browser:set-link-preference": {
    readonly args: readonly [value: unknown];
    readonly result: unknown;
  };
  "browser:open-external": { readonly args: readonly [value: unknown]; readonly result: void };
  "browser:open-file-external": {
    readonly args: readonly [workspaceId: unknown, filePath: unknown];
    readonly result: void;
  };
};

export const BROWSER_IPC_GROUP = defineIpcGroup<BrowserEndpoints>("browser", {
  "browser:popup-menu": "main-window",
  "browser:dismiss-menu": "main-window",
  "browser:get-state": "main-window",
  "browser:command": "main-window",
  "browser:recording": "main-window",
  "browser:reveal-recording": "main-window",
  "browser:link-preference": "main-window",
  "browser:set-link-preference": "main-window",
  "browser:open-external": "main-window",
  "browser:open-file-external": "main-window",
});

// ── 3. Goals (read) ──────────────────────────────────────────────────────────

export type GoalsReadEndpoints = {
  "chats:goal:get": { readonly args: readonly [id: unknown]; readonly result: unknown };
  "chats:goal:proposal": { readonly args: readonly [id: unknown]; readonly result: unknown };
  "chats:goal:view": { readonly args: readonly [input: unknown]; readonly result: void };
};

export const GOALS_READ_IPC_GROUP = defineIpcGroup<GoalsReadEndpoints>("goals-read", {
  "chats:goal:get": "main-window",
  "chats:goal:proposal": "main-window",
  "chats:goal:view": "main-window",
});

// ── 4. Goals (mutations) ─────────────────────────────────────────────────────

export type GoalEndpoints = {
  "chats:goal:set": { readonly args: readonly unknown[]; readonly result: unknown };
  "chats:goal:dismissProposal": { readonly args: readonly unknown[]; readonly result: unknown };
  "chats:goal:pause": { readonly args: readonly unknown[]; readonly result: unknown };
  "chats:goal:resume": { readonly args: readonly unknown[]; readonly result: unknown };
  "chats:goal:clear": { readonly args: readonly unknown[]; readonly result: unknown };
  "chats:goal:startWindowRound": { readonly args: readonly unknown[]; readonly result: unknown };
  "chats:goal:declineWindowRound": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const GOAL_IPC_GROUP = defineIpcGroup<GoalEndpoints>("goals", {
  "chats:goal:set": "main-window",
  "chats:goal:dismissProposal": "main-window",
  "chats:goal:pause": "main-window",
  "chats:goal:resume": "main-window",
  "chats:goal:clear": "main-window",
  "chats:goal:startWindowRound": "main-window",
  "chats:goal:declineWindowRound": "main-window",
});

// ── 5. MCP Apps ──────────────────────────────────────────────────────────────

export type McpAppEndpoints = {
  "mcp:apps:list": { readonly args: readonly [raw: unknown]; readonly result: unknown };
  "mcp:apps:open": { readonly args: readonly [raw: unknown]; readonly result: unknown };
  "mcp:apps:callTool": { readonly args: readonly [raw: unknown]; readonly result: unknown };
  "mcp:apps:confirmTool": { readonly args: readonly [raw: unknown]; readonly result: unknown };
  "mcp:apps:dismissTool": { readonly args: readonly [raw: unknown]; readonly result: unknown };
  "mcp:apps:readResource": { readonly args: readonly [raw: unknown]; readonly result: unknown };
  "mcp:apps:updateModelContext": { readonly args: readonly [raw: unknown]; readonly result: void };
  "mcp:apps:download": { readonly args: readonly [raw: unknown]; readonly result: unknown };
};

export const MCP_APP_IPC_GROUP = defineIpcGroup<McpAppEndpoints>("mcp-apps", {
  "mcp:apps:list": "main-window",
  "mcp:apps:open": "main-window",
  "mcp:apps:callTool": "main-window",
  "mcp:apps:confirmTool": "main-window",
  "mcp:apps:dismissTool": "main-window",
  "mcp:apps:readResource": "main-window",
  "mcp:apps:updateModelContext": "main-window",
  "mcp:apps:download": "main-window",
});

// ── 6. TTS ───────────────────────────────────────────────────────────────────

export type TtsEndpoints = {
  "tts:status": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "tts:settings:update": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "tts:credential:set": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "tts:credential:clear": { readonly args: readonly []; readonly result: unknown };
  "tts:voices:starter": { readonly args: readonly []; readonly result: unknown };
  "tts:preview": { readonly args: readonly []; readonly result: unknown };
  "tts:start": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "tts:audio:read": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "tts:pause": { readonly args: readonly []; readonly result: unknown };
  "tts:resume": { readonly args: readonly []; readonly result: unknown };
  "tts:stop": { readonly args: readonly []; readonly result: unknown };
  "tts:cache:clear": { readonly args: readonly []; readonly result: unknown };
};

export const TTS_IPC_GROUP = defineIpcGroup<TtsEndpoints>("tts", {
  "tts:status": "main-window",
  "tts:settings:update": "main-window",
  "tts:credential:set": "main-window",
  "tts:credential:clear": "main-window",
  "tts:voices:starter": "main-window",
  "tts:preview": "main-window",
  "tts:start": "main-window",
  "tts:audio:read": "main-window",
  "tts:pause": "main-window",
  "tts:resume": "main-window",
  "tts:stop": "main-window",
  "tts:cache:clear": "main-window",
});

// ── 7. Devices ───────────────────────────────────────────────────────────────

export type DeviceEndpoints = {
  "devices:get-state": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:consent": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:refresh": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:refresh-peers": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:open": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:close": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:action": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:settings": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:screenshot": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:stream-grant": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:toolchain": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:prune-tools": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:start-host": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:update-tool": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:inspect-tools": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:ssh-save": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:ssh-remove": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:ssh-test": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:remove-tools": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:erase": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:clipboard-paste": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:clipboard-copy": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:recordings-list": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:recording-start": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:recording-stop": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:recording-save": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:recording-discard": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:screenshot-save": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:framed-screenshot-save": { readonly args: readonly unknown[]; readonly result: unknown };
  "devices:reveal-saved": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const DEVICE_IPC_GROUP = defineIpcGroup<DeviceEndpoints>("devices", {
  "devices:get-state": "main-window",
  "devices:consent": "main-window",
  "devices:refresh": "main-window",
  "devices:refresh-peers": "main-window",
  "devices:open": "main-window",
  "devices:close": "main-window",
  "devices:action": "main-window",
  "devices:settings": "main-window",
  "devices:screenshot": "main-window",
  "devices:stream-grant": "main-window",
  "devices:toolchain": "main-window",
  "devices:prune-tools": "main-window",
  "devices:start-host": "main-window",
  "devices:update-tool": "main-window",
  "devices:inspect-tools": "main-window",
  "devices:ssh-save": "main-window",
  "devices:ssh-remove": "main-window",
  "devices:ssh-test": "main-window",
  "devices:remove-tools": "main-window",
  "devices:erase": "main-window",
  "devices:clipboard-paste": "main-window",
  "devices:clipboard-copy": "main-window",
  "devices:recordings-list": "main-window",
  "devices:recording-start": "main-window",
  "devices:recording-stop": "main-window",
  "devices:recording-save": "main-window",
  "devices:recording-discard": "main-window",
  "devices:screenshot-save": "main-window",
  "devices:framed-screenshot-save": "main-window",
  "devices:reveal-saved": "main-window",
});

// ── 8. Subagents ─────────────────────────────────────────────────────────────

export type SubagentEndpoints = {
  "subagents:get": {
    readonly args: readonly [chatIdValue: unknown, runIdValue: unknown];
    readonly result: unknown;
  };
  "subagents:manage": {
    readonly args: readonly [chatIdValue: unknown, requestValue: unknown];
    readonly result: unknown;
  };
  "subagents:list": { readonly args: readonly [chatIdValue: unknown]; readonly result: unknown };
  "subagents:worktreeDiff": {
    readonly args: readonly [chatIdValue: unknown, runIdValue: unknown];
    readonly result: unknown;
  };
  "subagents:escalations": {
    readonly args: readonly [chatIdValue: unknown];
    readonly result: unknown;
  };
  "subagents:answerEscalation": {
    readonly args: readonly [requestValue: unknown];
    readonly result: unknown;
  };
};

export const SUBAGENT_IPC_GROUP = defineIpcGroup<SubagentEndpoints>("subagents", {
  "subagents:get": "main-window",
  "subagents:manage": "main-window",
  "subagents:list": "main-window",
  "subagents:worktreeDiff": "main-window",
  "subagents:escalations": "main-window",
  "subagents:answerEscalation": "main-window",
});

// ── 9. Subagent Agents ───────────────────────────────────────────────────────

export type SubagentAgentEndpoints = {
  "subagents:agents:list": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:agents:approve": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:agents:revoke": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const SUBAGENT_AGENT_IPC_GROUP = defineIpcGroup<SubagentAgentEndpoints>("subagent-agents", {
  "subagents:agents:list": "main-window",
  "subagents:agents:approve": "main-window",
  "subagents:agents:revoke": "main-window",
});

// ── 10. Subagent Memory & Refinements ────────────────────────────────────────

export type SubagentMemoryRefinementEndpoints = {
  "subagents:memory:get": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:memory:edit": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:refinements:get": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:refinements:suggest": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:refinements:apply": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:refinements:rollback": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:refinements:clear": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const SUBAGENT_MEMORY_REFINEMENT_IPC_GROUP =
  defineIpcGroup<SubagentMemoryRefinementEndpoints>("subagent-memory-refinements", {
    "subagents:memory:get": "main-window",
    "subagents:memory:edit": "main-window",
    "subagents:refinements:get": "main-window",
    "subagents:refinements:suggest": "main-window",
    "subagents:refinements:apply": "main-window",
    "subagents:refinements:rollback": "main-window",
    "subagents:refinements:clear": "main-window",
  });

// ── 11. Subagent Watchdog ────────────────────────────────────────────────────

export type SubagentWatchdogEndpoints = {
  "subagents:watchdog:list": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:watchdog:approve": { readonly args: readonly unknown[]; readonly result: unknown };
  "subagents:watchdog:revoke": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const SUBAGENT_WATCHDOG_IPC_GROUP = defineIpcGroup<SubagentWatchdogEndpoints>(
  "subagent-watchdog",
  {
    "subagents:watchdog:list": "main-window",
    "subagents:watchdog:approve": "main-window",
    "subagents:watchdog:revoke": "main-window",
  },
);

// ── 12. Assistant Live ───────────────────────────────────────────────────────

export type AssistantLiveEndpoints = {
  "assistant-live:status": { readonly args: readonly []; readonly result: unknown };
  "assistant-live:authorize-computer-use": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "assistant-live:start": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "assistant-live:stop": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "assistant-live:audio": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "assistant-live:display-sources": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "assistant-live:display-bind": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "assistant-live:display-release": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "assistant-live:frame": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "assistant-live:tool-result": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "assistant-live:note": { readonly args: readonly [input: unknown]; readonly result: unknown };
};

export const ASSISTANT_LIVE_IPC_GROUP = defineIpcGroup<AssistantLiveEndpoints>("assistant-live", {
  "assistant-live:status": "main-window",
  "assistant-live:authorize-computer-use": "main-window",
  "assistant-live:start": "main-window",
  "assistant-live:stop": "main-window",
  "assistant-live:audio": "main-window",
  "assistant-live:display-sources": "main-window",
  "assistant-live:display-bind": "main-window",
  "assistant-live:display-release": "main-window",
  "assistant-live:frame": "main-window",
  "assistant-live:tool-result": "main-window",
  "assistant-live:note": "main-window",
});

// ── 13. Peer Hosts ───────────────────────────────────────────────────────────

export type PeerHostEndpoints = {
  "workspaces:peerClonePreview": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:peerCloneCancel": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:peerClone": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerIntentsList": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerIntentsPut": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerIntentsRemove": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerRouteRemove": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerRoutesRestore": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peersPair": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerHostStatuses": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerHostFeed": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerCall": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerOperation": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peersSetEnabled": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peersRemove": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerReconnect": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerRunSubscribe": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerRunUnsubscribe": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerBotSessionSubscribe": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerBotSessionUnsubscribe": {
    readonly args: readonly unknown[];
    readonly result: unknown;
  };
  "remote:peerDiscoveryStart": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerDiscoveryRefresh": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerDiscoveryStop": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerPairRequest": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerPairSetupCode": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerPairLink": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peerPairCancel": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:peersRename": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const PEER_HOST_IPC_GROUP = defineIpcGroup<PeerHostEndpoints>("peer-hosts", {
  "workspaces:peerClonePreview": "main-window",
  "workspaces:peerCloneCancel": "main-window",
  "workspaces:peerClone": "main-window",
  "remote:peerIntentsList": "main-window",
  "remote:peerIntentsPut": "main-window",
  "remote:peerIntentsRemove": "main-window",
  "remote:peerRouteRemove": "main-window",
  "remote:peerRoutesRestore": "main-window",
  "remote:peersPair": "main-window",
  "remote:peerHostStatuses": "main-window",
  "remote:peerHostFeed": "main-window",
  "remote:peerCall": "main-window",
  "remote:peerOperation": "main-window",
  "remote:peersSetEnabled": "main-window",
  "remote:peersRemove": "main-window",
  "remote:peerReconnect": "main-window",
  "remote:peerRunSubscribe": "main-window",
  "remote:peerRunUnsubscribe": "main-window",
  "remote:peerBotSessionSubscribe": "main-window",
  "remote:peerBotSessionUnsubscribe": "main-window",
  "remote:peerDiscoveryStart": "main-window",
  "remote:peerDiscoveryRefresh": "main-window",
  "remote:peerDiscoveryStop": "main-window",
  "remote:peerPairRequest": "main-window",
  "remote:peerPairSetupCode": "main-window",
  "remote:peerPairLink": "main-window",
  "remote:peerPairCancel": "main-window",
  "remote:peersRename": "main-window",
});

// ── 14. Local Runs ───────────────────────────────────────────────────────────

export type LocalRunEndpoints = {
  "runs:observeLocal": { readonly args: readonly unknown[]; readonly result: unknown };
  "runs:unobserveLocal": { readonly args: readonly unknown[]; readonly result: unknown };
  "runs:stopLocal": { readonly args: readonly unknown[]; readonly result: unknown };
  "runs:settledLocal": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const LOCAL_RUN_IPC_GROUP = defineIpcGroup<LocalRunEndpoints>("local-runs", {
  "runs:observeLocal": "main-window",
  "runs:unobserveLocal": "main-window",
  "runs:stopLocal": "main-window",
  "runs:settledLocal": "main-window",
});

// ── 15. Chat Pending Attention ───────────────────────────────────────────────

export type ChatPendingAttentionEndpoints = {
  "chats:pendingAttention": { readonly args: readonly unknown[]; readonly result: unknown };
  "chats:dismissDetachedAttention": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const CHAT_PENDING_ATTENTION_IPC_GROUP = defineIpcGroup<ChatPendingAttentionEndpoints>(
  "chat-pending-attention",
  {
    "chats:pendingAttention": "main-window",
    "chats:dismissDetachedAttention": "main-window",
  },
);

// ── 16. Design Canvas ────────────────────────────────────────────────────────

export type DesignCanvasEndpoints = {
  "designCanvas:snapshotAnswer": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:consentAnswer": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:get": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:view": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:view:get": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:save": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:clearRefused": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:placeArtifact": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:grant": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:appFrameMount": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:appRoutes": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:placeAppRoute": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:placeComponents": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:stylesWatch": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:placeStyles": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:addAppView": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:appPageVariant": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:appPageTrash": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:appAdoptPlan": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:appAdopt": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:designSystem": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:watch": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:pickFile": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:export": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:source": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:elementSource": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:appFrameError": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:pointUsed": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:driftChecked": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:editText": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:bakeTweaks": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:undoBakeTweaks": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:capture": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:copyImage": { readonly args: readonly unknown[]; readonly result: unknown };
  "designCanvas:captureComponentSnapshot": {
    readonly args: readonly unknown[];
    readonly result: unknown;
  };
  "designCanvas:cancelComponentSnapshots": {
    readonly args: readonly unknown[];
    readonly result: unknown;
  };
  "designApp:status:get": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:saveWatchOff:get": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:start": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:stop": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:restart": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:choose": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:logs": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:running": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:connect": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:retry": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:scaffold": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:boardStatus:get": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:boardStart": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:boardStop": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:boardRestart": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:boardRetry": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:boardLogs": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:components": { readonly args: readonly unknown[]; readonly result: unknown };
  "designApp:consentAnswer": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const DESIGN_CANVAS_IPC_GROUP = defineIpcGroup<DesignCanvasEndpoints>("design-canvas", {
  "designCanvas:snapshotAnswer": "main-window",
  "designCanvas:consentAnswer": "main-window",
  "designCanvas:get": "main-window",
  "designCanvas:view": "main-window",
  "designCanvas:view:get": "main-window",
  "designCanvas:save": "main-window",
  "designCanvas:clearRefused": "main-window",
  "designCanvas:placeArtifact": "main-window",
  "designCanvas:grant": "main-window",
  "designCanvas:appFrameMount": "main-window",
  "designCanvas:appRoutes": "main-window",
  "designCanvas:placeAppRoute": "main-window",
  "designCanvas:placeComponents": "main-window",
  "designCanvas:stylesWatch": "main-window",
  "designCanvas:placeStyles": "main-window",
  "designCanvas:addAppView": "main-window",
  "designCanvas:appPageVariant": "main-window",
  "designCanvas:appPageTrash": "main-window",
  "designCanvas:appAdoptPlan": "main-window",
  "designCanvas:appAdopt": "main-window",
  "designCanvas:designSystem": "main-window",
  "designCanvas:watch": "main-window",
  "designCanvas:pickFile": "main-window",
  "designCanvas:export": "main-window",
  "designCanvas:source": "main-window",
  "designCanvas:elementSource": "main-window",
  "designCanvas:appFrameError": "main-window",
  "designCanvas:pointUsed": "main-window",
  "designCanvas:driftChecked": "main-window",
  "designCanvas:editText": "main-window",
  "designCanvas:bakeTweaks": "main-window",
  "designCanvas:undoBakeTweaks": "main-window",
  "designCanvas:capture": "main-window",
  "designCanvas:copyImage": "main-window",
  "designCanvas:captureComponentSnapshot": "main-window",
  "designCanvas:cancelComponentSnapshots": "main-window",
  "designApp:status:get": "main-window",
  "designApp:saveWatchOff:get": "main-window",
  "designApp:start": "main-window",
  "designApp:stop": "main-window",
  "designApp:restart": "main-window",
  "designApp:choose": "main-window",
  "designApp:logs": "main-window",
  "designApp:running": "main-window",
  "designApp:connect": "main-window",
  "designApp:retry": "main-window",
  "designApp:scaffold": "main-window",
  "designApp:boardStatus:get": "main-window",
  "designApp:boardStart": "main-window",
  "designApp:boardStop": "main-window",
  "designApp:boardRestart": "main-window",
  "designApp:boardRetry": "main-window",
  "designApp:boardLogs": "main-window",
  "designApp:components": "main-window",
  "designApp:consentAnswer": "main-window",
});

// ── 17. Create Images ────────────────────────────────────────────────────────

export type CreateImagesEndpoints = {
  "imageWorkflows:list": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:create": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:get": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:save": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:mutate": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:list-models": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:import-image": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:prepare-run": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:start-run": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:cancel-run": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:get-run": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:list-runs": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:gallery": { readonly args: readonly unknown[]; readonly result: unknown };
  "imageWorkflows:image-action": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const CREATE_IMAGES_IPC_GROUP = defineIpcGroup<CreateImagesEndpoints>("create-images", {
  "imageWorkflows:list": "main-window",
  "imageWorkflows:create": "main-window",
  "imageWorkflows:get": "main-window",
  "imageWorkflows:save": "main-window",
  "imageWorkflows:mutate": "main-window",
  "imageWorkflows:list-models": "main-window",
  "imageWorkflows:import-image": "main-window",
  "imageWorkflows:prepare-run": "main-window",
  "imageWorkflows:start-run": "main-window",
  "imageWorkflows:cancel-run": "main-window",
  "imageWorkflows:get-run": "main-window",
  "imageWorkflows:list-runs": "main-window",
  "imageWorkflows:gallery": "main-window",
  "imageWorkflows:image-action": "main-window",
});

// ── 18. Workspace Artifacts ──────────────────────────────────────────────────

export type WorkspaceArtifactEndpoints = {
  "workspaces:artifacts:list": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:rename": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:delete": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:saveState": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:approve": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:history": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:restore": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:export": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:importPreview": {
    readonly args: readonly unknown[];
    readonly result: unknown;
  };
  "workspaces:artifacts:importConfirm": {
    readonly args: readonly unknown[];
    readonly result: unknown;
  };
  "workspaces:artifacts:keepVisual": {
    readonly args: readonly unknown[];
    readonly result: unknown;
  };
  "workspaces:artifacts:importDiscard": {
    readonly args: readonly unknown[];
    readonly result: unknown;
  };
  "workspaces:artifacts:refresh": { readonly args: readonly unknown[]; readonly result: unknown };
  "workspaces:artifacts:run": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const WORKSPACE_ARTIFACT_IPC_GROUP = defineIpcGroup<WorkspaceArtifactEndpoints>(
  "workspace-artifacts",
  {
    "workspaces:artifacts:list": "main-window",
    "workspaces:artifacts:rename": "main-window",
    "workspaces:artifacts:delete": "main-window",
    "workspaces:artifacts:saveState": "main-window",
    "workspaces:artifacts:approve": "main-window",
    "workspaces:artifacts:history": "main-window",
    "workspaces:artifacts:restore": "main-window",
    "workspaces:artifacts:export": "main-window",
    "workspaces:artifacts:importPreview": "main-window",
    "workspaces:artifacts:importConfirm": "main-window",
    "workspaces:artifacts:keepVisual": "main-window",
    "workspaces:artifacts:importDiscard": "main-window",
    "workspaces:artifacts:refresh": "main-window",
    "workspaces:artifacts:run": "main-window",
  },
);

// ── 19. Usage Limits ─────────────────────────────────────────────────────────

export type UsageLimitEndpoints = {
  "usageLimits:list": { readonly args: readonly unknown[]; readonly result: unknown };
  "usageLimits:retryNow": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const USAGE_LIMIT_IPC_GROUP = defineIpcGroup<UsageLimitEndpoints>("usage-limits", {
  "usageLimits:list": "main-window",
  "usageLimits:retryNow": "main-window",
});

// ── 20. Spending ─────────────────────────────────────────────────────────────

export type SpendingEndpoints = {
  "spending:status": { readonly args: readonly unknown[]; readonly result: unknown };
  "spending:allowMore": { readonly args: readonly unknown[]; readonly result: unknown };
  "spending:botLimit": { readonly args: readonly unknown[]; readonly result: unknown };
  "spending:setBotLimit": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const SPENDING_IPC_GROUP = defineIpcGroup<SpendingEndpoints>("spending", {
  "spending:status": "main-window",
  "spending:allowMore": "main-window",
  "spending:botLimit": "main-window",
  "spending:setBotLimit": "main-window",
});

// ── 21. Hooks ────────────────────────────────────────────────────────────────

export type HookEndpoints = {
  "hooks:list": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:approveProposal": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:rejectProposal": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:save": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:approveDigest": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:setEnabled": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:delete": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:setPaused": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:test": { readonly args: readonly unknown[]; readonly result: unknown };
  "hooks:runLog": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const HOOK_IPC_GROUP = defineIpcGroup<HookEndpoints>("hooks", {
  "hooks:list": "main-window",
  "hooks:approveProposal": "main-window",
  "hooks:rejectProposal": "main-window",
  "hooks:save": "main-window",
  "hooks:approveDigest": "main-window",
  "hooks:setEnabled": "main-window",
  "hooks:delete": "main-window",
  "hooks:setPaused": "main-window",
  "hooks:test": "main-window",
  "hooks:runLog": "main-window",
});

// ── 22. Approval Rules ───────────────────────────────────────────────────────

export type ApprovalRuleEndpoints = {
  "chat:approvalRules:list": { readonly args: readonly unknown[]; readonly result: unknown };
  "chat:approvalRules:picker": { readonly args: readonly unknown[]; readonly result: unknown };
  "chat:approvalRules:add": { readonly args: readonly unknown[]; readonly result: unknown };
  "chat:approvalRules:change": { readonly args: readonly unknown[]; readonly result: unknown };
  "chat:approvalRules:remove": { readonly args: readonly unknown[]; readonly result: unknown };
  "chat:approvalRules:refresh": { readonly args: readonly unknown[]; readonly result: unknown };
  "chat:approvalRules:setAside": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const APPROVAL_RULE_IPC_GROUP = defineIpcGroup<ApprovalRuleEndpoints>("approval-rules", {
  "chat:approvalRules:list": "main-window",
  "chat:approvalRules:picker": "main-window",
  "chat:approvalRules:add": "main-window",
  "chat:approvalRules:change": "main-window",
  "chat:approvalRules:remove": "main-window",
  "chat:approvalRules:refresh": "main-window",
  "chat:approvalRules:setAside": "main-window",
});

// ── 23. Dictation History ────────────────────────────────────────────────────

export type DictationHistoryEndpoints = {
  "dictation:historyList": { readonly args: readonly unknown[]; readonly result: unknown };
  "dictation:historyAudio": { readonly args: readonly unknown[]; readonly result: unknown };
  "dictation:historyRetry": { readonly args: readonly unknown[]; readonly result: unknown };
  "dictation:historyStar": { readonly args: readonly unknown[]; readonly result: unknown };
  "dictation:historyDelete": { readonly args: readonly unknown[]; readonly result: unknown };
  "dictation:historyClear": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const DICTATION_HISTORY_IPC_GROUP = defineIpcGroup<DictationHistoryEndpoints>(
  "dictation-history",
  {
    "dictation:historyList": "main-window",
    "dictation:historyAudio": "main-window",
    "dictation:historyRetry": "main-window",
    "dictation:historyStar": "main-window",
    "dictation:historyDelete": "main-window",
    "dictation:historyClear": "main-window",
  },
);

// ── 24. MCP Provenance (read) ────────────────────────────────────────────────

export type McpProvenanceReadEndpoints = {
  "remote:mcpChatProvenance": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const MCP_PROVENANCE_READ_IPC_GROUP = defineIpcGroup<McpProvenanceReadEndpoints>(
  "mcp-provenance-read",
  {
    "remote:mcpChatProvenance": "main-window",
  },
);

// ── 25. Aiden MCP ────────────────────────────────────────────────────────────

export type AidenMcpEndpoints = {
  "remote:mcpStatus": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:mcpSetEnabled": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:mcpIssueApp": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:mcpListApps": { readonly args: readonly unknown[]; readonly result: unknown };
  "remote:mcpRevokeApp": { readonly args: readonly unknown[]; readonly result: unknown };
};

export const AIDEN_MCP_IPC_GROUP = defineIpcGroup<AidenMcpEndpoints>("aiden-mcp", {
  "remote:mcpStatus": "main-window",
  "remote:mcpSetEnabled": "main-window",
  "remote:mcpIssueApp": "main-window",
  "remote:mcpListApps": "main-window",
  "remote:mcpRevokeApp": "main-window",
});
