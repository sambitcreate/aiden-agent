import type { PeerHostView } from "../../shared/peer-host";
import type { HostChatCapability, HostChatError, HostChatStatus } from "./host-chat-adapter";

/** What a paired host grants this Mac, from the features and capabilities it reported. */
export function remoteHostCapabilities(
  host: Pick<PeerHostView, "features" | "capabilities">,
): Set<HostChatCapability> {
  const features = new Set(host.features);
  const grants = new Set(host.capabilities);
  const capabilities = new Set<HostChatCapability>();
  if (features.has("chat-messages-window-v1") && grants.has("chat:read"))
    capabilities.add("messagesWindow");
  if (features.has("run-streams-v1") && grants.has("runs:observe")) capabilities.add("observe");
  if (features.has("chat-read-state-v1") && grants.has("chat:read")) capabilities.add("markRead");
  if (features.has("chat-context-pressure-v1") && grants.has("chat:read"))
    capabilities.add("contextPressure");
  if (features.has("inbox-signals-v1") && grants.has("chat:read")) capabilities.add("inboxSignals");
  if (grants.has("workspace:browse")) capabilities.add("browseFolders");
  if (grants.has("workspace:manage")) capabilities.add("createWorkspace");
  if (grants.has("chat:write")) {
    capabilities.add("send");
    capabilities.add("rename");
    capabilities.add("remove");
    capabilities.add("attach");
    capabilities.add("createChat");
    if (features.has("chat-triage-v1")) capabilities.add("triage");
    // The host checks both grants on every skill read and invocation.
    if (features.has("chat-skills-v1") && grants.has("skills:invoke")) capabilities.add("skills");
    // Bot grants are bound at pairing; a Bot chat also reads the Bot and writes a chat.
    if (grants.has("bot:write") && grants.has("bot:read")) capabilities.add("botChats");
    if (features.has("chat-fork-v1")) {
      capabilities.add("fork");
      if (features.has("chat-fork-summary-v1")) capabilities.add("forkSummary");
    }
    // Run control also needs chat write access on the host.
    if (features.has("run-control-v1") && grants.has("runs:control")) {
      capabilities.add("cancel");
      capabilities.add("respondApproval");
      // Steering and answers also need the host to take run input and ask
      // questions at all; an `aiden serve` host advertises neither token.
      if (features.has("chat-question-prompts-v1")) capabilities.add("answerQuestion");
      if (features.has("chat-run-input-v1")) capabilities.add("steer");
    }
  }
  return capabilities;
}

/**
 * Why a host refuses control right now, or null when it is online. The
 * message names the host by `hostName` when the caller has it, and says
 * "that computer" otherwise, never this computer's own label.
 */
export function hostControlRefusal(
  status: Pick<HostChatStatus, "availability" | "blockedReason">,
  hostName?: string,
): HostChatError | null {
  const name = hostName?.trim() || undefined;
  const subject = name ?? "That computer";
  const object = name ?? "that computer";
  switch (status.availability) {
    case "online":
      return null;
    case "connecting":
      return {
        code: "host_unavailable",
        message: `Still connecting to ${object}. Try again once it is online.`,
      };
    case "offline":
      return {
        code: "host_unavailable",
        message: `${subject} is offline. Nothing is sent until it is back online.`,
      };
    case "blocked":
      return {
        code: "host_blocked",
        message:
          status.blockedReason === "protocol"
            ? `${subject} runs an incompatible version of Aiden. Update Aiden on both computers to control it.`
            : `${subject} needs to be paired again before it can be controlled.`,
      };
  }
}
