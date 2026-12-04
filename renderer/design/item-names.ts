// What a person calls each item on the design canvas: the side panel's
// names, kept free of React so the find search can use them too (S212).

import type { DesignFrame } from "../shared/design-canvas/schema";

/** What a person calls each kind of item. */
export function designKindName(frame: Pick<DesignFrame, "kind" | "shape" | "arrow">): string {
  switch (frame.kind) {
    case "file":
      return "Page";
    case "artifact":
      return "Artifact";
    case "image":
      return "Image";
    case "note":
      return "Note";
    case "group":
      return "Group";
    case "text":
      return "Text";
    case "shape":
      return frame.shape === "oval" ? "Oval" : "Rectangle";
    case "connector":
      return frame.arrow ? "Arrow" : "Line";
    case "stroke":
      return "Drawing";
    case "frame":
      return "Artboard";
    case "app":
      return "App page";
    case "styles":
      return "Styles";
    case "component":
      return "Component";
  }
}

/**
 * An item's name in the panel: its title, or what it is. A note or text item
 * that was never renamed goes by its first words.
 */
export function designItemName(frame: DesignFrame): string {
  const title = frame.title.trim();
  if (
    (frame.kind === "note" || frame.kind === "text") &&
    (title === "" || title === designKindName(frame))
  ) {
    const words = (frame.text ?? "")
      .split("\n")
      .map((line) =>
        line
          .replace(/^\s*(?:[-*]|\d+\.)\s+/u, "")
          .replace(/<\/?u>|\*\*?|\[|\]\([^)]*\)/gu, "")
          .trim(),
      )
      .find((line) => line.length > 0);
    if (words) return words.length > 40 ? `${words.slice(0, 39)}…` : words;
  }
  return title || designKindName(frame);
}
