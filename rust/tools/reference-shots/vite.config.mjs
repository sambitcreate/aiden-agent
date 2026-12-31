// Vite for the reference shots: the renderer's React and Tailwind plugins over the repo root,
// bound to 127.0.0.1 on a free port, plus `/__reference-story.html` for per-package stories.
// Development server only: nothing here is built or shipped.

import path from "node:path";

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";

const STORY_PAGE = `<!doctype html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>Aiden Agent</title>
  </head>
  <body><div id="root"></div><script type="module" src="/rust/tools/reference-shots/lib/story-host.tsx"></script></body>
</html>`;

function referenceStoryPage() {
  return {
    name: "aiden-reference-story-page",
    configureServer(server) {
      server.middlewares.use(async (req, res, next) => {
        if (!req.url?.startsWith("/__reference-story.html")) return next();
        const html = await server.transformIndexHtml(req.url, STORY_PAGE);
        res.setHeader("Content-Type", "text/html");
        res.end(html);
      });
    },
  };
}

// The app's stylesheet leaves the component sink's own classes out (`@source not` since v0.75.0), so
// the page's grids would fall apart. The captures show that page, so they keep the classes.
function componentSinkClasses() {
  const rule = '@source not "./component-sink/**/*";';
  return {
    name: "aiden-component-sink-classes",
    enforce: "pre",
    transform(code, id) {
      if (!id.split("?")[0].endsWith("/renderer/styles.css")) return null;
      if (!code.includes(rule)) throw new Error("renderer/styles.css no longer has the component-sink source rule");
      return code.replace(rule, "");
    },
  };
}

export function referenceShotsConfig(root) {
  return {
    root,
    configFile: false,
    plugins: [react(), componentSinkClasses(), tailwindcss(), referenceStoryPage()],
    define: { __APP_DISPLAY_NAME__: JSON.stringify("Aiden Agent Dev") },
    logLevel: "warn",
    clearScreen: false,
    server: {
      host: "127.0.0.1",
      port: 0,
      strictPort: false,
      open: false,
      hmr: false,
      fs: { allow: [root] },
      watch: { ignored: ["**/rust/target/**", "**/.git/**"] },
    },
    resolve: { alias: { "@reference-shots": path.join(root, "rust/tools/reference-shots") } },
  };
}

export default referenceShotsConfig(path.resolve(import.meta.dirname, "../../.."));
