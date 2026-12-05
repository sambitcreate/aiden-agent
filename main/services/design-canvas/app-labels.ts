// The name a person knows a workspace app by: what Add ▸ Page from app… lists
// and a Styles frame is titled with (5b, S241). Moved out of the design-canvas
// handler so the handler and the frame placed after a draft agree.

import type { DesignAppsSnapshot } from "../../../renderer/shared/design-app.js";

type AppsSnapshot = Pick<DesignAppsSnapshot, "apps" | "candidates" | "chosen">;

/** The workspace's app roots with their labels: candidates, then started or attached apps, then canvas.json's choices. */
export function designPickerApps(snapshot: AppsSnapshot): { appRoot: string; label: string }[] {
  const apps = new Map<string, string>();
  for (const candidate of snapshot.candidates) {
    apps.set(
      candidate.appRoot,
      candidate.name ?? (candidate.appRoot === "." ? candidate.frameworkLabel : candidate.appRoot),
    );
  }
  for (const app of snapshot.apps)
    if (!apps.has(app.appRoot))
      apps.set(app.appRoot, app.appRoot === "." ? app.frameworkLabel : app.appRoot);
  for (const root of snapshot.chosen) if (!apps.has(root)) apps.set(root, root);
  return [...apps].map(([appRoot, label]) => ({ appRoot, label }));
}

/** `appRoot`'s label in the picker, or `appRoot` itself when the snapshot doesn't know it, so it is never empty. */
export function designAppLabel(snapshot: AppsSnapshot, appRoot: string): string {
  return designPickerApps(snapshot).find((app) => app.appRoot === appRoot)?.label || appRoot;
}
