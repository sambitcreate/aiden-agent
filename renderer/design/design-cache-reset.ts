/**
 * Lightweight callback registry so main-window modules (`design-mode.ts`,
 * `chat-deletion-cache.ts`) can clear loaded design-canvas caches without
 * statically importing `app-tokens.ts`, `consistency-check.ts`, or the shared
 * design-canvas schemas into the main window's initial JS bundle.
 */
const chatClearers = new Set<(chatId: string) => void>();
const globalClearers = new Set<() => void>();

export function registerDesignChatCacheClearer(fn: (chatId: string) => void): void {
  chatClearers.add(fn);
}

export function registerDesignGlobalCacheClearer(fn: () => void): void {
  globalClearers.add(fn);
}

export function clearLoadedDesignChatCaches(chatId: string): void {
  for (const fn of chatClearers) fn(chatId);
}

export function clearLoadedDesignGlobalCaches(): void {
  for (const fn of globalClearers) fn();
}
