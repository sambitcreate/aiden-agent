// Typed IPC endpoint maps and lazy group descriptors for core non-Bot desktop
// surfaces. Only type-only domain imports are allowed here so importing this
// module at startup never eagerly loads feature services or secondary windows.

import type { AppearanceConfig } from "../../renderer/shared/appearance.js";
import type { ChatPullRequestRef } from "../../renderer/shared/chat-pull-requests.js";
import type { ChatWindowRequest } from "../../renderer/shared/ipc-chat-schedule-contracts.js";
import type { KeybindingMutation } from "../../renderer/shared/keybindings.js";
import type { StorageCleanupRequest } from "../../renderer/shared/storage.js";
import type { GeminiUsageScope } from "../../renderer/shared/gemini-usage-scope.js";
import type { GenerationThinkingLevel } from "../../renderer/shared/generation-thinking.js";
import type {
  ProviderAuthResponseRequest,
  ProviderAuthStartRequest,
} from "../services/provider-auth-flow-core.js";
import type { McpServer, StoredProvider, UsageDateRange } from "../services/types.js";
import { defineIpcGroup } from "./define-ipc-group.js";

export type WorkspaceReadEndpoints = {
  "workspaces:list": { readonly args: readonly []; readonly result: unknown };
};

export const WORKSPACE_READ_IPC_GROUP = defineIpcGroup<WorkspaceReadEndpoints, "workspaces-read">(
  "workspaces-read",
  {
    "workspaces:list": "main-or-quick-chat",
  },
);

export type PrListReadEndpoints = {
  "pullRequests:list": { readonly args: readonly [chatId: string]; readonly result: unknown };
  "pullRequests:sidebar": { readonly args: readonly [chatIds: string[]]; readonly result: unknown };
};

export const PR_LIST_READ_IPC_GROUP = defineIpcGroup<PrListReadEndpoints, "pr-list-read">(
  "pr-list-read",
  {
    "pullRequests:list": "main-window",
    "pullRequests:sidebar": "main-window",
  },
);

export type SkillsReadEndpoints = {
  "skills:catalog": { readonly args: readonly [workspaceId: string]; readonly result: unknown };
};

export const SKILLS_READ_IPC_GROUP = defineIpcGroup<SkillsReadEndpoints, "skills-read">(
  "skills-read",
  {
    "skills:catalog": "main-window",
  },
);

export type TitleProviderEndpoints = {
  "titleProviders:status": { readonly args: readonly []; readonly result: unknown };
  "titleProviders:refresh": { readonly args: readonly []; readonly result: unknown };
};

export const TITLE_PROVIDER_IPC_GROUP = defineIpcGroup<TitleProviderEndpoints, "title-providers">(
  "title-providers",
  {
    "titleProviders:status": "main-window",
    "titleProviders:refresh": "main-window",
  },
);

export type UsageEndpoints = {
  "usage:summary": { readonly args: readonly [range: UsageDateRange]; readonly result: unknown };
};

export const USAGE_IPC_GROUP = defineIpcGroup<UsageEndpoints, "usage">("usage", {
  "usage:summary": "main-window",
});

export type ProfileEndpoints = {
  "profile:get": { readonly args: readonly []; readonly result: unknown };
  "profile:setName": { readonly args: readonly [name: string]; readonly result: unknown };
  "profile:shareImage": { readonly args: readonly [dataUrl: unknown]; readonly result: unknown };
};

export const PROFILE_IPC_GROUP = defineIpcGroup<ProfileEndpoints, "profile">("profile", {
  "profile:get": "main-window",
  "profile:setName": "main-window",
  "profile:shareImage": "main-window",
});

export type AcpHarnessEndpoints = {
  "providers:harness:status": {
    readonly args: readonly [providerId: string];
    readonly result: unknown;
  };
  "providers:harness:install": {
    readonly args: readonly [providerId: string];
    readonly result: unknown;
  };
  "providers:harness:cancel": {
    readonly args: readonly [providerId: string];
    readonly result: void;
  };
  "providers:harness:remove": {
    readonly args: readonly [providerId: string];
    readonly result: unknown;
  };
};

export const ACP_HARNESS_IPC_GROUP = defineIpcGroup<AcpHarnessEndpoints, "acp-harnesses">(
  "acp-harnesses",
  {
    "providers:harness:status": "main-window",
    "providers:harness:install": "main-window",
    "providers:harness:cancel": "main-window",
    "providers:harness:remove": "main-window",
  },
);

export type PeerHostsReadEndpoints = {
  "remote:peersList": { readonly args: readonly []; readonly result: unknown };
};

export const PEER_HOSTS_READ_IPC_GROUP = defineIpcGroup<PeerHostsReadEndpoints, "peer-hosts-read">(
  "peer-hosts-read",
  {
    "remote:peersList": "main-window",
  },
);

export type ShortcutEndpoints = {
  "shortcut:get": { readonly args: readonly []; readonly result: unknown };
  "shortcut:set-recording": {
    readonly args: readonly [suspended: boolean];
    readonly result: unknown;
  };
  "shortcut:set": {
    readonly args: readonly [mutation: KeybindingMutation];
    readonly result: unknown;
  };
};

export const SHORTCUT_IPC_GROUP = defineIpcGroup<ShortcutEndpoints, "shortcuts">("shortcuts", {
  "shortcut:get": "main-or-quick-chat",
  "shortcut:set-recording": "main-window",
  "shortcut:set": "main-window",
});

export type BtwEndpoints = {
  "chats:btwStart": {
    readonly args: readonly [input: { chatId: unknown; question: unknown }];
    readonly result: unknown;
  };
  "chats:btwCancel": {
    readonly args: readonly [input: { chatId: string; requestId: string } | null];
    readonly result: unknown;
  };
  "chats:btwClear": {
    readonly args: readonly [input: { chatId: string } | null];
    readonly result: void;
  };
};

export const BTW_IPC_GROUP = defineIpcGroup<BtwEndpoints, "btw">("btw", {
  "chats:btwStart": "main-window",
  "chats:btwCancel": "main-window",
  "chats:btwClear": "main-window",
});

export type StorageEndpoints = {
  "storage:report": { readonly args: readonly []; readonly result: unknown };
  "storage:refresh": { readonly args: readonly []; readonly result: unknown };
  "storage:preview": {
    readonly args: readonly [request: StorageCleanupRequest];
    readonly result: unknown;
  };
  "storage:cleanup": {
    readonly args: readonly [request: StorageCleanupRequest];
    readonly result: unknown;
  };
};

export const STORAGE_IPC_GROUP = defineIpcGroup<StorageEndpoints, "storage">("storage", {
  "storage:report": "main-window",
  "storage:refresh": "main-window",
  "storage:preview": "main-window",
  "storage:cleanup": "main-window",
});

export type ChildChatEndpoints = {
  "chats:childChats": { readonly args: readonly [leadChatId: string]; readonly result: unknown };
  "chats:childChatsStop": {
    readonly args: readonly [input: { leadChatId: string; chatId: string }];
    readonly result: unknown;
  };
  "chats:childChatsStopAll": {
    readonly args: readonly [input: { leadChatId: string }];
    readonly result: void;
  };
};

export const CHILD_CHAT_IPC_GROUP = defineIpcGroup<ChildChatEndpoints, "child-chats">(
  "child-chats",
  {
    "chats:childChats": "main-window",
    "chats:childChatsStop": "main-window",
    "chats:childChatsStopAll": "main-window",
  },
);

export type DesignWindowEndpoints = {
  "app:widenForDesign": { readonly args: readonly []; readonly result: unknown };
  "app:designWindowCanWiden": {
    readonly args: readonly [];
    readonly result: { canWiden: boolean };
  };
};

export const DESIGN_WINDOW_IPC_GROUP = defineIpcGroup<DesignWindowEndpoints, "design-window">(
  "design-window",
  {
    "app:widenForDesign": "main-window",
    "app:designWindowCanWiden": "main-window",
  },
);

export type ComputerUseEndpoints = {
  "computerUse:status": { readonly args: readonly [force: boolean]; readonly result: unknown };
  "computerUse:setEnabled": {
    readonly args: readonly [enabled: boolean];
    readonly result: unknown;
  };
  "computerUse:resetChatGrants": { readonly args: readonly []; readonly result: unknown };
  "computerUse:requestPermissions": { readonly args: readonly []; readonly result: unknown };
};

export const COMPUTER_USE_IPC_GROUP = defineIpcGroup<ComputerUseEndpoints, "computer-use">(
  "computer-use",
  {
    "computerUse:status": "main-window",
    "computerUse:setEnabled": "main-window",
    "computerUse:resetChatGrants": "main-window",
    "computerUse:requestPermissions": "main-window",
  },
);

export type FormFillEndpoints = {
  "formFill:status": { readonly args: readonly []; readonly result: unknown };
  "formFill:setEnabled": { readonly args: readonly [enabled: boolean]; readonly result: unknown };
  "formFill:download": { readonly args: readonly []; readonly result: unknown };
  "formFill:cancel": { readonly args: readonly []; readonly result: unknown };
  "formFill:remove": { readonly args: readonly []; readonly result: unknown };
};

export const FORM_FILL_IPC_GROUP = defineIpcGroup<FormFillEndpoints, "form-fill">("form-fill", {
  "formFill:status": "main-window",
  "formFill:setEnabled": "main-window",
  "formFill:download": "main-window",
  "formFill:cancel": "main-window",
  "formFill:remove": "main-window",
});

export type DiagnosticEndpoints = {
  "diagnostics:policy": { readonly args: readonly []; readonly result: unknown };
  "diagnostics:renderer-event": {
    readonly args: readonly [value: unknown];
    readonly result: unknown;
  };
  "diagnostics:status": { readonly args: readonly []; readonly result: unknown };
  "diagnostics:reveal": { readonly args: readonly []; readonly result: boolean };
  "diagnostics:export": {
    readonly args: readonly [includeCrashDumps: boolean];
    readonly result: unknown;
  };
  "diagnostics:delete": { readonly args: readonly []; readonly result: boolean };
  "diagnostics:mode-enable": { readonly args: readonly []; readonly result: unknown };
};

export const DIAGNOSTIC_IPC_GROUP = defineIpcGroup<DiagnosticEndpoints, "diagnostics">(
  "diagnostics",
  {
    "diagnostics:policy": "main-window",
    "diagnostics:renderer-event": "main-window",
    "diagnostics:status": "main-window",
    "diagnostics:reveal": "main-window",
    "diagnostics:export": "main-window",
    "diagnostics:delete": "main-window",
    "diagnostics:mode-enable": "main-window",
  },
);

export type ChatReadEndpoints = {
  "chats:activitySnapshot": { readonly args: readonly []; readonly result: unknown };
  "chats:readMarkers": { readonly args: readonly []; readonly result: unknown };
  "chats:triage": { readonly args: readonly []; readonly result: unknown };
  "chats:list": {
    readonly args: readonly [workspaceId: string | undefined];
    readonly result: unknown;
  };
  "chats:get": { readonly args: readonly [chatId: string]; readonly result: unknown };
  "chats:getWindow": {
    readonly args: readonly [chatId: string, request: ChatWindowRequest | undefined];
    readonly result: unknown;
  };
  "chats:search": {
    readonly args: readonly [chatId: string, query: string, limit: number | undefined];
    readonly result: unknown;
  };
};

export const CHAT_READ_IPC_GROUP = defineIpcGroup<ChatReadEndpoints, "chats-read">("chats-read", {
  "chats:activitySnapshot": "main-window",
  "chats:readMarkers": "main-window",
  "chats:triage": "main-window",
  "chats:list": "main-window",
  "chats:get": "main-or-quick-chat",
  "chats:getWindow": "main-window",
  "chats:search": "main-window",
});

export type ImageGenerationEndpoints = {
  "imageGeneration:state": { readonly args: readonly []; readonly result: unknown };
  "imageGeneration:setKey": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "imageGeneration:removeKey": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "imageGeneration:setModelEnabled": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "imageGeneration:setModelsEnabled": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "imageGeneration:setDefaultModel": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "imageGeneration:addCustomModel": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "imageGeneration:removeCustomModel": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "imageGeneration:fetchModels": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
};

export const IMAGE_GENERATION_IPC_GROUP = defineIpcGroup<
  ImageGenerationEndpoints,
  "image-generation"
>("image-generation", {
  "imageGeneration:state": "main-window",
  "imageGeneration:setKey": "main-window",
  "imageGeneration:removeKey": "main-window",
  "imageGeneration:setModelEnabled": "main-window",
  "imageGeneration:setModelsEnabled": "main-window",
  "imageGeneration:setDefaultModel": "main-window",
  "imageGeneration:addCustomModel": "main-window",
  "imageGeneration:removeCustomModel": "main-window",
  "imageGeneration:fetchModels": "main-window",
});

export type PullRequestEndpoints = {
  "pullRequests:current": { readonly args: readonly [chatId: string]; readonly result: unknown };
  "pullRequests:candidates": {
    readonly args: readonly [chatId: string, workspaceId: string | undefined];
    readonly result: unknown;
  };
  "pullRequests:link": {
    readonly args: readonly [chatId: string, input: { url: string }];
    readonly result: unknown;
  };
  "pullRequests:linkRef": {
    readonly args: readonly [
      chatId: string,
      input: { ref: ChatPullRequestRef; source: "branch-discovered" | "manual" },
    ];
    readonly result: unknown;
  };
  "pullRequests:unlink": {
    readonly args: readonly [chatId: string, ref: ChatPullRequestRef];
    readonly result: unknown;
  };
  "pullRequests:refresh": {
    readonly args: readonly [chatId: string, ref: ChatPullRequestRef | undefined];
    readonly result: unknown;
  };
  "pullRequests:detectAfterPush": {
    readonly args: readonly [
      chatId: string,
      input: {
        workspaceId: string;
        headBranch: string;
        expectedHeadSha: string | undefined;
        repository: string | undefined;
      },
    ];
    readonly result: unknown;
  };
  "pullRequests:create": {
    readonly args: readonly [
      chatId: string,
      input: {
        workspaceId: string;
        title: string;
        body: string | undefined;
        baseBranch: string;
        headBranch: string;
        expectedHeadSha: string | undefined;
        repository: string | undefined;
        draft: boolean;
      },
    ];
    readonly result: unknown;
  };
  "pullRequests:dismissPending": {
    readonly args: readonly [chatId: string, operationId: string];
    readonly result: unknown;
  };
  "pullRequests:pending": { readonly args: readonly [chatId: string]; readonly result: unknown };
  "pullRequests:adopt": {
    readonly args: readonly [chatId: string, operationId: string, ref: ChatPullRequestRef];
    readonly result: unknown;
  };
};

export const PULL_REQUEST_IPC_GROUP = defineIpcGroup<PullRequestEndpoints, "pull-requests">(
  "pull-requests",
  {
    "pullRequests:current": "main-window",
    "pullRequests:candidates": "main-window",
    "pullRequests:link": "main-window",
    "pullRequests:linkRef": "main-window",
    "pullRequests:unlink": "main-window",
    "pullRequests:refresh": "main-window",
    "pullRequests:detectAfterPush": "main-window",
    "pullRequests:create": "main-window",
    "pullRequests:dismissPending": "main-window",
    "pullRequests:pending": "main-window",
    "pullRequests:adopt": "main-window",
  },
);

export type FollowThroughEndpoints = {
  "chats:followThrough": { readonly args: readonly [chatId: string]; readonly result: unknown };
  "chats:followThroughJobOutput": {
    readonly args: readonly [input: { chatId: string; jobId: string }];
    readonly result: unknown;
  };
  "chats:followThroughStopJob": {
    readonly args: readonly [input: { chatId: string; jobId: string }];
    readonly result: void;
  };
  "chats:followThroughFollowPullRequest": {
    readonly args: readonly [input: { chatId: string }];
    readonly result: void;
  };
  "chats:followThroughStopFollow": {
    readonly args: readonly [
      input: { chatId: string; host: string; repository: string; number: number },
    ];
    readonly result: void;
  };
  "chats:followThroughNudgePullRequests": {
    readonly args: readonly [input: { chatId?: string }];
    readonly result: void;
  };
  "chats:followThroughCancelCheckBack": {
    readonly args: readonly [input: { chatId: string; id: string }];
    readonly result: unknown;
  };
};

export const FOLLOW_THROUGH_IPC_GROUP = defineIpcGroup<FollowThroughEndpoints, "follow-through">(
  "follow-through",
  {
    "chats:followThrough": "main-window",
    "chats:followThroughJobOutput": "main-window",
    "chats:followThroughStopJob": "main-window",
    "chats:followThroughFollowPullRequest": "main-window",
    "chats:followThroughStopFollow": "main-window",
    "chats:followThroughNudgePullRequests": "main-window",
    "chats:followThroughCancelCheckBack": "main-window",
  },
);

export type DictationEndpoints = {
  "dictation:result": {
    readonly args: readonly [operationId: unknown, text: unknown, capture: unknown];
    readonly result: unknown;
  };
  "dictation:error": {
    readonly args: readonly [operationId: unknown, message: unknown, capture: unknown];
    readonly result: unknown;
  };
  "dictation:progress": {
    readonly args: readonly [operationId: unknown, progress: unknown, audioSeconds: unknown];
    readonly result: unknown;
  };
  "dictation:cancel": { readonly args: readonly []; readonly result: unknown };
  "dictation:ready": { readonly args: readonly []; readonly result: unknown };
  "dictation:stop": { readonly args: readonly []; readonly result: unknown };
  "dictation:linuxPasteStatus": { readonly args: readonly []; readonly result: unknown };
  "dictation:retry": { readonly args: readonly [operationId: unknown]; readonly result: unknown };
};

export const DICTATION_IPC_GROUP = defineIpcGroup<DictationEndpoints, "dictation">("dictation", {
  "dictation:result": "pill-only",
  "dictation:error": "pill-only",
  "dictation:progress": "pill-only",
  "dictation:cancel": "pill-only",
  "dictation:ready": "pill-only",
  "dictation:stop": "pill-only",
  "dictation:linuxPasteStatus": "main-window",
  "dictation:retry": "pill-only",
});

export type ProviderKeySharingEndpoints = {
  "providers:setConnectorKeySharing": {
    readonly args: readonly [providerId: string, allowed: boolean];
    readonly result: { connectorKeySharing: boolean };
  };
};

export type McpProviderAuthEndpoints = {
  "mcp:providerAuth": {
    readonly args: readonly [server: McpServer, allowed: boolean];
    readonly result: { authorized: boolean };
  };
};

export type ProviderCatalogEndpoints = {
  "providers:refresh": {
    readonly args: readonly [providerId: string | undefined];
    readonly result: unknown;
  };
  "providers:refreshIfStale": { readonly args: readonly []; readonly result: unknown };
  "providers:catalogStatus": { readonly args: readonly []; readonly result: unknown };
  "models:info": {
    readonly args: readonly [providerId: string, modelIds: string[]];
    readonly result: unknown;
  };
  "providers:updateCatalogs": { readonly args: readonly []; readonly result: unknown };
};

export type ProviderEndpoints = ProviderKeySharingEndpoints &
  ProviderCatalogEndpoints & {
    "providers:list": { readonly args: readonly []; readonly result: unknown };
    "providers:normalizeArtwork": {
      readonly args: readonly [input: unknown];
      readonly result: unknown;
    };
    "providers:auth:status": {
      readonly args: readonly [providerId: string];
      readonly result: unknown;
    };
    "providers:auth:start": {
      readonly args: readonly [request: ProviderAuthStartRequest];
      readonly result: unknown;
    };
    "providers:auth:respond": {
      readonly args: readonly [request: ProviderAuthResponseRequest];
      readonly result: unknown;
    };
    "providers:auth:cancel": {
      readonly args: readonly [request: ProviderAuthStartRequest];
      readonly result: unknown;
    };
    "providers:logout": { readonly args: readonly [providerId: string]; readonly result: unknown };
    "providers:validateOnboardingApiKey": {
      readonly args: readonly [providerId: "openai" | "anthropic", key: string];
      readonly result: unknown;
    };
    "providers:save": {
      readonly args: readonly [provider: StoredProvider, keyOverride: unknown];
      readonly result: unknown;
    };
    "providers:remove": { readonly args: readonly [providerId: string]; readonly result: void };
    "providers:test": {
      readonly args: readonly [provider: StoredProvider, keyOverride: unknown];
      readonly result: unknown;
    };
    "providers:listModels": {
      readonly args: readonly [provider: StoredProvider, keyOverride: unknown];
      readonly result: unknown;
    };
    "settings:previewAppearance": {
      readonly args: readonly [appearance: AppearanceConfig];
      readonly result: unknown;
    };
    "settings:setGoogleThinking": {
      readonly args: readonly [modelId: unknown, level: unknown];
      readonly result: unknown;
    };
    "settings:setCodexThinking": {
      readonly args: readonly [modelId: unknown, level: unknown];
      readonly result: unknown;
    };
    "settings:setCompactionModelBudget": {
      readonly args: readonly [modelKey: string, budget: unknown];
      readonly result: unknown;
    };
    "settings:setAnthropicThinking": {
      readonly args: readonly [modelId: unknown, level: unknown];
      readonly result: unknown;
    };
    "settings:setProviderThinking": {
      readonly args: readonly [providerId: string, modelId: string, level: GenerationThinkingLevel];
      readonly result: unknown;
    };
    "settings:setModelVisibility": {
      readonly args: readonly [providerId: string, modelId: string, hidden: boolean];
      readonly result: unknown;
    };
    "settings:showAllProviderModels": {
      readonly args: readonly [providerId: string];
      readonly result: unknown;
    };
    "settings:hideAllProviderModels": {
      readonly args: readonly [providerId: string];
      readonly result: unknown;
    };
    "settings:setGeminiVoiceSetup": {
      readonly args: readonly [scope: GeminiUsageScope, model: string];
      readonly result: unknown;
    };
    "settings:setGeminiUsageScope": {
      readonly args: readonly [scope: GeminiUsageScope];
      readonly result: unknown;
    };
    "settings:setAgentSlider": {
      readonly args: readonly [slider: unknown];
      readonly result: unknown;
    };
    "settings:setSubagentModels": {
      readonly args: readonly [value: unknown];
      readonly result: unknown;
    };
    "settings:setSubagentWatchdog": {
      readonly args: readonly [value: unknown];
      readonly result: unknown;
    };
    "settings:seedAgentSlider": {
      readonly args: readonly [slider: unknown];
      readonly result: unknown;
    };
    "settings:set": { readonly args: readonly [patch: unknown]; readonly result: unknown };
  };

export const PROVIDER_IPC_GROUP = defineIpcGroup<ProviderEndpoints, "providers">("providers", {
  "providers:list": "main-or-quick-chat",
  "providers:normalizeArtwork": "main-window",
  "providers:auth:status": "main-window",
  "providers:auth:start": "main-window",
  "providers:auth:respond": "main-window",
  "providers:auth:cancel": "main-window",
  "providers:logout": "main-window",
  "providers:validateOnboardingApiKey": "main-window",
  "providers:save": "main-window",
  "providers:remove": "main-window",
  "providers:test": "main-window",
  "providers:listModels": "main-window",
  "providers:setConnectorKeySharing": "main-window",
  "providers:refresh": "main-window",
  "providers:refreshIfStale": "main-window",
  "providers:catalogStatus": "main-window",
  "models:info": "main-or-quick-chat",
  "providers:updateCatalogs": "main-window",
  "settings:previewAppearance": "main-window",
  "settings:setGoogleThinking": "main-window",
  "settings:setCodexThinking": "main-window",
  "settings:setCompactionModelBudget": "main-window",
  "settings:setAnthropicThinking": "main-window",
  "settings:setProviderThinking": "main-window",
  "settings:setModelVisibility": "main-window",
  "settings:showAllProviderModels": "main-window",
  "settings:hideAllProviderModels": "main-window",
  "settings:setGeminiVoiceSetup": "main-window",
  "settings:setGeminiUsageScope": "main-window",
  "settings:setAgentSlider": "main-or-quick-chat",
  "settings:setSubagentModels": "main-window",
  "settings:setSubagentWatchdog": "main-window",
  "settings:seedAgentSlider": "main-or-quick-chat",
  "settings:set": "main-window",
});

export type SettingsReadEndpoints = {
  "settings:get": { readonly args: readonly []; readonly result: unknown };
  "settings:getAppearance": { readonly args: readonly []; readonly result: unknown };
  "settings:getAppearanceState": { readonly args: readonly []; readonly result: unknown };
};

export const SETTINGS_READ_IPC_GROUP = defineIpcGroup<SettingsReadEndpoints, "settings-read">(
  "settings-read",
  {
    "settings:get": "any-trusted-window",
    "settings:getAppearance": "any-trusted-window",
    "settings:getAppearanceState": "main-window",
  },
);

export type AppBootstrapEndpoints = {
  "app:bootstrap": {
    readonly args: readonly [
      request: { legacyOnboardingComplete: boolean; preferredWorkspaceId: string | undefined },
    ];
    readonly result: unknown;
  };
};

export const APP_BOOTSTRAP_IPC_GROUP = defineIpcGroup<AppBootstrapEndpoints, "app-bootstrap">(
  "app-bootstrap",
  {
    "app:bootstrap": "main-window",
  },
);

export type AppControlEndpoints = {
  "settings:controls:navigation-ack": {
    readonly args: readonly [requestId: unknown, status: unknown];
    readonly result: unknown;
  };
  "settings:controls:get": {
    readonly args: readonly [chatId: unknown, panelId: unknown];
    readonly result: unknown;
  };
  "settings:controls:apply": {
    readonly args: readonly [chatId: unknown, panelId: unknown, operation: unknown];
    readonly result: unknown;
  };
};

export const APP_CONTROL_IPC_GROUP = defineIpcGroup<AppControlEndpoints, "app-controls">(
  "app-controls",
  {
    "settings:controls:navigation-ack": "main-window",
    "settings:controls:get": "main-window",
    "settings:controls:apply": "main-window",
  },
);

export type AppProposalEndpoints = {
  "appProposals:get": {
    readonly args: readonly [chatId: unknown, proposalId: unknown];
    readonly result: unknown;
  };
  "appProposals:respond": {
    readonly args: readonly [chatId: unknown, input: unknown];
    readonly result: unknown;
  };
};

export const APP_PROPOSAL_IPC_GROUP = defineIpcGroup<AppProposalEndpoints, "app-proposals">(
  "app-proposals",
  {
    "appProposals:get": "main-window",
    "appProposals:respond": "main-window",
  },
);

export type TranscriptImageEndpoints = {
  "chat:loadTranscriptImage": {
    readonly args: readonly [value: unknown];
    readonly result: unknown;
  };
};

export const TRANSCRIPT_IMAGE_IPC_GROUP = defineIpcGroup<
  TranscriptImageEndpoints,
  "transcript-images"
>("transcript-images", {
  "chat:loadTranscriptImage": "main-or-bubble-overlay",
});

export type AttachmentEndpoints = {
  "attachments:pickAndRead": {
    readonly args: readonly [
      remainingSlots: number,
      includeImages: boolean,
      remainingInlineBytes: number,
    ];
    readonly result: unknown;
  };
  "aiden:attachments:dropped-read": {
    readonly args: readonly [
      paths: string[],
      remainingSlots: number,
      includeImages: boolean,
      remainingInlineBytes: number,
    ];
    readonly result: unknown;
  };
  "aiden:attachments:clipboard-read": {
    readonly args: readonly [
      value: unknown,
      remainingSlots: unknown,
      remainingInlineBytes: unknown,
      includeImages?: boolean,
    ];
    readonly result: unknown;
  };
};

export const ATTACHMENT_IPC_GROUP = defineIpcGroup<AttachmentEndpoints, "attachments">(
  "attachments",
  {
    "attachments:pickAndRead": "main-or-quick-chat",
    "aiden:attachments:dropped-read": "main-or-quick-chat",
    "aiden:attachments:clipboard-read": "main-or-quick-chat",
  },
);

export type ChatImageActionEndpoints = {
  "chats:saveImageToDownloads": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "chats:copyImage": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chats:showSavedImage": { readonly args: readonly [filePath: unknown]; readonly result: unknown };
  "chats:imageData": { readonly args: readonly [input: unknown]; readonly result: unknown };
};

export const CHAT_IMAGE_ACTION_IPC_GROUP = defineIpcGroup<
  ChatImageActionEndpoints,
  "chat-image-actions"
>("chat-image-actions", {
  "chats:saveImageToDownloads": "main-window",
  "chats:copyImage": "main-window",
  "chats:showSavedImage": "main-window",
  "chats:imageData": "main-window",
});

export type QuickChatEndpoints = {
  "quickChat:toggle": { readonly args: readonly []; readonly result: boolean };
  "quickChat:hide": { readonly args: readonly []; readonly result: boolean };
  "quickChat:setMode": { readonly args: readonly [mode: unknown]; readonly result: boolean };
  "quickChat:suppressBlur": {
    readonly args: readonly [durationMs: number | undefined];
    readonly result: boolean;
  };
  "quickChat:openSettings": {
    readonly args: readonly [section: unknown];
    readonly result: boolean;
  };
  "quickChat:expandToMain": { readonly args: readonly [input: unknown]; readonly result: unknown };
};

export const QUICK_CHAT_IPC_GROUP = defineIpcGroup<QuickChatEndpoints, "quick-chat">("quick-chat", {
  "quickChat:toggle": "main-window",
  "quickChat:hide": "quick-chat-only",
  "quickChat:setMode": "quick-chat-only",
  "quickChat:suppressBlur": "quick-chat-only",
  "quickChat:openSettings": "quick-chat-only",
  "quickChat:expandToMain": "quick-chat-only",
});

export type LocalVoiceEndpoints = {
  "localVoice:status": { readonly args: readonly []; readonly result: unknown };
  "localVoice:warm": { readonly args: readonly [modelId: string]; readonly result: void };
  "voice:resolveProvider": { readonly args: readonly []; readonly result: unknown };
  "localModels:list": { readonly args: readonly []; readonly result: unknown };
  "localModels:download": { readonly args: readonly [modelId: string]; readonly result: void };
  "localModels:cancel": { readonly args: readonly [modelId: string]; readonly result: unknown };
  "localModels:delete": { readonly args: readonly [modelId: string]; readonly result: void };
  "voice:transcribeLocal": {
    readonly args: readonly [pcm: unknown, modelId: string, operationId: unknown];
    readonly result: unknown;
  };
  "voice:localLiveStart": { readonly args: readonly [modelId: string]; readonly result: unknown };
  "voice:localLivePush": {
    readonly args: readonly [sessionId: string, pcm: unknown];
    readonly result: void;
  };
  "voice:localLiveStop": { readonly args: readonly [sessionId: string]; readonly result: void };
  "voice:transcribeLocalCancel": {
    readonly args: readonly [operationId: unknown];
    readonly result: void;
  };
};

export const LOCAL_VOICE_IPC_GROUP = defineIpcGroup<LocalVoiceEndpoints, "local-voice">(
  "local-voice",
  {
    "localVoice:status": "main-or-quick-chat",
    "localVoice:warm": "main-or-quick-chat",
    "voice:resolveProvider": "main-or-quick-chat-or-pill",
    "localModels:list": "main-window",
    "localModels:download": "main-window",
    "localModels:cancel": "main-window",
    "localModels:delete": "main-window",
    "voice:transcribeLocal": "main-or-quick-chat-or-pill",
    "voice:localLiveStart": "main-or-quick-chat-or-pill",
    "voice:localLivePush": "main-or-quick-chat-or-pill",
    "voice:localLiveStop": "main-or-quick-chat-or-pill",
    "voice:transcribeLocalCancel": "main-or-quick-chat-or-pill",
  },
);

export type TerminalEndpoints = {
  "terminal:create": { readonly args: readonly [workspaceId: string]; readonly result: unknown };
  "terminal:list": { readonly args: readonly [workspaceId: unknown]; readonly result: unknown };
  "terminal:attach": {
    readonly args: readonly [workspaceId: string, sessionId: string];
    readonly result: unknown;
  };
  "terminal:snapshot": { readonly args: readonly [sessionId: string]; readonly result: unknown };
  "terminal:write": {
    readonly args: readonly [sessionId: string, data: unknown];
    readonly result: void;
  };
  "terminal:resize": {
    readonly args: readonly [sessionId: string, cols: unknown, rows: unknown];
    readonly result: unknown;
  };
  "terminal:detach": { readonly args: readonly [sessionId: string]; readonly result: unknown };
  "terminal:close": { readonly args: readonly [sessionId: string]; readonly result: unknown };
  "terminal:foregroundCommand": {
    readonly args: readonly [sessionId: string];
    readonly result: unknown;
  };
};

export const TERMINAL_IPC_GROUP = defineIpcGroup<TerminalEndpoints, "terminal">("terminal", {
  "terminal:create": "main-window",
  "terminal:list": "main-window",
  "terminal:attach": "main-window",
  "terminal:snapshot": "main-window",
  "terminal:write": "main-window",
  "terminal:resize": "main-window",
  "terminal:detach": "main-window",
  "terminal:close": "main-window",
  "terminal:foregroundCommand": "main-window",
});

export type ChatGenerationEndpoints = {
  "chat:start": {
    readonly args: readonly [streamId: unknown, params: unknown, messageTurnId: unknown];
    readonly result: unknown;
  };
  "chat:cancel": {
    readonly args: readonly [streamId: unknown, origin: unknown, options: unknown];
    readonly result: unknown;
  };
  "chat:admitRunInput": {
    readonly args: readonly [streamId: unknown, input: unknown];
    readonly result: unknown;
  };
  "chat:approve": {
    readonly args: readonly [approvalId: unknown, decision: unknown, options: unknown];
    readonly result: void;
  };
  "chat:answerQuestionnaire": {
    readonly args: readonly [promptId: unknown, response: unknown];
    readonly result: unknown;
  };
  "chat:claimHandoff": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chat:command-output:subscribe": {
    readonly args: readonly [streamId: unknown, toolCallId: unknown, subscriptionId: unknown];
    readonly result: unknown;
  };
  "chat:command-output:unsubscribe": {
    readonly args: readonly [streamId: unknown, toolCallId: unknown, subscriptionId: unknown];
    readonly result: unknown;
  };
  "chat:timeline:snapshot": {
    readonly args: readonly [streamId: unknown];
    readonly result: unknown;
  };
};

export const CHAT_GENERATION_IPC_GROUP = defineIpcGroup<ChatGenerationEndpoints, "chat">("chat", {
  "chat:start": "main-or-quick-chat",
  "chat:cancel": "main-or-quick-chat",
  "chat:admitRunInput": "main-or-quick-chat",
  "chat:approve": "main-or-quick-chat",
  "chat:answerQuestionnaire": "main-or-quick-chat",
  "chat:claimHandoff": "main-window",
  "chat:command-output:subscribe": "main-or-quick-chat",
  "chat:command-output:unsubscribe": "main-or-quick-chat",
  "chat:timeline:snapshot": "main-or-quick-chat",
});

export type ChatHistoryEndpoints = {
  "chats:createWithFirstMessage": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "chats:setTriage": {
    readonly args: readonly [id: unknown, patch: unknown, ifRevision: unknown];
    readonly result: unknown;
  };
  "chats:markRead": {
    readonly args: readonly [id: string, throughMessageId: string | undefined];
    readonly result: unknown;
  };
  "chats:replyInterrupted": { readonly args: readonly [id: string]; readonly result: boolean };
  "chats:interruptedWaits": { readonly args: readonly [id: string]; readonly result: unknown };
  "chats:dismissInterruptedWait": {
    readonly args: readonly [id: string, waitId: string];
    readonly result: void;
  };
  "chats:todoSnapshot": { readonly args: readonly [id: string]; readonly result: unknown };
  "chats:waitUntilIdle": { readonly args: readonly [id: string]; readonly result: unknown };
  "chats:contextPressure": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chats:compact": {
    readonly args: readonly [id: string, engine: unknown];
    readonly result: unknown;
  };
  "chats:cancelCompact": { readonly args: readonly [id: string]; readonly result: unknown };
  "chats:releaseCacheWarming": { readonly args: readonly [id: string]; readonly result: unknown };
  "chats:create": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chats:rename": {
    readonly args: readonly [id: unknown, title: unknown];
    readonly result: unknown;
  };
  "chats:renameWithFoundationModels": {
    readonly args: readonly [id: unknown, options: unknown];
    readonly result: unknown;
  };
  "chats:setModel": {
    readonly args: readonly [
      id: unknown,
      providerId: unknown,
      model: unknown,
      thinkingLevel: unknown,
    ];
    readonly result: unknown;
  };
  "chats:setDesignMode": {
    readonly args: readonly [id: unknown, enabled: unknown, source: unknown];
    readonly result: unknown;
  };
  "chats:retryForkSummary": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chats:cancelForkSummary": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chats:skipForkSummary": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chats:copyVisibleHistory": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "chats:export": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chats:moveEmptyToWorkspace": {
    readonly args: readonly [id: string, workspaceId: string];
    readonly result: unknown;
  };
  "chats:promoteEphemeral": { readonly args: readonly [id: string]; readonly result: unknown };
  "chats:inspectAttachFiles": { readonly args: readonly [id: string]; readonly result: unknown };
  "chats:attachToWorkspace": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "chats:dismissComputerUseContinue": {
    readonly args: readonly [id: unknown, messageId: unknown];
    readonly result: unknown;
  };
  "chats:remove": { readonly args: readonly [id: unknown]; readonly result: unknown };
  "chats:appendMessage": {
    readonly args: readonly [id: unknown, message: unknown, meta: unknown];
    readonly result: unknown;
  };
  "chats:takeBackUserMessage": {
    readonly args: readonly [id: unknown, messageId: unknown];
    readonly result: unknown;
  };
  "chats:htmlArtifactSrcdoc": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "chats:rememberHtmlArtifactHeight": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "chats:updateUiVisualState": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "chats:exportHtmlArtifact": {
    readonly args: readonly [input: unknown];
    readonly result: unknown;
  };
  "chats:abandonTurn": {
    readonly args: readonly [id: string, turnId: string];
    readonly result: unknown;
  };
};

export const CHAT_HISTORY_IPC_GROUP = defineIpcGroup<ChatHistoryEndpoints, "chats">("chats", {
  "chats:createWithFirstMessage": "main-or-quick-chat",
  "chats:setTriage": "main-window",
  "chats:markRead": "main-window",
  "chats:replyInterrupted": "main-window",
  "chats:interruptedWaits": "main-window",
  "chats:dismissInterruptedWait": "main-window",
  "chats:todoSnapshot": "main-window",
  "chats:waitUntilIdle": "main-window",
  "chats:contextPressure": "main-window",
  "chats:compact": "main-window",
  "chats:cancelCompact": "main-window",
  "chats:releaseCacheWarming": "main-window",
  "chats:create": "main-window",
  "chats:rename": "main-window",
  "chats:renameWithFoundationModels": "main-window",
  "chats:setModel": "main-or-quick-chat",
  "chats:setDesignMode": "main-window",
  "chats:retryForkSummary": "main-window",
  "chats:cancelForkSummary": "main-window",
  "chats:skipForkSummary": "main-window",
  "chats:copyVisibleHistory": "main-window",
  "chats:export": "main-window",
  "chats:moveEmptyToWorkspace": "main-window",
  "chats:promoteEphemeral": "main-or-quick-chat",
  "chats:inspectAttachFiles": "main-or-quick-chat",
  "chats:attachToWorkspace": "main-or-quick-chat",
  "chats:dismissComputerUseContinue": "main-window",
  "chats:remove": "main-or-quick-chat",
  "chats:appendMessage": "main-or-quick-chat",
  "chats:takeBackUserMessage": "main-window",
  "chats:htmlArtifactSrcdoc": "main-window",
  "chats:rememberHtmlArtifactHeight": "main-window",
  "chats:updateUiVisualState": "main-window",
  "chats:exportHtmlArtifact": "main-window",
  "chats:abandonTurn": "main-window",
});

export type WorkspaceIntakeEndpoints = {
  "workspaces:inspectPath": {
    readonly args: readonly [input: unknown, relativeToWorkspaceId: unknown];
    readonly result: unknown;
  };
  "workspaces:openPath": {
    readonly args: readonly [input: unknown, rawOptions: unknown];
    readonly result: unknown;
  };
  "workspaces:clonePreview": { readonly args: readonly [url: unknown]; readonly result: unknown };
  "workspaces:clone": { readonly args: readonly [rawInput: unknown]; readonly result: unknown };
  "workspaces:cloneCancel": {
    readonly args: readonly [cloneId: unknown];
    readonly result: boolean;
  };
};

export type WorkspaceEndpoints = WorkspaceIntakeEndpoints & {
  "workspaces:memoryFacts": {
    readonly args: readonly [workspaceId: unknown];
    readonly result: unknown;
  };
  "workspaces:deleteMemoryFact": {
    readonly args: readonly [workspaceId: unknown, factId: unknown];
    readonly result: unknown;
  };
  "workspaces:get": { readonly args: readonly [id: string]; readonly result: unknown };
  "workspaces:create": { readonly args: readonly [input: unknown]; readonly result: unknown };
  "workspaces:createFromFolder": { readonly args: readonly []; readonly result: unknown };
  "workspaces:createScratch": { readonly args: readonly []; readonly result: unknown };
  "workspaces:createNoWorkspace": { readonly args: readonly []; readonly result: unknown };
  "workspaces:update": {
    readonly args: readonly [id: string, patch: unknown];
    readonly result: unknown;
  };
  "workspaces:remove": { readonly args: readonly [id: string]; readonly result: unknown };
  "workspaces:gitInfo": {
    readonly args: readonly [workspaceId: unknown];
    readonly result: unknown;
  };
  "workspaces:repositoryIdentity": {
    readonly args: readonly [workspaceId: unknown];
    readonly result: unknown;
  };
  "git:pullRequestStatus": {
    readonly args: readonly [workspaceId: unknown, interactive: unknown];
    readonly result: unknown;
  };
  "workspaces:files": { readonly args: readonly [workspaceId: unknown]; readonly result: unknown };
  "workspaces:readFile": {
    readonly args: readonly [workspaceId: unknown, filePath: unknown];
    readonly result: unknown;
  };
  "workspaces:revealFile": {
    readonly args: readonly [workspaceId: unknown, filePath: unknown];
    readonly result: void;
  };
  "workspaces:writeFile": {
    readonly args: readonly [
      workspaceId: unknown,
      filePath: unknown,
      content: unknown,
      expectedVersion: unknown,
    ];
    readonly result: unknown;
  };
  "git:review": { readonly args: readonly [workspaceId: unknown]; readonly result: unknown };
  "git:diff": {
    readonly args: readonly [workspaceId: unknown, input: unknown];
    readonly result: unknown;
  };
  "git:commit": {
    readonly args: readonly [workspaceId: unknown, input: unknown];
    readonly result: unknown;
  };
  "git:pushCapability": {
    readonly args: readonly [workspaceId: unknown];
    readonly result: unknown;
  };
  "git:push": {
    readonly args: readonly [workspaceId: unknown, input: unknown];
    readonly result: unknown;
  };
  "git:compare": {
    readonly args: readonly [workspaceId: unknown, targetRef: unknown];
    readonly result: unknown;
  };
  "git:comparisonDiff": {
    readonly args: readonly [workspaceId: unknown, input: unknown];
    readonly result: unknown;
  };
  "git:turnCheckpoints": {
    readonly args: readonly [workspaceId: unknown, chatId: unknown];
    readonly result: unknown;
  };
  "git:turnDiff": {
    readonly args: readonly [workspaceId: unknown, input: unknown];
    readonly result: unknown;
  };
  "git:rollbackTurn": {
    readonly args: readonly [workspaceId: unknown, input: unknown];
    readonly result: unknown;
  };
  "git:branches": { readonly args: readonly [workspaceId: unknown]; readonly result: unknown };
  "git:checkout": {
    readonly args: readonly [workspaceId: unknown, name: unknown];
    readonly result: void;
  };
  "git:createBranch": {
    readonly args: readonly [workspaceId: unknown, name: unknown];
    readonly result: void;
  };
  "git:worktrees": { readonly args: readonly [workspaceId: unknown]; readonly result: unknown };
  "git:createWorktree": {
    readonly args: readonly [workspaceId: unknown, name: unknown];
    readonly result: unknown;
  };
  "git:deleteManagedWorktree": {
    readonly args: readonly [workspaceId: string, options: unknown];
    readonly result: unknown;
  };
  "workspaces:folderPresence": {
    readonly args: readonly [workspaceId: string];
    readonly result: unknown;
  };
  "workspaces:changeMissingFolder": {
    readonly args: readonly [workspaceId: string];
    readonly result: unknown;
  };
  "workspaces:restoreDeletedWorktree": {
    readonly args: readonly [workspaceId: string];
    readonly result: unknown;
  };
  "workspaces:openFolder": {
    readonly args: readonly [workspaceId: unknown];
    readonly result: void;
  };
  "workspaces:externalEditors": {
    readonly args: readonly [forceRefresh: boolean];
    readonly result: unknown;
  };
  "workspaces:openInEditor": {
    readonly args: readonly [workspaceId: unknown, editorId: unknown];
    readonly result: void;
  };
};

export const WORKSPACE_IPC_GROUP = defineIpcGroup<WorkspaceEndpoints, "workspaces">("workspaces", {
  "workspaces:memoryFacts": "main-window",
  "workspaces:deleteMemoryFact": "main-window",
  "workspaces:get": "main-window",
  "workspaces:create": "main-window",
  "workspaces:createFromFolder": "main-or-quick-chat",
  "workspaces:inspectPath": "main-window",
  "workspaces:openPath": "main-window",
  "workspaces:clonePreview": "main-window",
  "workspaces:clone": "main-window",
  "workspaces:cloneCancel": "main-window",
  "workspaces:createScratch": "main-window",
  "workspaces:createNoWorkspace": "main-or-quick-chat",
  "workspaces:update": "main-window",
  "workspaces:remove": "main-window",
  "workspaces:gitInfo": "main-window",
  "workspaces:repositoryIdentity": "main-window",
  "git:pullRequestStatus": "main-window",
  "workspaces:files": "main-window",
  "workspaces:readFile": "main-window",
  "workspaces:revealFile": "main-window",
  "workspaces:writeFile": "main-window",
  "git:review": "main-window",
  "git:diff": "main-window",
  "git:commit": "main-window",
  "git:pushCapability": "main-window",
  "git:push": "main-window",
  "git:compare": "main-window",
  "git:comparisonDiff": "main-window",
  "git:turnCheckpoints": "main-window",
  "git:turnDiff": "main-window",
  "git:rollbackTurn": "main-window",
  "git:branches": "main-window",
  "git:checkout": "main-window",
  "git:createBranch": "main-window",
  "git:worktrees": "main-window",
  "git:createWorktree": "main-window",
  "git:deleteManagedWorktree": "main-window",
  "workspaces:folderPresence": "main-or-quick-chat",
  "workspaces:changeMissingFolder": "main-window",
  "workspaces:restoreDeletedWorktree": "main-window",
  "workspaces:openFolder": "main-window",
  "workspaces:externalEditors": "main-window",
  "workspaces:openInEditor": "main-window",
});

export type AidenRemoteEndpoints = {
  "remote:get": { readonly args: readonly []; readonly result: unknown };
  "remote:getPendingQuestion": {
    readonly args: readonly [chatId: unknown];
    readonly result: unknown;
  };
  "remote:respondQuestionFromHost": {
    readonly args: readonly [chatId: unknown, promptId: unknown, response: unknown];
    readonly result: unknown;
  };
  "remote:getPendingApproval": {
    readonly args: readonly [chatId: unknown];
    readonly result: unknown;
  };
  "remote:respondApprovalFromHost": {
    readonly args: readonly [
      chatId: unknown,
      approvalId: unknown,
      decision: unknown,
      scope: unknown,
    ];
    readonly result: unknown;
  };
  "remote:setEnabled": { readonly args: readonly [enabled: boolean]; readonly result: unknown };
  "remote:setConnectionMode": { readonly args: readonly [mode: unknown]; readonly result: unknown };
  "remote:setDisplayName": {
    readonly args: readonly [displayName: string];
    readonly result: unknown;
  };
  "remote:moveToAvailablePort": { readonly args: readonly []; readonly result: unknown };
  "remote:tailscaleConnect": { readonly args: readonly []; readonly result: unknown };
  "remote:tailscaleDisconnect": { readonly args: readonly []; readonly result: unknown };
  "remote:tailscaleReconcile": { readonly args: readonly []; readonly result: unknown };
  "remote:tailscaleReviewTakeover": { readonly args: readonly []; readonly result: unknown };
  "remote:tailscaleTakeOver": {
    readonly args: readonly [token: unknown];
    readonly result: unknown;
  };
  "remote:setupPairing": {
    readonly args: readonly [transport: unknown, expected: unknown];
    readonly result: unknown;
  };
  "remote:beginPairing": { readonly args: readonly [transport: unknown]; readonly result: unknown };
  "remote:closePairing": { readonly args: readonly [sessionId: unknown]; readonly result: unknown };
  "remote:revokeDevice": { readonly args: readonly [deviceId: unknown]; readonly result: unknown };
  "remote:addApprovedRoot": { readonly args: readonly []; readonly result: unknown };
  "remote:removeApprovedRoot": {
    readonly args: readonly [rootId: unknown];
    readonly result: unknown;
  };
  "remote:listPairingRequests": { readonly args: readonly []; readonly result: unknown };
  "remote:respondPairingRequest": {
    readonly args: readonly [requestId: unknown, decision: unknown];
    readonly result: unknown;
  };
  "remote:setAcceptPairingRequests": {
    readonly args: readonly [accept: boolean];
    readonly result: unknown;
  };
};

export const AIDEN_REMOTE_IPC_GROUP = defineIpcGroup<AidenRemoteEndpoints, "aiden-remote">(
  "aiden-remote",
  {
    "remote:get": "main-window",
    "remote:getPendingQuestion": "main-window",
    "remote:respondQuestionFromHost": "main-window",
    "remote:getPendingApproval": "main-window",
    "remote:respondApprovalFromHost": "main-window",
    "remote:setEnabled": "main-window",
    "remote:setConnectionMode": "main-window",
    "remote:setDisplayName": "main-window",
    "remote:moveToAvailablePort": "main-window",
    "remote:tailscaleConnect": "main-window",
    "remote:tailscaleDisconnect": "main-window",
    "remote:tailscaleReconcile": "main-window",
    "remote:tailscaleReviewTakeover": "main-window",
    "remote:tailscaleTakeOver": "main-window",
    "remote:setupPairing": "main-window",
    "remote:beginPairing": "main-window",
    "remote:closePairing": "main-window",
    "remote:revokeDevice": "main-window",
    "remote:addApprovedRoot": "main-window",
    "remote:removeApprovedRoot": "main-window",
    "remote:listPairingRequests": "main-window",
    "remote:respondPairingRequest": "main-window",
    "remote:setAcceptPairingRequests": "main-window",
  },
);

export type ComposioWatchInspectionEndpoints = {
  "mcp:composioWatch:inspect": {
    readonly args: readonly [value: unknown];
    readonly result: unknown;
  };
};

export type McpControlEndpoints = {
  "mcp:authorize": { readonly args: readonly [value: unknown]; readonly result: unknown };
  "mcp:cancelAuthorize": { readonly args: readonly [id: string]; readonly result: unknown };
  "mcp:signOut": { readonly args: readonly [id: string]; readonly result: unknown };
  "mcp:testDraft": {
    readonly args: readonly [value: unknown, key: unknown];
    readonly result: unknown;
  };
  "mcp:dependents": { readonly args: readonly [id: string]; readonly result: unknown };
  "mcp:liveStatus": { readonly args: readonly []; readonly result: unknown };
  "mcp:launchApprovals": { readonly args: readonly []; readonly result: unknown };
  "mcp:approveLaunch": {
    readonly args: readonly [id: string, fingerprint: unknown];
    readonly result: unknown;
  };
  "mcp:toolList": { readonly args: readonly [id: string]; readonly result: unknown };
  "mcp:macAppStatus": { readonly args: readonly [presetId: unknown]; readonly result: unknown };
  "mcp:openMacApp": { readonly args: readonly [presetId: unknown]; readonly result: unknown };
};

export type WebSearchKeyPoolEndpoints = {
  "webSearch:keyPool:get": {
    readonly args: readonly [providerId: unknown];
    readonly result: unknown;
  };
  "webSearch:keyPool:add": {
    readonly args: readonly [providerId: unknown, secret: unknown, label: unknown];
    readonly result: unknown;
  };
  "webSearch:keyPool:remove": {
    readonly args: readonly [providerId: unknown, entryId: unknown];
    readonly result: unknown;
  };
  "webSearch:keyPool:reorder": {
    readonly args: readonly [providerId: unknown, orderedIds: unknown];
    readonly result: unknown;
  };
  "webSearch:keyPool:setStrategy": {
    readonly args: readonly [providerId: unknown, strategy: unknown];
    readonly result: unknown;
  };
  "webSearch:keyPool:resetCooldown": {
    readonly args: readonly [providerId: unknown, entryId: unknown];
    readonly result: unknown;
  };
};

export type WebFetchEndpoints = {
  "webSearch:pages:get": { readonly args: readonly []; readonly result: unknown };
  "webSearch:pages:setEnabled": {
    readonly args: readonly [enabled: boolean];
    readonly result: unknown;
  };
  "webSearch:pages:setExtractEnabled": {
    readonly args: readonly [enabled: boolean];
    readonly result: unknown;
  };
  "webSearch:pages:setExtractAccountId": {
    readonly args: readonly [value: unknown];
    readonly result: unknown;
  };
};

export type Phase2Endpoints = McpProviderAuthEndpoints &
  ComposioWatchInspectionEndpoints &
  McpControlEndpoints &
  WebSearchKeyPoolEndpoints &
  WebFetchEndpoints & {
    "skills:list": { readonly args: readonly []; readonly result: unknown };
    "skills:save": { readonly args: readonly [skill: unknown]; readonly result: unknown };
    "skills:remove": { readonly args: readonly [id: string]; readonly result: void };
    "skills:workspaceChoices": {
      readonly args: readonly [workspaceId: string];
      readonly result: unknown;
    };
    "mcp:list": { readonly args: readonly []; readonly result: unknown };
    "mcp:presets": { readonly args: readonly []; readonly result: unknown };
    "mcp:setPresetKey": {
      readonly args: readonly [serverId: string, key: unknown];
      readonly result: unknown;
    };
    "mcp:save": {
      readonly args: readonly [server: unknown, options: unknown];
      readonly result: unknown;
    };
    "mcp:remove": { readonly args: readonly [id: string]; readonly result: void };
    "mcp:status": { readonly args: readonly [server: unknown]; readonly result: unknown };
    "mcp:oauthStatus": { readonly args: readonly [id: string]; readonly result: unknown };
    "mcp:reconnect": { readonly args: readonly []; readonly result: void };
    "webSearch:get": { readonly args: readonly []; readonly result: unknown };
    "webSearch:existingAuth:consent": {
      readonly args: readonly [value: unknown];
      readonly result: unknown;
    };
    "webSearch:existingAuth:revoke": { readonly args: readonly []; readonly result: unknown };
    "webSearch:setEnabled": {
      readonly args: readonly [enabled: boolean];
      readonly result: unknown;
    };
    "webSearch:setSelection": {
      readonly args: readonly [selection: unknown];
      readonly result: unknown;
    };
    "webSearch:setAutomaticRoute": {
      readonly args: readonly [route: unknown];
      readonly result: unknown;
    };
    "webSearch:setProviderConfig": {
      readonly args: readonly [providerId: unknown, providerConfig: unknown];
      readonly result: unknown;
    };
    "webSearch:setCredential": {
      readonly args: readonly [providerId: unknown, key: unknown];
      readonly result: unknown;
    };
    "webSearch:removeCredential": {
      readonly args: readonly [providerId: unknown];
      readonly result: unknown;
    };
    "voice:transcribe": {
      readonly args: readonly [
        audioBase64: unknown,
        mimeType: unknown,
        model: unknown,
        operationId: unknown,
        provider: unknown,
      ];
      readonly result: unknown;
    };
    "voice:transcribeCancel": {
      readonly args: readonly [operationId: unknown];
      readonly result: void;
    };
    "voice:streamStart": { readonly args: readonly []; readonly result: unknown };
    "voice:streamPush": {
      readonly args: readonly [sessionId: string, pcmBase64: unknown];
      readonly result: unknown;
    };
    "voice:streamFinish": { readonly args: readonly [sessionId: string]; readonly result: unknown };
    "voice:streamCancel": { readonly args: readonly [sessionId: string]; readonly result: unknown };
  };

export const PHASE2_IPC_GROUP = defineIpcGroup<Phase2Endpoints, "phase2">("phase2", {
  "skills:list": "main-window",
  "skills:save": "main-window",
  "skills:remove": "main-window",
  "skills:workspaceChoices": "main-window",
  "mcp:list": "main-window",
  "mcp:presets": "main-window",
  "mcp:setPresetKey": "main-window",
  "mcp:save": "main-window",
  "mcp:remove": "main-window",
  "mcp:status": "main-window",
  "mcp:providerAuth": "main-window",
  "mcp:oauthStatus": "main-window",
  "mcp:composioWatch:inspect": "main-window",
  "mcp:authorize": "main-window",
  "mcp:cancelAuthorize": "main-window",
  "mcp:signOut": "main-window",
  "mcp:testDraft": "main-window",
  "mcp:dependents": "main-window",
  "mcp:liveStatus": "main-window",
  "mcp:launchApprovals": "main-window",
  "mcp:approveLaunch": "main-window",
  "mcp:toolList": "main-window",
  "mcp:macAppStatus": "main-window",
  "mcp:openMacApp": "main-window",
  "mcp:reconnect": "main-window",
  "webSearch:get": "main-window",
  "webSearch:existingAuth:consent": "main-window",
  "webSearch:existingAuth:revoke": "main-window",
  "webSearch:setEnabled": "main-window",
  "webSearch:setSelection": "main-window",
  "webSearch:setAutomaticRoute": "main-window",
  "webSearch:setProviderConfig": "main-window",
  "webSearch:setCredential": "main-window",
  "webSearch:removeCredential": "main-window",
  "webSearch:keyPool:get": "main-window",
  "webSearch:keyPool:add": "main-window",
  "webSearch:keyPool:remove": "main-window",
  "webSearch:keyPool:reorder": "main-window",
  "webSearch:keyPool:setStrategy": "main-window",
  "webSearch:keyPool:resetCooldown": "main-window",
  "webSearch:pages:get": "main-window",
  "webSearch:pages:setEnabled": "main-window",
  "webSearch:pages:setExtractEnabled": "main-window",
  "webSearch:pages:setExtractAccountId": "main-window",
  "voice:transcribe": "main-or-quick-chat-or-pill",
  "voice:transcribeCancel": "main-or-quick-chat-or-pill",
  "voice:streamStart": "main-or-quick-chat-or-pill",
  "voice:streamPush": "main-or-quick-chat-or-pill",
  "voice:streamFinish": "main-or-quick-chat-or-pill",
  "voice:streamCancel": "main-or-quick-chat-or-pill",
});
