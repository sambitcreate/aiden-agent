// Not a story (no default export): shared fixtures for composer-view reference stories,
// mirroring rust/features/composer/tests/golden/main.rs and rust/features/approvals/tests/golden/main.rs.
import * as React from "react";
import { Composer } from "../../../../../renderer/components/composer";
import { NewChatHeadline } from "../../../../../renderer/components/new-chat-headline";
import { LOCAL_COMPOSER_SURFACES } from "../../../../../renderer/lib/hosts/composer-surfaces";
import { Button } from "../../../../../renderer/components/ui";
import { useCommandHandler } from "../../../../../renderer/lib/command-system";

// A 240×150 opaque white PNG (the transcript goldens' `solid_image(240, 150)`).
export const PNG =
  "iVBORw0KGgoAAAANSUhEUgAAAPAAAACWCAYAAADg+AXVAAABT0lEQVR42u3TAQ0AAAzCMPybBh3PWwlLlgJnRQIwMGBgwMBgYMDAgIEBA4OBAQMDBgYDAwYGDAwYGAwMGBgwMGBgMDBgYMDAYGDAwICBAQODgQEDAwYGDAwGBgwMGBgMDBgYMDBgYDAwYGDAwGBgwMCAgQEDg4EBAwMGBgwMBgYMDBgYDAwYGDAwYGAwMGBgwMCAgcHAgIEBA4OBAQMDBgYMDAYGDAwYGDAwGBgwMGBgMDBgYMDAgIHBwICBAQODgQEDAwYGDAwGBgwMGBgwMBgYMDBgYDAwYGDAwICBwcCAgQEDAwYGAwMGBgwMBgYMDBgYMDAYGDAwYGDAwGBgwMCAgcHAgIEBAwMGBgMDBgYMDAYGDAwYGDAwGBgwMGBgwMBgYMDAgIHBwICBAQMDBgYDAwYGDAwYGAwMGBgwMBgYMDBgYMDAYGDAwICB4bsBBNtuUVvnEMYAAAAASUVORK5CYII=";

export const WORKSPACES = ["web", "api", "docs", "infra", "mobile", "design", "notes"].map(
  (name, index) => ({
    id: name,
    name,
    folderPath: `/Users/me/${name}`,
    createdAt: 1_699_000_000_000 - index * 86_400_000,
    lastOpenedAt: 1_699_000_000_000 - index * 86_400_000,
  }),
);

export function ApprovalCase({ children }) {
  return (
    <div
      data-reference-story
      className="flex flex-col bg-background p-4"
      style={{ width: 560, height: 520 }}
      data-reduce-motion="true"
    >
      {children}
    </div>
  );
}

/**
 * The open chat a chatting composer belongs to, as the chat pane passes it (`sessionChat`,
 * `latestAssistantResponse`): the Rust `FakeComposerHost` in a chat offers every v0.1 slash
 * command (`V0_1_ACTIVE_COMMANDS`), so the React story needs the same chat context.
 */
export const SESSION_CHAT = {
  id: "chat-1",
  title: "Login bug",
  workspaceId: "api",
  createdAt: 1_699_990_000_000,
  updatedAt: 1_699_990_000_000,
  messages: [
    { id: "user-1", role: "user", content: "Where is the login handler?", createdAt: 1_699_990_000_000 },
    { id: "assistant-1", role: "assistant", content: "It lives in src/auth/login.ts.", createdAt: 1_699_990_001_000 },
  ],
};

/** The app-level handlers the shell registers for the v0.1 slash commands that run app commands. */
function ChatCommandHandlers() {
  useCommandHandler("chat.new", () => undefined);
  useCommandHandler("model.change", () => undefined);
  useCommandHandler("settings.open", () => undefined);
  useCommandHandler("chat.delete", () => undefined);
  return null;
}

export function ComposerSlots() {
  return {
    thinkingControl: (
      <Button type="button" variant="transparent" size="small" aria-label="Thinking">
        Medium
      </Button>
    ),
    modelPicker: (
      <Button type="button" variant="transparent" size="small" aria-label="Choose model">
        GPT-5
      </Button>
    ),
  };
}

export function ComposerCase({
  hasMessages = true,
  hideHeadline = false,
  workspace = WORKSPACES[1],
  workspaces = WORKSPACES,
  fillSlots = true,
  above,
  children,
  ...composerProps
}) {
  const slots = fillSlots ? ComposerSlots() : {};
  const inputRef = React.useRef(null);
  const main = children ?? (
    <Composer
      ready
      hasMessages={hasMessages}
      chatId="chat-1"
      inputRef={inputRef}
      workspace={workspace}
      workspaces={workspaces}
      surfaces={LOCAL_COMPOSER_SURFACES}
      onSend={async () => undefined}
      onStop={() => undefined}
      onSelectWorkspace={async () => undefined}
      onCreateScratchWorkspace={async () => undefined}
      onChooseNoWorkspace={async () => undefined}
      onOpenFolderAsWorkspace={async () => undefined}
      isGenerating={false}
      {...(hasMessages
        ? {
            sessionChat: SESSION_CHAT,
            latestAssistantResponse: "It lives in src/auth/login.ts.",
            onRenameChat: async () => undefined,
            onOpenSettings: () => undefined,
            onCompactChat: async () => ({ compacted: false, reason: "cancelled" }),
          }
        : {})}
      {...slots}
      {...composerProps}
    />
  );
  return (
    <div
      data-reference-story
      className="flex flex-col justify-end gap-4 bg-background p-4"
      style={{ width: 720, height: 640 }}
      data-reduce-motion="true"
    >
      {!hasMessages && !hideHeadline ? (
        <div className="flex w-full justify-center text-center text-large text-primary">
          <NewChatHeadline
            workspace={workspace}
            workspaces={workspaces}
            onChooseWorkspace={() => undefined}
          />
        </div>
      ) : null}
      {hasMessages ? <ChatCommandHandlers /> : null}
      {/* The app docks notices and cards right above the composer, each in its own
          `aiden-dock-inset chat-content-column pb-2` block with no gap (chat-pane.tsx). */}
      {above ? (
        <div className="flex flex-col">
          {above}
          {main}
        </div>
      ) : (
        main
      )}
    </div>
  );
}
