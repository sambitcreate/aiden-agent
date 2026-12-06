/** Selector for everything the bubble layer treats as its own (not click-through, not "outside"). */
export const BOT_BUBBLE_HIT_SELECTOR = [
  "[data-bubble-hit]",
  '[data-slot="popover-content"]',
  '[role="menu"]',
  "[data-sonner-toaster]",
  // An image's full view (and any other dialog) opened from the chat.
  // check-aiden-rules: allow no-dialog-dom-sniff hit-testing what is under the pointer (closest()), not asking whether a dialog is open
  '[data-slot="dialog-content"]',
  '[data-slot="dialog-overlay"]',
  '[role="dialog"]',
  '[role="alertdialog"]',
].join(", ");
