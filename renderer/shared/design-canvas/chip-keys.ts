/**
 * Zero-import string key helpers shared by `element-chips.ts`, `app-directions.ts`,
 * and `code-drift.ts` so composer chip storage does not pull canvas schemas or
 * token scanners into the main window's initial JS bundle.
 */

export function pagePath(route: string): { path: string; query: string } {
  const cut = route.search(/[?#]/u);
  let page = cut < 0 ? route : route.slice(0, cut);
  while (page.length > 1 && page.endsWith("/")) page = page.slice(0, -1);
  return { path: page, query: cut < 0 ? "" : route.slice(cut) };
}

export function driftKey(drift: {
  token: string;
  cssVar: string;
  designValue: string;
  liveValue: string;
}): string {
  return [drift.token, drift.cssVar, drift.designValue, drift.liveValue].join("\u0000");
}
