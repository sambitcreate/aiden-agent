// Aiden's `design_mode {action: "exit"}` (5b, S238): the same steps the
// person's switch takes through the chat service, which this path bypasses,
// in one place so the wiring has a test. The store goes first; a store that
// refuses changes nothing else.

export type DesignModeExitDeps = {
  chatStore: { setDesignMode(chatId: string, enabled: false): Promise<unknown> };
  designGrants: { revokeChat(chatId: string): void };
  /** The chat's DESIGN.md watches (S238). */
  stylesWatch: { clearChat(chatId: string): void };
  /** `chats:design-mode-changed` to every window. */
  broadcast(event: { chatId: string; designMode: false }): void;
};

export function createDesignModeExit(deps: DesignModeExitDeps): (chatId: string) => Promise<void> {
  return async (chatId) => {
    await deps.chatStore.setDesignMode(chatId, false);
    deps.designGrants.revokeChat(chatId);
    deps.stylesWatch.clearChat(chatId);
    deps.broadcast({ chatId, designMode: false });
  };
}
