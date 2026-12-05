import * as React from "react";
import { onDesignAppConsent, onDesignAppConsentClosed } from "../lib/ipc";
import type { DesignAppConsentRequest } from "../shared/design-app";

export type DesignAppLaunchRequest = Extract<DesignAppConsentRequest, { kind: "launch" }>;
export type DesignAppAttachRequest = Extract<DesignAppConsentRequest, { kind: "attach" }>;
export type DesignAppScaffoldRequest = Extract<DesignAppConsentRequest, { kind: "scaffold" }>;
export type DesignBoardConsentRequest = Extract<DesignAppConsentRequest, { kind: "board" }>;

/**
 * Cards waiting in this window, by request id in arrival order, kept for the
 * whole app so switching chats and back still shows them. Main closes each
 * when it stops waiting.
 */
const waiting = new Map<string, DesignAppConsentRequest>();
const listeners = new Set<() => void>();
let installed = false;
let version = 0;
/** Each chat's list at the last version it was read, so React sees a stable snapshot. */
const lists = new Map<string, { version: number; requests: readonly DesignAppConsentRequest[] }>();
const NONE: readonly DesignAppConsentRequest[] = [];

function changed() {
  version += 1;
  for (const listener of listeners) listener();
}

function waitingFor(chatId: string | undefined): readonly DesignAppConsentRequest[] {
  if (!chatId) return NONE;
  const kept = lists.get(chatId);
  if (kept?.version === version) return kept.requests;
  const requests = [...waiting.values()].filter((request) => request.chatId === chatId);
  const next = requests.length > 0 ? requests : NONE;
  lists.set(chatId, { version, requests: next });
  return next;
}

export function dropDesignAppConsent(requestId: string): void {
  if (waiting.delete(requestId)) changed();
}

function isLaunchRequest(request: unknown): request is DesignAppLaunchRequest {
  if (!request || typeof request !== "object") return false;
  const candidate = request as Partial<DesignAppLaunchRequest>;
  return (
    candidate.kind === "launch" &&
    typeof candidate.requestId === "string" &&
    typeof candidate.chatId === "string" &&
    typeof candidate.appRoot === "string" &&
    typeof candidate.frameworkLabel === "string" &&
    typeof candidate.runCommand === "string" &&
    Array.isArray(candidate.scripts) &&
    candidate.scripts.every(
      (script) => typeof script?.name === "string" && typeof script.text === "string",
    ) &&
    Array.isArray(candidate.launchFiles) &&
    candidate.launchFiles.every((file) => typeof file === "string")
  );
}

function isAttachRequest(request: unknown): request is DesignAppAttachRequest {
  if (!request || typeof request !== "object") return false;
  const candidate = request as Partial<DesignAppAttachRequest>;
  return (
    candidate.kind === "attach" &&
    typeof candidate.requestId === "string" &&
    typeof candidate.chatId === "string" &&
    typeof candidate.appRoot === "string" &&
    typeof candidate.url === "string" &&
    typeof candidate.configUrl === "string" &&
    typeof candidate.processName === "string" &&
    typeof candidate.folder === "string"
  );
}

function isScaffoldRequest(request: unknown): request is DesignAppScaffoldRequest {
  if (!request || typeof request !== "object") return false;
  const candidate = request as Partial<DesignAppScaffoldRequest>;
  return (
    candidate.kind === "scaffold" &&
    typeof candidate.requestId === "string" &&
    typeof candidate.chatId === "string" &&
    typeof candidate.folder === "string" &&
    (candidate.mockKind === "react-nonweb" || candidate.mockKind === "starter") &&
    (candidate.shellLabel === undefined || typeof candidate.shellLabel === "string") &&
    typeof candidate.installCommand === "string" &&
    typeof candidate.runCommand === "string" &&
    Array.isArray(candidate.scripts) &&
    candidate.scripts.every(
      (script) => typeof script?.name === "string" && typeof script.text === "string",
    ) &&
    Array.isArray(candidate.packages) &&
    candidate.packages.every(
      (entry) => typeof entry?.name === "string" && typeof entry.version === "string",
    ) &&
    Array.isArray(candidate.files) &&
    candidate.files.every((file) => typeof file === "string")
  );
}

function isBoardRequest(request: unknown): request is DesignBoardConsentRequest {
  if (!request || typeof request !== "object") return false;
  const candidate = request as Partial<DesignBoardConsentRequest>;
  return (
    candidate.kind === "board" &&
    typeof candidate.requestId === "string" &&
    typeof candidate.chatId === "string" &&
    typeof candidate.appRoot === "string" &&
    typeof candidate.frameworkLabel === "string" &&
    typeof candidate.runCommand === "string" &&
    (candidate.runtime === "app-vite" || candidate.runtime === "bundled-vite") &&
    (candidate.installCommand === undefined || typeof candidate.installCommand === "string") &&
    (candidate.packages === undefined ||
      (Array.isArray(candidate.packages) &&
        candidate.packages.every(
          (entry) => typeof entry?.name === "string" && typeof entry.version === "string",
        ))) &&
    Array.isArray(candidate.launchFiles) &&
    candidate.launchFiles.every((file) => typeof file === "string")
  );
}

function install() {
  if (installed) return;
  installed = true;
  onDesignAppConsent((request) => {
    // A malformed card is never shown half-filled.
    if (
      !isLaunchRequest(request) &&
      !isAttachRequest(request) &&
      !isScaffoldRequest(request) &&
      !isBoardRequest(request)
    )
      return;
    waiting.set(request.requestId, request);
    changed();
  });
  onDesignAppConsentClosed((closed) => {
    if (typeof closed?.requestId === "string") dropDesignAppConsent(closed.requestId);
  });
}

export function resetDesignAppConsentStoreForTests(): void {
  waiting.clear();
  lists.clear();
  listeners.clear();
  installed = false;
}

/** The run-app and attach cards waiting for this chat, oldest first. */
export function useDesignAppConsents(
  chatId: string | undefined,
): readonly DesignAppConsentRequest[] {
  React.useEffect(() => install(), []);
  return React.useSyncExternalStore(
    React.useCallback((listener: () => void) => {
      install();
      listeners.add(listener);
      return () => listeners.delete(listener);
    }, []),
    () => waitingFor(chatId),
  );
}
