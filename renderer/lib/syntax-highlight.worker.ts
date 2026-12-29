// Dedicated Vite module worker (`?worker`) for off-main-thread syntax highlighting.

import { HighlightEngine } from "./syntax-highlight-engine";
import type { HighlightWorkerRequest, HighlightWorkerResponse } from "./syntax-highlight-protocol";

const engine = new HighlightEngine();

self.onmessage = (event: MessageEvent<HighlightWorkerRequest>) => {
  const request = event.data;
  void engine.handleRequest(request).then((response: HighlightWorkerResponse) => {
    self.postMessage(response);
  });
};
