import * as React from "react";
import { useQuery } from "@tanstack/react-query";
import { ChatSidebar } from "../../../../renderer/components/chat-sidebar";
import { ChatTitleMenu, WorkspaceChip } from "../../../../renderer/components/chat-top-bar";
import { ScrollArea, SplitView } from "../../../../renderer/components/ui";
import { chatsApi, workspacesApi } from "../../../../renderer/lib/ipc";
import { queryKeys } from "../../../../renderer/lib/queries";

export function ShellStory({ activeChatId }: { activeChatId?: string }) {
  const { data: workspaces = [] } = useQuery({
    queryKey: queryKeys.workspaces,
    queryFn: workspacesApi.list,
  });
  const { data: chats = [] } = useQuery({
    queryKey: queryKeys.chatsIn(undefined),
    queryFn: () => chatsApi.list(),
  });
  const activeChat = activeChatId ? chats.find((c) => c.id === activeChatId) : undefined;
  const activeWorkspace = activeChat ? workspaces.find((w) => w.id === activeChat.workspaceId) : undefined;
  const { data: git } = useQuery({
    queryKey: queryKeys.git(activeWorkspace?.id),
    queryFn: () => workspacesApi.gitInfo(activeWorkspace!.id),
    enabled: Boolean(activeWorkspace?.folderPath && activeWorkspace.permission !== "none"),
  });

  return (
    <div
      data-reference-story
      className="h-screen w-full overflow-hidden bg-background"
      style={{ width: "100vw", height: "100vh" }}
    >
      <SplitView
        storageKey="aiden-agent"
        sidebarSize={{ default: 272, min: 236, max: 340 }}
        sidebar={<ChatSidebar activeChatId={activeChatId} />}
      >
        <ScrollArea
          focusRegion="chat"
          className="h-full min-h-0"
          title={
            activeChat ? (
              <ChatTitleMenu
                title={activeChat.title}
                persisted
                onRename={async () => undefined}
                onDuplicate={async () => undefined}
                duplicateDisabledReason={null}
              />
            ) : (
              <span />
            )
          }
          titleAccessory={
            activeWorkspace ? (
              <WorkspaceChip
                workspace={activeWorkspace}
                git={git}
                canOpenTerminal={false}
                onOpenTerminal={() => undefined}
              />
            ) : null
          }
        >
          <div className="h-full" />
        </ScrollArea>
      </SplitView>
    </div>
  );
}
