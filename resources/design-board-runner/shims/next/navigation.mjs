import React from "react";

export function useRouter() {
  return React.useMemo(
    () => ({
      push: () => {},
      replace: () => {},
      refresh: () => {},
      back: () => {},
      forward: () => {},
      prefetch: async () => {},
    }),
    [],
  );
}

export function usePathname() {
  return "/";
}

export function useSearchParams() {
  return React.useMemo(() => new globalThis.URLSearchParams(), []);
}

export function useParams() {
  return React.useMemo(() => ({}), []);
}

export function useSelectedLayoutSegment() {
  return null;
}

export function useSelectedLayoutSegments() {
  return React.useMemo(() => [], []);
}

export function redirect(url) {
  throw new Error(`Next redirect(${String(url)}) isn't supported in component cards.`);
}

export function permanentRedirect(url) {
  throw new Error(`Next permanentRedirect(${String(url)}) isn't supported in component cards.`);
}

export function notFound() {
  throw new Error("Next notFound() isn't supported in component cards.");
}

export const ReadonlyURLSearchParams = globalThis.URLSearchParams;
