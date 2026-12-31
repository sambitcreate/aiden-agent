import { routePaths } from "../content";
import type { RoutePath } from "../seo";

export function normalizeRoutePath(pathname: string): RoutePath {
  return routePathFromUrlPathname(pathname) ?? "/";
}

export function routePathFromUrlPathname(pathname: string): RoutePath | null {
  let normalized = pathname === "/" ? pathname : pathname.replace(/\/+$/, "");
  if (normalized.endsWith(".html")) normalized = normalized.slice(0, -5) || "/";
  if ((routePaths as readonly string[]).includes(normalized)) return normalized as RoutePath;
  return null;
}

export function hashTargetId(hash: string) {
  if (!hash) return "";

  try {
    return decodeURIComponent(hash.slice(1));
  } catch {
    return "";
  }
}
