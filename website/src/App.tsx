import * as React from "react";
import { Footer } from "./components/Footer";
import { Header } from "./components/Header";
import { HomePage } from "./components/HomePage";
import { LegalPage } from "./components/LegalPage";
import { PageTransition } from "./components/PageTransition";
import { ProductPage } from "./components/ProductPage";
import { subpages, type SubpagePath } from "./content";
import { TourPage } from "./tour/TourPage";
import { hashTargetId, normalizeRoutePath, routePathFromUrlPathname } from "./lib/routing";
import { canonicalUrl, metadataForPath, type RoutePath } from "./seo";

type AppProps = {
  initialPath?: string;
};

type NavigationType = "nav-forward";

type PendingScroll = {
  hash: string;
  behavior: ScrollBehavior;
};

const { startTransition, useCallback, useEffect, useEffectEvent, useRef, useState } = React;

export default function App({ initialPath }: AppProps) {
  const [path, setPath] = useState<RoutePath>(() =>
    normalizeRoutePath(initialPath ?? getBrowserPath()),
  );
  const pathRef = useRef(path);
  const pendingScrollRef = useRef<PendingScroll | null>(null);
  const handledInitialHashRef = useRef(false);
  const mainRef = useRef<HTMLElement>(null);
  const hasNavigatedRef = useRef(false);

  useEffect(() => {
    const meta = metadataForPath(path);
    document.title = meta.title;
    document.querySelector('meta[name="description"]')?.setAttribute("content", meta.description);
    setCanonicalLink(canonicalUrl(path));
  }, [path]);

  const scrollToHash = useCallback((hash: string, behavior: ScrollBehavior) => {
    if (!hash) {
      window.scrollTo({ top: 0, left: 0, behavior });
      return;
    }

    const targetId = hashTargetId(hash);
    if (!targetId) return;

    const target = document.getElementById(targetId);
    if (!target) return;

    target.scrollIntoView({ behavior, block: "start" });
    if (targetId === "main-content") target.focus({ preventScroll: true });
  }, []);

  const navigateTo = useCallback(
    (targetPath: RoutePath, hash: string, historyMode: "push" | "replace") => {
      const transitionType: NavigationType = "nav-forward";
      const targetUrl = `${targetPath === "/" ? "/" : targetPath}${hash}`;

      pendingScrollRef.current = { hash, behavior: "auto" };
      hasNavigatedRef.current = true;

      startTransition(() => {
        addNavigationTransitionType(transitionType);
        if (historyMode === "replace") {
          window.history.replaceState(null, "", targetUrl);
        } else {
          window.history.pushState(null, "", targetUrl);
        }
        setPath(targetPath);
      });
    },
    [],
  );
  const navigateToEvent = useEffectEvent(navigateTo);
  const scrollToHashEvent = useEffectEvent(scrollToHash);

  useEffect(() => {
    pathRef.current = path;
    const pendingScroll = pendingScrollRef.current;
    pendingScrollRef.current = null;

    if (!pendingScroll) return undefined;

    let timeoutId = 0;
    const frameId = requestAnimationFrame(() => {
      scrollToHash(pendingScroll.hash, pendingScroll.behavior);
      if (pendingScroll.hash) {
        timeoutId = window.setTimeout(() => {
          scrollToHash(pendingScroll.hash, pendingScroll.behavior);
        }, 260);
      }
    });

    return () => {
      cancelAnimationFrame(frameId);
      if (timeoutId) window.clearTimeout(timeoutId);
    };
  }, [path, scrollToHash]);

  useEffect(() => {
    if (!hasNavigatedRef.current) return;
    const timeoutId = window.setTimeout(() => {
      mainRef.current?.focus({ preventScroll: true });
    }, 0);
    return () => window.clearTimeout(timeoutId);
  }, [path]);

  useEffect(() => {
    if (handledInitialHashRef.current || !window.location.hash) return undefined;
    handledInitialHashRef.current = true;

    let innerFrameId = 0;
    let timeoutId = 0;
    const frameId = requestAnimationFrame(() => {
      innerFrameId = requestAnimationFrame(() => {
        scrollToHash(window.location.hash, "auto");
        timeoutId = window.setTimeout(() => {
          scrollToHash(window.location.hash, "auto");
        }, 260);
      });
    });

    return () => {
      cancelAnimationFrame(frameId);
      cancelAnimationFrame(innerFrameId);
      if (timeoutId) window.clearTimeout(timeoutId);
    };
  }, [scrollToHash]);

  useEffect(() => {
    const handleClick = (event: MouseEvent) => {
      if (
        event.defaultPrevented ||
        event.button !== 0 ||
        event.metaKey ||
        event.altKey ||
        event.ctrlKey ||
        event.shiftKey
      ) {
        return;
      }

      const target = event.target;
      const anchor =
        target instanceof Element ? target.closest<HTMLAnchorElement>("a[href]") : null;
      if (
        !anchor ||
        (anchor.target && anchor.target !== "_self") ||
        anchor.hasAttribute("download")
      ) {
        return;
      }

      const url = new URL(anchor.href, window.location.href);
      if (url.protocol !== "http:" && url.protocol !== "https:") return;
      if (url.origin !== window.location.origin) return;

      const targetPath = routePathFromUrlPathname(url.pathname);
      if (!targetPath) return;

      event.preventDefault();

      if (targetPath === pathRef.current) {
        const targetUrl = `${targetPath === "/" ? "/" : targetPath}${url.hash}`;
        if (window.location.pathname + window.location.hash !== targetUrl) {
          window.history.pushState(null, "", targetUrl);
        }
        scrollToHashEvent(url.hash, url.hash ? smoothScrollBehavior() : "auto");
        return;
      }

      navigateToEvent(targetPath, url.hash, "push");
    };

    const handlePopState = () => {
      const targetPath = routePathFromUrlPathname(window.location.pathname) ?? "/";
      const currentPath = pathRef.current;
      const transitionType: NavigationType = "nav-forward";
      pendingScrollRef.current =
        targetPath !== currentPath && window.location.hash
          ? { hash: window.location.hash, behavior: "auto" }
          : null;

      if (targetPath !== currentPath) {
        hasNavigatedRef.current = true;
      }

      startTransition(() => {
        addNavigationTransitionType(transitionType);
        setPath(targetPath);
      });
    };

    document.addEventListener("click", handleClick);
    window.addEventListener("popstate", handlePopState);

    return () => {
      document.removeEventListener("click", handleClick);
      window.removeEventListener("popstate", handlePopState);
    };
  }, []);

  return (
    <>
      <Header currentPath={path} />
      <PageTransition routeKey={path}>
        <div className="route-page" data-route={routeKind(path)}>
          <main id="main-content" tabIndex={-1} ref={mainRef}>
            <div className="visually-hidden" aria-live="polite" aria-atomic="true">
              {metadataForPath(path).title}
            </div>
            <RouteContent path={path} />
          </main>
          <Footer />
        </div>
      </PageTransition>
    </>
  );
}

function RouteContent({ path }: { path: RoutePath }) {
  if (path === "/privacy") return <LegalPage page="privacy" />;
  if (path === "/terms") return <LegalPage page="terms" />;
  if (path in subpages) return <ProductPage page={path as SubpagePath} />;

  if (path === "/a-day-with-aiden") return <TourPage />;
  return <HomePage />;
}

function routeKind(path: RoutePath) {
  if (path === "/") return "home";
  if (path === "/privacy" || path === "/terms") return "legal";
  if (path === "/a-day-with-aiden") return "tour";
  return "product";
}

function getBrowserPath() {
  if (typeof window === "undefined") return "/";
  return window.location.pathname;
}

function smoothScrollBehavior(): ScrollBehavior {
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth";
}

function addNavigationTransitionType(type: NavigationType) {
  const addTransitionType = (
    React as typeof React & {
      addTransitionType?: (transitionType: NavigationType) => void;
    }
  ).addTransitionType;

  addTransitionType?.(type);
}

function setCanonicalLink(href: string) {
  let canonical = document.querySelector<HTMLLinkElement>('link[rel="canonical"]');
  if (!canonical) {
    canonical = document.createElement("link");
    canonical.rel = "canonical";
    document.head.appendChild(canonical);
  }
  canonical.href = href;
}
