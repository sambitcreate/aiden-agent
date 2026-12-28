import * as React from "react";
import { observeResize } from "./observe-resize";

/** Live pixel width of `ref`, seeded with `window.innerWidth` and updated via `ResizeObserver`. */
export function useContainerWidth(ref: React.RefObject<HTMLElement | null>): number {
  const [width, setWidth] = React.useState(() => window.innerWidth);
  React.useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    const measure = () => setWidth(element.getBoundingClientRect().width);
    measure();
    return observeResize(element, measure);
  }, [ref]);
  return width;
}
