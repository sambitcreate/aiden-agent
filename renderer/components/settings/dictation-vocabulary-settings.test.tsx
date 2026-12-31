import assert from "node:assert/strict";
import test from "node:test";
import * as React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import {
  DictationVocabularyView,
  type DictationVocabularyViewProps,
} from "./dictation-vocabulary-settings.js";

const noop = () => undefined;

function props(extra: Partial<DictationVocabularyViewProps> = {}): DictationVocabularyViewProps {
  return {
    terms: [],
    draft: "",
    error: null,
    saving: false,
    onDraftChange: noop,
    onAdd: noop,
    onRemove: noop,
    ...extra,
  };
}

type Element = React.ReactElement<Record<string, unknown> & { children?: React.ReactNode }>;

function findAll(node: React.ReactNode, match: (element: Element) => boolean): Element[] {
  const found: Element[] = [];
  const visit = (current: React.ReactNode) => {
    if (Array.isArray(current)) return current.forEach(visit);
    if (!React.isValidElement(current)) return;
    const element = current as Element;
    if (match(element)) found.push(element);
    visit(element.props.children);
  };
  visit(node);
  return found;
}

test("an empty list explains itself and cannot add a blank word", () => {
  const html = renderToStaticMarkup(<DictationVocabularyView {...props()} />);
  assert.match(html, /No custom words yet\./);
  assert.match(html, /aria-label="Custom word"/);
  assert.match(html, /<button[^>]*type="submit"[^>]*disabled=""/);
});

test("saved words are listed with a named remove action for each", () => {
  const removed: number[] = [];
  const tree = DictationVocabularyView(
    props({ terms: ["Aiden", "Kubernetes"], onRemove: (index) => removed.push(index) }),
  );
  const html = renderToStaticMarkup(tree);
  assert.match(html, /aria-label="Custom words"/);
  assert.match(html, /Aiden.*Kubernetes/s);
  const [remove] = findAll(tree, (element) => element.props["aria-label"] === "Remove Kubernetes");
  (remove.props.onClick as () => void)();
  assert.deepEqual(removed, [1]);
});

test("a rejected word is announced and tied to the input", () => {
  const html = renderToStaticMarkup(
    <DictationVocabularyView {...props({ draft: "x", error: "Already in the list." })} />,
  );
  assert.match(html, /role="alert"[^>]*>Already in the list\./);
  assert.match(html, /aria-invalid="true"/);
});

test("submitting the form adds the word without reloading the page", () => {
  let added = 0;
  let prevented = false;
  const tree = DictationVocabularyView(props({ draft: "Aiden", onAdd: () => (added += 1) }));
  const [form] = findAll(tree, (element) => element.type === "form");
  (form.props.onSubmit as (event: { preventDefault(): void }) => void)({
    preventDefault: () => (prevented = true),
  });
  assert.equal(prevented, true);
  assert.equal(added, 1);
});
