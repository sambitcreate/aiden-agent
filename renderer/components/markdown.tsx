// Markdown renderer for assistant messages. Streaming-safe (re-renders on each
// delta) and styled with semantic tokens so it respects light/dark.
// Supports GFM tables, LaTeX (KaTeX, loaded on demand), and rich code blocks
// (syntax highlighting and per-block copy) via the CodeBlock component.

import * as React from "react";
import ReactMarkdown, {
  defaultUrlTransform,
  type Components,
  type Options,
  type UrlTransform,
} from "react-markdown";
import remarkGfm from "remark-gfm";
import { cn } from "../lib/ui-utils";
import { isLocalFileHref } from "../lib/browser-link-routing";
import {
  contentMayContainMath,
  loadMarkdownMath,
  markdownMathPlugins,
  markdownMathVersion,
  subscribeMarkdownMath,
} from "../lib/markdown-math";
import { describeRichLink, MAX_RICH_LINKS_PER_MESSAGE } from "../lib/rich-link";
import {
  splitMarkdownBlocks,
  type MarkdownBlock as SplitMarkdownBlock,
} from "../lib/streaming-reveal";
import { CodeBlock } from "./code-block";
import { RichLink } from "./rich-link";
import { TranscriptImage } from "./transcript-image";

/**
 * Model-written Markdown inside a native visual. Remote images never load (they
 * show as alt text), and an https link goes to the owner, which asks first.
 */
export interface RestrictedMarkdown {
  openLink: (href: string) => void;
  /** Links stay visible but cannot act (a draft is still streaming). */
  inert: boolean;
}

interface MarkdownProps {
  content: string;
  richLinks?: boolean;
  restricted?: RestrictedMarkdown;
  /** A caller that reuses its tree for another message supplies that message's identity. */
  imageScope?: string;
}

interface MarkdownContentProps extends MarkdownProps {
  /**
   * The text is a streamed prefix: a code fence it leaves open stays plain
   * until it closes, instead of being highlighted again on every release.
   */
  streaming?: boolean;
}

export const MARKDOWN_CLASSNAME = cn(
  // Chat prose gets its own readable scale instead of inflating controls,
  // navigation, and settings through the global UI font-size preference.
  "select-text text-[calc(var(--ui-font-size)+1px)] leading-[1.56] text-primary",
  // Model output routinely contains unbroken runs (URLs, base64, hashes). Wrap
  // them instead of letting one token widen the transcript column. KaTeX lays
  // out its own boxes and scrolls horizontally, so it opts back out.
  "break-words [&_.katex]:break-normal",
  "[&_p]:my-3 [&_p]:max-w-[72ch] first:[&_p]:mt-0 last:[&_p]:mb-0",
  "[&_h1]:max-w-[72ch] [&_h2]:max-w-[72ch] [&_h3]:max-w-[72ch] [&_h1]:text-[1.22em] [&_h2]:text-[1.12em] [&_h3]:text-[1em] [&_h1]:font-semibold [&_h2]:font-semibold [&_h3]:font-semibold [&_h1]:mt-6 [&_h2]:mt-5 [&_h3]:mt-4 [&_h1]:mb-2 [&_h2]:mb-2 [&_h3]:mb-1.5",
  "[&_strong]:font-semibold",
  "[&_ul]:my-3 [&_ul]:max-w-[72ch] [&_ul]:pl-6 [&_ul]:list-disc [&_ol]:my-3 [&_ol]:max-w-[72ch] [&_ol]:pl-6 [&_ol]:list-decimal [&_li]:my-1.5 [&_li>ul]:my-1.5 [&_li>ol]:my-1.5",
  "[&_a]:text-accent-text [&_a]:underline [&_a]:underline-offset-2",
  "[&_blockquote]:my-3 [&_blockquote]:max-w-[72ch] [&_blockquote]:border-l-2 [&_blockquote]:border-separator [&_blockquote]:pl-3.5 [&_blockquote]:text-secondary",
  "[&_table]:my-2 [&_table]:w-full [&_table]:block [&_table]:overflow-x-auto [&_th]:text-left [&_th]:border-b [&_th]:border-separator [&_th]:py-1 [&_th]:px-2 [&_td]:py-1 [&_td]:px-2 [&_td]:border-b [&_td]:border-separator/50",
  "[&_hr]:my-3 [&_hr]:border-separator",
  "[&_.katex-display]:my-3 [&_.katex-display]:overflow-x-auto [&_.katex-display]:overflow-y-hidden [&_.katex-display]:py-1",
);

interface MarkdownNode {
  type?: string;
  url?: string;
  position?: { start?: { offset?: number }; end?: { offset?: number } };
  data?: {
    hProperties?: Record<string, unknown>;
    [key: string]: unknown;
  };
  children?: MarkdownNode[];
}

function remarkRichLinkLimit() {
  return (tree: MarkdownNode) => {
    let richLinkCount = 0;
    const visit = (node: MarkdownNode) => {
      if (
        node.type === "link" &&
        typeof node.url === "string" &&
        richLinkCount < MAX_RICH_LINKS_PER_MESSAGE &&
        describeRichLink(node.url)
      ) {
        richLinkCount += 1;
        node.data = node.data ?? {};
        node.data.hProperties = {
          ...node.data.hProperties,
          "data-rich-link": "true",
        };
      }
      node.children?.forEach(visit);
    };
    visit(tree);
  };
}

const FENCE_OPENER = /^ {0,3}(`{3,}|~{3,})/u;

/** True when a fenced code node's source has no closing fence yet. */
function fenceIsOpen(source: string): boolean {
  const marker = FENCE_OPENER.exec(source)?.[1];
  if (!marker) return false;
  const lines = source.replace(/\n$/u, "").split("\n");
  if (lines.length < 2) return true;
  const closing = lines[lines.length - 1]!.trim();
  const closes =
    closing.length >= marker.length && [...closing].every((character) => character === marker[0]);
  return !closes;
}

/** Marks a trailing code fence that the streamed text has not closed yet. */
function remarkOpenFence() {
  return (tree: MarkdownNode, file: { value: unknown }) => {
    const last = tree.children?.[tree.children.length - 1];
    const start = last?.position?.start?.offset;
    const end = last?.position?.end?.offset;
    if (last?.type !== "code" || start === undefined || end === undefined) return;
    if (!fenceIsOpen(String(file.value).slice(start, end))) return;
    last.data = last.data ?? {};
    last.data.hProperties = { ...last.data.hProperties, "data-open-fence": "true" };
  };
}

/**
 * The default sanitizer blanks `file:` links (and `name.ext:12`, read as a
 * scheme), so agent links to local files would do nothing. Keep those link
 * targets; the link router decides where they open.
 */
const urlTransform: UrlTransform = (url, key) =>
  key === "href" && isLocalFileHref(url) ? url : defaultUrlTransform(url);

/**
 * Plugin lists for one message. Math plugins join only when the content has a
 * `$` and KaTeX has loaded; the first such message starts the load.
 */
const ignoreMathLoad = () => () => {};
const noMathVersion = () => 0;
const NO_REHYPE_PLUGINS: NonNullable<Options["rehypePlugins"]> = [];
const REMARK_BASE: NonNullable<Options["remarkPlugins"]> = [remarkGfm];
const REMARK_RICH: NonNullable<Options["remarkPlugins"]> = [remarkGfm, remarkRichLinkLimit];
const REMARK_STREAMING: NonNullable<Options["remarkPlugins"]> = [remarkGfm, remarkOpenFence];
const REMARK_STREAMING_RICH: NonNullable<Options["remarkPlugins"]> = [
  remarkGfm,
  remarkRichLinkLimit,
  remarkOpenFence,
];

function useMarkdownPlugins(content: string, richLinks: boolean, streaming = false) {
  const needsMath = contentMayContainMath(content);
  // Only messages that can hold math re-render when KaTeX arrives.
  React.useSyncExternalStore(
    needsMath ? subscribeMarkdownMath : ignoreMathLoad,
    needsMath ? markdownMathVersion : noMathVersion,
    needsMath ? markdownMathVersion : noMathVersion,
  );
  React.useEffect(() => {
    if (needsMath) void loadMarkdownMath();
  }, [needsMath]);
  const math = needsMath ? markdownMathPlugins() : null;
  const remarkPlugins = React.useMemo(() => {
    if (!math) {
      if (streaming) return richLinks ? REMARK_STREAMING_RICH : REMARK_STREAMING;
      return richLinks ? REMARK_RICH : REMARK_BASE;
    }
    return [
      remarkGfm,
      math.remark,
      ...(richLinks ? [remarkRichLinkLimit] : []),
      ...(streaming ? [remarkOpenFence] : []),
    ];
  }, [math, richLinks, streaming]);
  const rehypePlugins = React.useMemo(
    () => (math ? [streaming ? math.rehypeStreaming : math.rehype] : NO_REHYPE_PLUGINS),
    [math, streaming],
  );
  return {
    remarkPlugins,
    rehypePlugins,
    urlTransform,
  };
}

// Chat fences offer the SVG Preview toggle; restricted (render_ui) Markdown does not.
function renderMarkdownCode(
  { className, children, ...props }: React.ComponentProps<"code">,
  previewable: boolean,
) {
  const match = /language-(\w+)/.exec(className || "");
  const text = String(children ?? "");
  const isBlock = !!match || text.includes("\n");
  if (isBlock) {
    const open = (props as { "data-open-fence"?: string })["data-open-fence"] === "true";
    return <CodeBlock code={text} lang={match?.[1]} plain={open} previewable={previewable} />;
  }
  return (
    <code className="rounded-md bg-well px-1.5 py-0.5 font-mono text-[0.9em]">{children}</code>
  );
}

const components: Components = {
  img: ({ src, alt, title }) => <TranscriptImage key={src} src={src} alt={alt} title={title} />,
  // Unwrap <pre> — CodeBlock renders its own container/scroller.
  pre: ({ children }) => <>{children}</>,
  code: (props) => renderMarkdownCode(props, true),
  a: ({ node, children, href, ...props }) => {
    void node;
    const { "data-rich-link": richLink, ...anchorProps } = props as typeof props & {
      "data-rich-link"?: string;
    };
    if (richLink === "true" && href) {
      return (
        <RichLink href={href} {...anchorProps}>
          {children}
        </RichLink>
      );
    }
    return (
      <a href={href} {...anchorProps}>
        {children}
      </a>
    );
  },
};

const RestrictedMarkdownContext = React.createContext<RestrictedMarkdown | null>(null);

function isHttpsHref(href: string): boolean {
  try {
    return new URL(href).protocol === "https:";
  } catch {
    return false;
  }
}

/** A restricted link is text unless it is https; an https one is a button that asks its owner. */
function RestrictedLink({ href, children }: { href?: string; children?: React.ReactNode }) {
  const policy = React.useContext(RestrictedMarkdownContext);
  if (!policy || !href || !isHttpsHref(href)) return <span>{children}</span>;
  return (
    <button
      type="button"
      disabled={policy.inert}
      onClick={() => policy.openLink(href)}
      className="m-0 appearance-none border-0 bg-transparent p-0 [font:inherit] text-accent-text underline underline-offset-2 disabled:cursor-default disabled:text-secondary disabled:no-underline"
    >
      {children}
    </button>
  );
}

/** Same as `components`, except that nothing remote loads and no link navigates directly. */
const restrictedComponents: Components = {
  ...components,
  code: (props) => renderMarkdownCode(props, false),
  img: ({ alt }) => (alt ? <span className="text-secondary">{alt}</span> : null),
  a: ({ href, children }) => <RestrictedLink href={href}>{children}</RestrictedLink>,
};

const restrictedInlineComponents: Components = {
  ...restrictedComponents,
  p: ({ children }) => <>{children}</>,
};

const MARKDOWN_TREE_CACHE_LIMIT = 256;
const MARKDOWN_BLOCK_CACHE_MAX_CHARS = 32_768;
const BLOCK_SPLIT_CACHE_LIMIT = 128;

const markdownTreeCache = new Map<string, React.ReactNode>();
const splitBlocksCache = new Map<string, readonly SplitMarkdownBlock[] | null>();

function getCachedSplitBlocks(content: string): readonly SplitMarkdownBlock[] | null {
  if (content.length > MARKDOWN_BLOCK_CACHE_MAX_CHARS) return splitMarkdownBlocks(content);
  const hit = splitBlocksCache.get(content);
  if (hit !== undefined) {
    // Refresh LRU recency.
    splitBlocksCache.delete(content);
    splitBlocksCache.set(content, hit);
    return hit;
  }
  const computed = splitMarkdownBlocks(content);
  if (splitBlocksCache.size >= BLOCK_SPLIT_CACHE_LIMIT) {
    const oldest = splitBlocksCache.keys().next().value;
    if (oldest !== undefined) splitBlocksCache.delete(oldest);
  }
  splitBlocksCache.set(content, computed);
  return computed;
}

function renderSettledMarkdownTree(
  content: string,
  richLinks: boolean,
  mathVersionTag: number,
  plugins: {
    remarkPlugins: Options["remarkPlugins"];
    rehypePlugins: Options["rehypePlugins"];
    urlTransform: UrlTransform;
  },
): React.ReactNode {
  if (content.length > MARKDOWN_BLOCK_CACHE_MAX_CHARS) {
    return ReactMarkdown({
      ...plugins,
      components,
      children: content,
    });
  }
  const key = `${richLinks ? 1 : 0}\0${mathVersionTag}\0${content}`;
  const hit = markdownTreeCache.get(key);
  if (hit !== undefined) {
    markdownTreeCache.delete(key);
    markdownTreeCache.set(key, hit);
    return hit;
  }
  const tree = ReactMarkdown({
    ...plugins,
    components,
    children: content,
  });
  if (markdownTreeCache.size >= MARKDOWN_TREE_CACHE_LIMIT) {
    const oldest = markdownTreeCache.keys().next().value;
    if (oldest !== undefined) markdownTreeCache.delete(oldest);
  }
  markdownTreeCache.set(key, tree);
  return tree;
}

/**
 * Idle-time pre-warm for adjacent settled turn cards in TurnDeck: populates
 * the pure block-split & unified/remark AST->ReactNode LRU cache without
 * mounting any off-screen DOM nodes.
 */
export function prewarmSettledMarkdown(
  content: string,
  richLinks = true,
  deadline?: { timeRemaining(): number },
): void {
  if (!content || content.length > MARKDOWN_BLOCK_CACHE_MAX_CHARS) return;
  const overBudget = richLinks && exceedsRichLinkBudget(content);
  const blocks = overBudget ? null : getCachedSplitBlocks(content);
  const chunks = blocks ? blocks.map((b) => b.text) : [content];
  for (const text of chunks) {
    if (deadline && deadline.timeRemaining() < 3) return;
    if (text.length > MARKDOWN_BLOCK_CACHE_MAX_CHARS) continue;
    const needsMath = contentMayContainMath(text);
    const math = needsMath ? markdownMathPlugins() : null;
    if (needsMath && !math) continue;
    const mathTag = math ? markdownMathVersion() : 0;
    const remarkPlugins = math
      ? [remarkGfm, math.remark, ...(richLinks ? [remarkRichLinkLimit] : [])]
      : richLinks
        ? REMARK_RICH
        : REMARK_BASE;
    const rehypePlugins = math ? [math.rehype] : NO_REHYPE_PLUGINS;
    renderSettledMarkdownTree(text, richLinks, mathTag, {
      remarkPlugins,
      rehypePlugins,
      urlTransform,
    });
  }
}

export const MarkdownContent = React.memo(function MarkdownContent({
  content,
  richLinks = false,
  restricted,
  streaming = false,
  imageScope,
}: MarkdownContentProps) {
  const plugins = useMarkdownPlugins(content, richLinks, streaming);
  if (!restricted && !streaming) {
    const mathTag =
      contentMayContainMath(content) && markdownMathPlugins() ? markdownMathVersion() : 0;
    const tree = renderSettledMarkdownTree(content, richLinks, mathTag, plugins);
    return <React.Fragment key={imageScope}>{tree}</React.Fragment>;
  }
  return (
    <RestrictedMarkdownContext.Provider value={restricted ?? null}>
      <ReactMarkdown
        key={imageScope}
        {...plugins}
        components={restricted ? restrictedComponents : components}
      >
        {content}
      </ReactMarkdown>
    </RestrictedMarkdownContext.Provider>
  );
});

export const MarkdownBlock = MarkdownContent;

interface MarkdownBlocksProps extends MarkdownContentProps {
  blocks?: readonly SplitMarkdownBlock[] | null;
}

function exceedsRichLinkBudget(content: string): boolean {
  let count = 0;
  let offset = 0;
  while (true) {
    const next = content.indexOf("://", offset);
    if (next < 0) return false;
    count += 1;
    if (count > MAX_RICH_LINKS_PER_MESSAGE) return true;
    offset = next + 3;
  }
}

/**
 * Renders top-level blocks as memoized fragments when safe (no cross-block
 * constructs), falling back seamlessly to single-document `<MarkdownContent>`.
 */
export const MarkdownBlocks = React.memo(function MarkdownBlocks({
  content,
  blocks: blocksProp,
  richLinks = false,
  restricted,
  streaming = false,
  imageScope,
}: MarkdownBlocksProps) {
  const overRichLinkBudget = React.useMemo(
    () => richLinks && exceedsRichLinkBudget(content),
    [content, richLinks],
  );
  const computedBlocks = React.useMemo(
    () => (overRichLinkBudget || blocksProp !== undefined ? null : getCachedSplitBlocks(content)),
    [blocksProp, content, overRichLinkBudget],
  );
  const blocks = overRichLinkBudget ? null : blocksProp === undefined ? computedBlocks : blocksProp;
  if (blocks === null) {
    return (
      <MarkdownContent
        key="fallback"
        content={content}
        richLinks={richLinks}
        restricted={restricted}
        streaming={streaming}
        imageScope={imageScope}
      />
    );
  }
  return (
    <>
      {blocks.map((block, index) => (
        <React.Fragment key={block.key}>
          {index > 0 ? "\n" : null}
          <MarkdownBlock
            content={block.text}
            richLinks={richLinks}
            restricted={restricted}
            streaming={streaming && !block.committed}
            imageScope={imageScope}
          />
        </React.Fragment>
      ))}
    </>
  );
});

export const Markdown = React.memo(function Markdown({
  content,
  richLinks = false,
  restricted,
  imageScope,
}: MarkdownProps) {
  return (
    <div className={MARKDOWN_CLASSNAME}>
      <MarkdownBlocks
        content={content}
        richLinks={richLinks}
        restricted={restricted}
        imageScope={imageScope}
      />
    </div>
  );
});

const inlineComponents: Components = {
  ...components,
  p: ({ children }) => <>{children}</>,
};

export const MarkdownInline = React.memo(function MarkdownInline({
  content,
  richLinks = false,
  restricted,
  imageScope,
}: MarkdownProps) {
  const plugins = useMarkdownPlugins(content, richLinks);
  return (
    <RestrictedMarkdownContext.Provider value={restricted ?? null}>
      <ReactMarkdown
        key={imageScope}
        {...plugins}
        components={restricted ? restrictedInlineComponents : inlineComponents}
      >
        {content}
      </ReactMarkdown>
    </RestrictedMarkdownContext.Provider>
  );
});
