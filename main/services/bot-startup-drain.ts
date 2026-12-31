/**
 * Eager, dependency-free bridge so the ordered teardown step can drain lazy Bot
 * startup without importing the Bot application bundle during quit.
 */

export type BotStartupDrain = () => Promise<void>;

let drain: BotStartupDrain | undefined;

export function setBotStartupDrain(next: BotStartupDrain): void {
  drain = next;
}

export function peekBotStartupDrain(): BotStartupDrain | undefined {
  return drain;
}
