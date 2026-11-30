import { redirect } from "@tanstack/react-router";
import * as React from "react";
import type { StudioFeature } from "../shared/studio-routes";

/** Create Images routes are always enabled. */
export function StudioCapabilityRoute({
  children,
}: React.PropsWithChildren<{ feature: StudioFeature }>) {
  return <>{children}</>;
}

/**
 * `beforeLoad` for a path whose surface was removed (Design Studio's `/design`). A stale
 * deep link or a restored window lands on the chat home instead of "Route not found".
 */
export function redirectRetiredRoute(): never {
  throw redirect({ to: "/", replace: true });
}
