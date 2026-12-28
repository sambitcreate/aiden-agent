import { type ReactElement, act } from "react";
import { createRoot, type Root } from "react-dom/client";

type RenderOptions = {
  container?: HTMLElement;
};

const mountedRoots: Root[] = [];

export function render(ui: ReactElement, options: RenderOptions = {}) {
  const container = options.container ?? document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  mountedRoots.push(root);

  act(() => {
    root.render(ui);
  });

  return {
    container,
    unmount: () => {
      act(() => {
        root.unmount();
      });
    },
  };
}

export function cleanup() {
  act(() => {
    mountedRoots.splice(0).forEach((root) => root.unmount());
  });
  document.body.innerHTML = "";
}

export { act };
