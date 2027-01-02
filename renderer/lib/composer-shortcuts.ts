// Shared keydown matching and programmatic newline insertion for chat composers
// (main composer, floating Quick Chat composer, and side-question follow-up card).

import {
  COMMAND_BY_ID,
  detectedKeyboardPlatform,
  matchesAccelerator,
  type CommandId,
  type KeyboardEventLike,
  type KeyboardPlatform,
} from "../shared/keybindings";
import { isComposingKey, type DismissKeyEvent } from "./dismiss-key";

export interface ComposerShortcutBindings {
  submit: string | null;
  newline: string | null;
  submitAlternate: string | null;
}

export type ComposerKeyAction = "submit" | "submitAlternate" | "newline" | null;

export const DEFAULT_COMPOSER_SHORTCUT_BINDINGS: ComposerShortcutBindings = {
  submit: COMMAND_BY_ID["composer.submit"].defaultBinding,
  newline: COMMAND_BY_ID["composer.newline"].defaultBinding,
  submitAlternate: COMMAND_BY_ID["composer.submitAlternate"].defaultBinding,
};

/**
 * Resolve effective composer shortcuts, falling back to catalog defaults when
 * shortcuts have not loaded yet or a composer renders outside CommandSystemProvider.
 */
export function resolveComposerShortcutBindings(
  effective?: Readonly<Partial<Record<CommandId, string | null>>> | null,
): ComposerShortcutBindings {
  if (!effective) return DEFAULT_COMPOSER_SHORTCUT_BINDINGS;
  return {
    submit:
      "composer.submit" in effective
        ? (effective["composer.submit"] ?? null)
        : DEFAULT_COMPOSER_SHORTCUT_BINDINGS.submit,
    newline:
      "composer.newline" in effective
        ? (effective["composer.newline"] ?? null)
        : DEFAULT_COMPOSER_SHORTCUT_BINDINGS.newline,
    submitAlternate:
      "composer.submitAlternate" in effective
        ? (effective["composer.submitAlternate"] ?? null)
        : DEFAULT_COMPOSER_SHORTCUT_BINDINGS.submitAlternate,
  };
}

const COMPOSER_MATCH_OPTIONS = { allowBareReturn: true } as const;

export function matchComposerKeyAction(
  event: KeyboardEventLike & DismissKeyEvent,
  bindings: ComposerShortcutBindings,
  platform: KeyboardPlatform = detectedKeyboardPlatform(),
): ComposerKeyAction {
  if (isComposingKey(event)) return null;
  if (
    bindings.submitAlternate &&
    matchesAccelerator(event, bindings.submitAlternate, platform, COMPOSER_MATCH_OPTIONS)
  ) {
    return "submitAlternate";
  }
  if (
    bindings.submit &&
    matchesAccelerator(event, bindings.submit, platform, COMPOSER_MATCH_OPTIONS)
  ) {
    return "submit";
  }
  if (
    bindings.newline &&
    matchesAccelerator(event, bindings.newline, platform, COMPOSER_MATCH_OPTIONS)
  ) {
    return "newline";
  }
  // Preserve Cmd/Ctrl+Enter compatibility for the default alternate busy-send
  // binding when the opposite primary modifier is pressed and unclaimed.
  if (
    bindings.submitAlternate === "Command+Return" &&
    event.key === "Enter" &&
    (event.metaKey || event.ctrlKey) &&
    !event.altKey &&
    !event.shiftKey
  ) {
    return "submitAlternate";
  }
  return null;
}

export function insertNewlineInText(
  value: string,
  selectionStart: number | null | undefined,
  selectionEnd: number | null | undefined,
): { value: string; cursor: number } {
  const start = selectionStart ?? value.length;
  const end = selectionEnd ?? start;
  return {
    value: `${value.slice(0, start)}\n${value.slice(end)}`,
    cursor: start + 1,
  };
}

export function applyTextareaNewline(
  target: HTMLTextAreaElement,
  currentValue: string,
  setValue: (nextValue: string) => void,
  afterSelection?: (cursor: number) => void,
): boolean {
  if (target.readOnly || target.disabled) return false;
  const { value: nextValue, cursor } = insertNewlineInText(
    currentValue,
    target.selectionStart,
    target.selectionEnd,
  );
  setValue(nextValue);
  requestAnimationFrame(() => {
    target.setSelectionRange(cursor, cursor);
    afterSelection?.(cursor);
  });
  return true;
}
