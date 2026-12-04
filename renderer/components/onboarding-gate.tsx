// What the workbench needs from onboarding before the onboarding flow's own
// chunk loads: the blocking dialog shell (also the Suspense fallback while that
// chunk loads, so the workbench stays fail-closed) and the initial-check state
// root-view waits on before a navigation handoff.

import * as React from "react";
import { Dialog as DialogPrimitive } from "radix-ui";
import { LiveGuard } from "./live-guard";
import { useLayer, type LayerHandle } from "../lib/layer-stack";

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
