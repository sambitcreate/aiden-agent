// What the workbench needs from onboarding before the onboarding flow's own
// chunk loads: the gate that checks main's onboarding state, the blocking
// dialog shell (shown while that check runs, and as the Suspense fallback
// while the flow's chunk loads when setup is still open, so the workbench
// stays fail-closed), and the initial-check state root-view waits on before a
// navigation handoff.

import * as React from "react";
import { Dialog as DialogPrimitive } from "radix-ui";
import { LiveGuard } from "./live-guard";
import { appApi } from "../lib/ipc";
import { useLayer, type LayerHandle } from "../lib/layer-stack";
import { shouldShowOnboarding } from "../lib/onboarding-state";
import { shouldOpenOnboarding } from "../shared/onboarding";

const LazyOnboardingFlow = React.lazy(() =>
  import("./onboarding-flow").then((module) => ({ default: module.OnboardingFlow })),
);

/**
 * Checks main's onboarding state behind the blocking shell, as the flow did
 * when it was in the first chunk, then mounts the flow. With setup finished the
 * flow's chunk loads with nothing over the workbench and the flow starts
 * closed: a shell held up by the chunk would keep the workbench modal (keys
 * and focus included) for as long as that load takes, on every launch.
 */
export function OnboardingGate({ onOpenBotChat }: { onOpenBotChat?(botId: string): void }) {
  const [initiallyOpen, setInitiallyOpen] = React.useState<boolean | null>(null);
  React.useEffect(() => {
    let cancelled = false;
    appApi.getOnboardingState(!shouldShowOnboarding()).then(
      (snapshot) => {
        if (cancelled) return;
        const open = shouldOpenOnboarding(snapshot.outcome);
        // A finished setup answers a navigation that waited on the shell now,
        // not after the flow's chunk loads and rechecks.
        if (!open) settleOnboardingCheck(false);
        setInitiallyOpen(open);
      },
      // The flow reports a failed check itself, behind its own shell.
      () => {
        if (!cancelled) setInitiallyOpen(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, []);
  if (initiallyOpen === null) return <OnboardingDialogShell checking />;
  return (
    <React.Suspense fallback={initiallyOpen ? <OnboardingDialogShell checking /> : null}>
      <LazyOnboardingFlow initiallyOpen={initiallyOpen} onOpenBotChat={onOpenBotChat} />
    </React.Suspense>
  );
}

let onboardingCheckDone = false;
let onboardingActive = true;
const onboardingCheckWaiters = new Set<(active: boolean) => void>();

export function markOnboardingCheckPending(): void {
  onboardingCheckDone = false;
  onboardingActive = true;
}

export function settleOnboardingCheck(active: boolean): void {
  onboardingCheckDone = true;
  onboardingActive = active;
  for (const resolve of onboardingCheckWaiters) resolve(active);
  onboardingCheckWaiters.clear();
}

/**
 * Resolves whether onboarding is actually active once the initial authoritative
 * main-process check finishes, preventing early navigation handoffs from
 * mistaking the fail-closed loading gate for an active onboarding flow.
 */
export function waitForOnboardingActiveCheck(timeoutMs = 3000): Promise<boolean> {
  if (onboardingCheckDone) return Promise.resolve(onboardingActive);
  return new Promise<boolean>((resolve) => {
    const finish = (active: boolean) => {
      clearTimeout(timer);
      resolve(active);
    };
    const timer = setTimeout(() => {
      onboardingCheckWaiters.delete(finish);
      resolve(onboardingActive);
    }, timeoutMs);
    onboardingCheckWaiters.add(finish);
  });
}

export function OnboardingDialogShell({
  children,
  checking = false,
  layerRef,
}: React.PropsWithChildren<{
  checking?: boolean;
  /** Receives the shell's layer so key handlers can ask whether a sub-dialog or menu covers it. */
  layerRef?: React.RefObject<Pick<LayerHandle, "isTop"> | null>;
}>) {
  const layer = useLayer(true, "modal", { name: "onboarding" });
  React.useLayoutEffect(() => {
    if (!layerRef) return;
    layerRef.current = layer;
    return () => {
      layerRef.current = null;
    };
  }, [layer, layerRef]);
  return (
    <LiveGuard guard="you" wrap={false}>
      <DialogPrimitive.Root open>
        <DialogPrimitive.Portal>
          <DialogPrimitive.Overlay className="fixed inset-0 z-60 bg-[var(--theme-canvas,var(--surface-popover))]" />
          <DialogPrimitive.Content
            data-slot="dialog-content"
            data-onboarding-active="true"
            data-onboarding-checking={checking ? "true" : undefined}
            data-live-guard="you"
            onEscapeKeyDown={(event) => event.preventDefault()}
            onPointerDownOutside={(event) => event.preventDefault()}
            className="fixed inset-0 z-60 flex flex-col bg-background outline-none"
          >
            <DialogPrimitive.Title className="sr-only">Set up Aiden</DialogPrimitive.Title>
            <DialogPrimitive.Description className="sr-only">
              Personalize your profile and theme, connect a model provider, and choose your starter
              workspace approvals.
            </DialogPrimitive.Description>
            {children}
          </DialogPrimitive.Content>
        </DialogPrimitive.Portal>
      </DialogPrimitive.Root>
    </LiveGuard>
  );
}
