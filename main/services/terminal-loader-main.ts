// Tiny zero-dependency bridge so `main/index.ts` can register `terminalModule.load()`
// at startup without eagerly importing `node-pty` / `terminal.ts`.

import type { TerminalService } from "./terminal.js";

let loader: (() => Promise<{ terminalService: TerminalService }>) | undefined;

export function registerTerminalServiceLoader(
  fn: () => Promise<{ terminalService: TerminalService }>,
): void {
  loader = fn;
}

export async function loadInitializedTerminalService(): Promise<TerminalService> {
  if (loader) {
    const loaded = await loader();
    return loaded.terminalService;
  }
  const { terminalService } = await import("./terminal.js");
  return terminalService;
}
