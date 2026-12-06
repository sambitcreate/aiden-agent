// On-demand KaTeX for transcript markdown.
//
// KaTeX (JS, fonts, and stylesheet) is only needed when a message contains
// `$` math delimiters, so it loads the first time such a message renders.
// Until it is ready the message renders without the math plugins (the TeX
// source shows as typed), then re-renders once KaTeX lands.

import type { Element, ElementContent, Root, RootContent } from "hast";
import type { Options } from "react-markdown";
import type { Plugin } from "unified";
import type { VFile } from "vfile";

type RemarkPlugin = NonNullable<Options["remarkPlugins"]>[number];
type RehypePlugin = NonNullable<Options["rehypePlugins"]>[number];
type RehypeTransform = (tree: Root, file: VFile) => void;

export interface MarkdownMathPlugins {
  remark: RemarkPlugin;
  rehype: RehypePlugin;
  /** For a reply that is still streaming: its trailing formula is not cached. */
  rehypeStreaming: RehypePlugin;
}

let plugins: MarkdownMathPlugins | null = null;
let pending: Promise<boolean> | null = null;
let version = 0;
const listeners = new Set<() => void>();

/** remark-math only recognises `$` delimiters, so this is an exact pre-check. */
export function contentMayContainMath(content: string): boolean {
  return content.includes("$");
}

const loadKatexStylesheet = () => import("katex/dist/katex.min.css");

/**
 * Load remark-math, rehype-katex, and the KaTeX stylesheet once per renderer.
 * Resolves `false` when a chunk fails to load; a later message may retry.
 */
export function loadMarkdownMath(
  loadStylesheet: () => Promise<unknown> = loadKatexStylesheet,
): Promise<boolean> {
  if (plugins) return Promise.resolve(true);
  pending ??= Promise.all([import("remark-math"), import("rehype-katex"), loadStylesheet()]).then(
    ([remarkMathModule, rehypeKatexModule]) => {
      const rehype = cachedRehypeMath(rehypeKatexModule.default as () => RehypeTransform);
      plugins = {
        remark: remarkMathModule.default as RemarkPlugin,
        rehype,
        rehypeStreaming: [rehype, { streaming: true } satisfies CachedMathOptions],
      };
      version += 1;
      for (const listener of listeners) listener();
      return true;
    },
    () => {
      pending = null;
      return false;
    },
  );
  return pending;
}

/** The math plugins once KaTeX has loaded, otherwise `null`. */
export function markdownMathPlugins(): MarkdownMathPlugins | null {
  return plugins;
}

export function subscribeMarkdownMath(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function markdownMathVersion(): number {
  return version;
}

/** Typeset formulas kept across parses; enough for several long math replies. */
export const TYPESET_FORMULA_CACHE_LIMIT = 500;
const typesetFormulas = new Map<string, ElementContent[]>();

function classesOf(node: Element): unknown[] {
  return Array.isArray(node.properties.className) ? node.properties.className : [];
}

function isMathElement(node: Element): boolean {
  const classes = classesOf(node);
  return (
    classes.includes("language-math") ||
    classes.includes("math-display") ||
    classes.includes("math-inline")
  );
}

/**
 * The node rehype-katex replaces for a formula: the element carrying a math
 * class, or the `<pre>` around a math `<code>` (fenced and `$$` math).
 */
function mathScope(node: Element): boolean {
  if (isMathElement(node)) return true;
  return (
    node.tagName === "pre" &&
    node.children.some(
      (child) =>
        child.type === "element" &&
        child.tagName === "code" &&
        classesOf(child).includes("language-math"),
    )
  );
}

function appendScopeKey(node: ElementContent, out: string[]): void {
  if (node.type === "text") {
    out.push("t", String(node.value.length), node.value);
    return;
  }
  if (node.type === "element") {
    out.push("e", node.tagName);
    const properties = node.properties;
    const keys = Object.keys(properties);
    if (keys.length > 1) keys.sort();
    out.push(String(keys.length));
    for (let index = 0; index < keys.length; index += 1) {
      const key = keys[index]!;
      const value = properties[key];
      if (value === undefined) continue;
      out.push(key);
      if (Array.isArray(value)) {
        out.push("a", String(value.length));
        for (let itemIndex = 0; itemIndex < value.length; itemIndex += 1) {
          const item = value[itemIndex];
          out.push(typeof item, String(item));
        }
      } else {
        out.push(typeof value, String(value));
      }
    }
    if (node.data !== undefined) {
      out.push("d", JSON.stringify(node.data));
    }
    const { children } = node;
    out.push(String(children.length));
    for (let index = 0; index < children.length; index += 1) {
      appendScopeKey(children[index]!, out);
    }
    return;
  }
  out.push(
    "o",
    JSON.stringify(node, (key, value: unknown) => (key === "position" ? undefined : value)),
  );
}

/** The scope without source positions, so the same formula anywhere matches. */
function formulaKey(scope: Element): string {
  // Fast path for standard remark-math output: <code class="language-math ...">text</code>
  // or <pre><code class="language-math ...">text</code></pre>.
  if (scope.data === undefined && scope.children.length === 1) {
    const child = scope.children[0]!;
    if (
      scope.tagName === "code" &&
      child.type === "text" &&
      Array.isArray(scope.properties.className) &&
      Object.keys(scope.properties).length === 1
    ) {
      return `c:${scope.properties.className.length}:${scope.properties.className.join("\0")}\0${child.value}`;
    }
    if (
      scope.tagName === "pre" &&
      child.type === "element" &&
      child.tagName === "code" &&
      child.data === undefined &&
      child.children.length === 1 &&
      child.children[0]!.type === "text" &&
      Object.keys(scope.properties).length === 0 &&
      Array.isArray(child.properties.className) &&
      Object.keys(child.properties).length === 1
    ) {
      return `p:${child.properties.className.length}:${child.properties.className.join("\0")}\0${child.children[0]!.value}`;
    }
  }
  const parts: string[] = [];
  appendScopeKey(scope, parts);
  return `g:${parts.join("\0")}`;
}

function cloneHastNode(node: ElementContent): ElementContent {
  if (node.type === "element") {
    const props: Element["properties"] = {};
    const keys = Object.keys(node.properties);
    for (let index = 0; index < keys.length; index += 1) {
      const key = keys[index]!;
      const value = node.properties[key];
      props[key] = Array.isArray(value)
        ? value.slice()
        : value !== null && typeof value === "object"
          ? structuredClone(value)
          : value;
    }
    const children = new Array<ElementContent>(node.children.length);
    for (let index = 0; index < node.children.length; index += 1) {
      children[index] = cloneHastNode(node.children[index]!);
    }
    const cloned: Element = {
      type: "element",
      tagName: node.tagName,
      properties: props,
      children,
    };
    if (node.position !== undefined) cloned.position = structuredClone(node.position);
    if (node.data !== undefined) cloned.data = structuredClone(node.data);
    return cloned;
  }
  if (node.type === "text") {
    const cloned: ElementContent = { type: "text", value: node.value };
    if (node.position !== undefined) cloned.position = structuredClone(node.position);
    if (node.data !== undefined) cloned.data = structuredClone(node.data);
    return cloned;
  }
  if (node.type === "comment") {
    const cloned: ElementContent = { type: "comment", value: node.value };
    if (node.position !== undefined) cloned.position = structuredClone(node.position);
    if (node.data !== undefined) cloned.data = structuredClone(node.data);
    return cloned;
  }
  return structuredClone(node);
}

function cloneHastNodes(nodes: ElementContent[]): ElementContent[] {
  const cloned = new Array<ElementContent>(nodes.length);
  for (let index = 0; index < nodes.length; index += 1) {
    cloned[index] = cloneHastNode(nodes[index]!);
  }
  return cloned;
}

/** The last formula in document order: the one a streaming reply may still be writing. */
function lastMathScope(parent: Root | Element): Element | undefined {
  for (let index = parent.children.length - 1; index >= 0; index -= 1) {
    const child = parent.children[index] as RootContent;
    if (child.type !== "element") continue;
    if (mathScope(child)) return child;
    const nested = lastMathScope(child);
    if (nested) return nested;
  }
  return undefined;
}

interface CachedMathOptions {
  /** The reply is still arriving, so its trailing formula may be a partial prefix. */
  streaming?: boolean;
}

/**
 * Streaming re-parses the whole reply at every release, and rehype-katex
 * typesets every formula in the tree each time. This runs rehype-katex once per
 * distinct formula and reuses the typeset nodes for later parses, so settled
 * formulas cost a lookup instead of a KaTeX render. While a reply streams, its
 * trailing formula (an open `$$` block grows with every release) is typeset
 * without being stored, so its prefixes cannot evict settled formulas.
 */
function cachedRehypeMath(rehypeKatex: () => RehypeTransform): Plugin<[CachedMathOptions?], Root> {
  return function rehypeCachedKatex(options?: CachedMathOptions) {
    const typeset = rehypeKatex();
    const render = (scope: Element, file: VFile, store: boolean): ElementContent[] => {
      const key = formulaKey(scope);
      let nodes = typesetFormulas.get(key);
      if (nodes) {
        // Refresh its place in the LRU order.
        typesetFormulas.delete(key);
        typesetFormulas.set(key, nodes);
      } else {
        const fragment: Root = { type: "root", children: [scope] };
        typeset(fragment, file);
        nodes = fragment.children as ElementContent[];
        if (store) {
          if (typesetFormulas.size >= TYPESET_FORMULA_CACHE_LIMIT) {
            typesetFormulas.delete(typesetFormulas.keys().next().value!);
          }
          typesetFormulas.set(key, nodes);
        }
      }
      // Later stages may rewrite properties, so each tree gets its own copy.
      return cloneHastNodes(nodes);
    };
    const walk = (parent: Root | Element, file: VFile, unsettled: Element | undefined) => {
      for (let index = 0; index < parent.children.length; index += 1) {
        const child = parent.children[index] as RootContent;
        if (child.type !== "element") continue;
        if (!mathScope(child)) {
          walk(child, file, unsettled);
          continue;
        }
        const typesetNodes = render(child, file, child !== unsettled);
        parent.children.splice(index, 1, ...typesetNodes);
        index += typesetNodes.length - 1;
      }
    };
    return (tree: Root, file: VFile) =>
      walk(tree, file, options?.streaming ? lastMathScope(tree) : undefined);
  };
}
