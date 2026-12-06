import * as React from "react";
import { resolveLinkOpen } from "./browser-link-routing";
import { invoke } from "./ipc-bridge";
import type { BrowserLinkOpening } from "../shared/browser";

export interface OpenLinkOptions {
  modifiers?: { metaKey: boolean; ctrlKey: boolean };
  workspaceId?: string | null;
  forcePrompt?: boolean;
  forceExternal?: boolean;
}

export interface LinkOpener {
  openLink: (href: string, options?: OpenLinkOptions) => boolean;
  canOpen: (href: string) => boolean;
  preference: BrowserLinkOpening;
  registerSurface: () => () => void;
  registerBlocker: () => () => void;
}

const NO_MODIFIERS = { metaKey: false, ctrlKey: false };

function openFallbackExternal(url: string): void {
  if (!globalThis.window?.aidenAPI?.ipc) return;
  void invoke<void>("browser:open-external", url).catch((error: unknown) => {
    const text = error instanceof Error ? error.message : "Couldn't open this link.";
    void import("../components/ui-toast").then(({ toast }) => {
      toast.error(text);
    });
  });
}

const FALLBACK: LinkOpener = {
  // Only for components rendered outside the app-wide provider (isolated tests, detached windows).
  // forcePrompt callers are always inside the provider, so it is ignored here.
  openLink: (href, options) => {
    const route = resolveLinkOpen({
      href,
      modifiers: options?.modifiers ?? NO_MODIFIERS,
      preference: "external",
      browserAvailable: false,
    });
    if (route?.kind !== "external") return false;
    openFallbackExternal(route.url);
    return true;
  },
  canOpen: (href) =>
    resolveLinkOpen({
      href,
      modifiers: NO_MODIFIERS,
      preference: "external",
      browserAvailable: false,
    }) !== null,
  preference: "external",
  registerSurface: () => () => undefined,
  registerBlocker: () => () => undefined,
};

export const LinkOpenerContext = React.createContext<LinkOpener>(FALLBACK);

export function useLinkOpener(): Omit<LinkOpener, "registerSurface" | "registerBlocker"> {
  return React.useContext(LinkOpenerContext);
}

/**
 * Hands every link to `openExternal` instead of the app's routing. For pages
 * with no preload, such as the phone visual viewer, where the host app (not
 * Electron) decides how a link opens.
 */
export function ExternalLinkOpenerProvider({
  openExternal,
  children,
}: React.PropsWithChildren<{ openExternal: (url: string) => boolean }>) {
  const value = React.useMemo<LinkOpener>(
    () => ({
      openLink: (href) => openExternal(href),
      canOpen: (href) => /^https:\/\//iu.test(href),
      preference: "external",
      registerSurface: () => () => undefined,
      registerBlocker: () => () => undefined,
    }),
    [openExternal],
  );
  return <LinkOpenerContext.Provider value={value}>{children}</LinkOpenerContext.Provider>;
}

/** Mount while the browser panel can actually be shown on this route. */
export function useBrowserSurface(active: boolean): void {
  const { registerSurface } = React.useContext(LinkOpenerContext);
  React.useEffect(() => (active ? registerSurface() : undefined), [active, registerSurface]);
}

/**
 * Mount while something is drawn over the whole app (the onboarding overlay),
 * so links behind it route as if no browser surface were registered: no
 * prompt, and straight to the system browser.
 */
export function useBrowserSurfaceBlocker(active: boolean): void {
  const { registerBlocker } = React.useContext(LinkOpenerContext);
  React.useEffect(() => (active ? registerBlocker() : undefined), [active, registerBlocker]);
}
