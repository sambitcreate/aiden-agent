import { randomUUID } from "node:crypto";
import type { ChatGenerationOwner } from "./chat-generation-owner.js";
import type { SettingsSection } from "../../renderer/shared/settings-section.js";

const DESTINATION_SECTION_MAP = {
  appearance: "appearance",
  memory: "memory",
  limits: "limits",
  skills: "skills",
  providers: "providers",
  "web-search": "websearch",
  mcp: "mcp",
  bots: "bots",
  "bot-computers": "botComputers",
  "bot-bubbles": "botBubbles",
  approvals: "approvals",
  "app-controls": "appControls",
  hooks: "hooks",
  voice: "voice",
  tts: "tts",
  "aiden-live": "geminiLive",
  "scheduled-tasks": "scheduledTasks",
  "computer-use": "computerUse",
  "remote-access": "remoteAccess",
  "peer-hosts": "peerHosts",
  "other-apps": "otherApps",
  "agent-slider": "agentSlider",
  "image-generation": "imageGeneration",
  subagents: "subagents",
  "subagent-models": "subagentModels",
  "subagent-watchdog": "subagentWatchdog",
  simulator: "simulator",
  links: "links",
  shortcut: "shortcut",
  storage: "storage",
  about: "about",
} as const satisfies Record<string, SettingsSection>;

export const AIDEN_APP_DESTINATIONS = Object.keys(
  DESTINATION_SECTION_MAP,
) as readonly (keyof typeof DESTINATION_SECTION_MAP)[];
type Destination = (typeof AIDEN_APP_DESTINATIONS)[number];
type Result = { status: "opened" | "blocked" | "unavailable"; destination: Destination };
/** Navigation is verified by the same renderer document that received it. */
export class AidenAppNavigation {
  private pending = new Map<
    string,
    { owner: ChatGenerationOwner; finish(status: Result["status"]): void }
  >();
  async open(
    destination: unknown,
    owner?: ChatGenerationOwner,
    signal?: AbortSignal,
  ): Promise<Result> {
    if (!AIDEN_APP_DESTINATIONS.includes(destination as Destination))
      throw new Error("Unknown Aiden destination.");
    const target = destination as Destination;
    const section = DESTINATION_SECTION_MAP[target];
    const status = await this.openPath(`/settings?section=${section}`, owner, signal);
    return { status, destination: target };
  }
  async openPath(
    path: string,
    owner?: ChatGenerationOwner,
    signal?: AbortSignal,
  ): Promise<Result["status"]> {
    if (
      !owner ||
      owner.kind === "remote" ||
      owner.id === 0 ||
      owner.isDestroyed() ||
      signal?.aborted
    )
      return "unavailable";
    if (this.pending.size >= 16) throw new Error("Too many pending navigation requests.");
    const id = randomUUID();
    return new Promise<Result["status"]>((resolve) => {
      let unsubscribe = () => {};
      const finish = (status: Result["status"]) => {
        this.pending.delete(id);
        clearTimeout(timeout);
        unsubscribe();
        signal?.removeEventListener("abort", abort);
        resolve(status);
      };
      const abort = () => finish("unavailable");
      const timeout = setTimeout(abort, 5000);
      this.pending.set(id, { owner, finish });
      unsubscribe = owner.onInvalidated(abort);
      signal?.addEventListener("abort", abort, { once: true });
      if (!this.pending.has(id) || owner.isDestroyed() || signal?.aborted) {
        abort();
        return;
      }
      try {
        owner.send("app:navigate", { path, requestId: id });
      } catch {
        abort();
      }
    });
  }
  acknowledge(id: unknown, status: unknown, owner: ChatGenerationOwner): boolean {
    if (typeof id !== "string" || (status !== "opened" && status !== "blocked")) return false;
    const request = this.pending.get(id);
    if (
      !request ||
      request.owner.id !== owner.id ||
      request.owner.documentId !== owner.documentId ||
      request.owner.isDestroyed() ||
      owner.isDestroyed()
    )
      return false;
    request.finish(status);
    return true;
  }
}
export const aidenAppNavigation = new AidenAppNavigation();
