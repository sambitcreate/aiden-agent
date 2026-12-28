import React from "react";
import { renderToString } from "react-dom/server";
import App from "./App";
import { metadataForPath, renderHead } from "./seo";
import { normalizeRoutePath } from "./lib/routing";

export { routePaths } from "./content";

function normalizePath(path: string) {
  return normalizeRoutePath(path);
}

export function render(path: string) {
  const normalizedPath = normalizePath(path);
  const meta = metadataForPath(normalizedPath);
  const html = renderToString(
    <React.StrictMode>
      <App initialPath={normalizedPath} />
    </React.StrictMode>,
  );

  return {
    html,
    title: meta.title,
    description: meta.description,
    head: renderHead(normalizedPath),
  };
}
