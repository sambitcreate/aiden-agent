import { lazy, Suspense, useEffect, useState } from "react";
import { Home } from "./Home";
import { Login } from "./Login";
import { Pricing } from "./Pricing";
import { Probe } from "./Probe";

// 5a (S267): loaded only on /tokens, so its :root variables never reach the other routes.
const Tokens = lazy(() => import("./Tokens").then((module) => ({ default: module.Tokens })));

/** No router: switch on the pathname and follow popstate. */
export function App() {
  const [path, setPath] = useState(location.pathname);
  useEffect(() => {
    const onPop = () => setPath(location.pathname);
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);
  // The footer follows the route on every page (4b: one edit updates every frame); main stays #root's first child.
  return (
    <>
      {path === "/pricing" ? (
        <Pricing />
      ) : path === "/probe" ? (
        <Probe />
      ) : path === "/login" ? (
        <Login />
      ) : path === "/tokens" ? (
        <Suspense fallback={null}>
          <Tokens />
        </Suspense>
      ) : (
        <Home />
      )}
      <footer id="site-footer">Made with the fixture</footer>
    </>
  );
}
