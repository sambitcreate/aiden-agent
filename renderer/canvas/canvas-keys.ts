// Key handling shared by the canvas and what sits on top of it.

/** A text field or editable region: its keys are typing, never canvas keys. */
export function isEditableTarget(target: EventTarget | null): boolean {
  return (
    typeof HTMLElement !== "undefined" &&
    target instanceof HTMLElement &&
    (target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName))
  );
}
