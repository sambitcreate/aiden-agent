import * as React from "react";
import { collapsedHeaderInset, useWindowChrome, useWindowMenuButton } from "../lib/window-chrome";

export const SplitViewCollapsedContext = React.createContext(false);

/**
 * Left padding that keeps a full-width header clear of the window controls and
 * the leading sidebar-toggle/history cluster while the sidebar is collapsed,
 * or undefined while it is open. See `collapsedHeaderInset` for the geometry.
 */
export function useSplitViewCollapsedHeaderInset(): number | undefined {
  const chrome = useWindowChrome();
  const hasMenuButton = useWindowMenuButton();
  return React.useContext(SplitViewCollapsedContext)
    ? collapsedHeaderInset(chrome, hasMenuButton)
    : undefined;
}
