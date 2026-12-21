import React from "react";
import { createRoot, hydrateRoot } from "react-dom/client";
import App from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { normalizeRoutePath } from "./lib/routing";
import "./styles/base.css";
import "./styles/site.css";
import "./styles/tour.css";

const rootElement = document.getElementById("root");
if (!rootElement) {
  throw new Error("Client entry failed: #root element is missing from the document.");
}

const app = (
  <React.StrictMode>
    <ErrorBoundary>
      <App initialPath={normalizeRoutePath(window.location.pathname)} />
    </ErrorBoundary>
  </React.StrictMode>
);

if (rootElement.dataset.prerendered === "true") {
  hydrateRoot(rootElement, app);
} else {
  createRoot(rootElement).render(app);
}
