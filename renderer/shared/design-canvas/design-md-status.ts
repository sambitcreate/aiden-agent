/**
 * The fixed words for each DESIGN.md reader status (design mode v2 Phase 5b,
 * S236). `design_system`'s answers and the Styles frame show the same words,
 * so they live here, shared by main and the renderer. Pure: no Node or DOM.
 */

/** The most bytes of DESIGN.md that are read and linted (spec R3). */
export const DESIGN_MD_MAX_BYTES = 65_536;

/** Fixed words for each status that carries no findings. */
export const STATUS_WORDS: Readonly<Record<string, string>> = Object.freeze({
  missing: "There's no DESIGN.md for this app yet. design_system with action draft can start one.",
  invalid: "That DESIGN.md can't be used: it's outside the workspace or its path isn't safe.",
  "too-large": `This DESIGN.md is over ${DESIGN_MD_MAX_BYTES / 1024} KiB, so it isn't checked.`,
  unreadable: "This DESIGN.md can't be read.",
  "timed-out": "Checking this DESIGN.md took too long.",
  "lint-failed": "The DESIGN.md linter failed on this file.",
  "linter-unavailable": "The DESIGN.md linter isn't available right now.",
  busy: "The DESIGN.md linter is busy. Try again in a moment.",
});

/** The words for `status`, or undefined for `ok` and for a status this build doesn't know. */
export function designMdStatusWords(status: string): string | undefined {
  return Object.prototype.hasOwnProperty.call(STATUS_WORDS, status)
    ? STATUS_WORDS[status]
    : undefined;
}
