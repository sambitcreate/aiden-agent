// A single chat message. User messages are right-aligned bubbles; assistant
// messages render markdown full-width, native-transcript style.

import * as React from "react";
import { ChevronDown, MessagesSquare, Mic } from "lucide-react";
import { Button, Callout, ErrorBoundary, Text } from "./ui-core";
import { AidenIcon } from "./aiden-icon";
import { Markdown } from "./markdown";
import { StreamingMarkdownReveal } from "./streaming-markdown-reveal";
import { CopyButton } from "./copy-button";
import { MessageActions } from "./message-actions";
import { ForkMessageButton, type MessageForkAction } from "./fork-message-button";
import type { ReadAloudActionProps } from "./read-aloud-button";
import type { Attachment, ChatMessage } from "../lib/types";
import type { GrabbedElementContextV1 } from "../shared/browser-element-grab";
import type { SkillProvenanceV1 } from "../shared/slash-commands";
import { CHAT_VOICE_INPUT_LABEL, type ChatInputSourceV1 } from "../shared/chat-input-source";
import { GrabbedElementChips } from "./grabbed-element-chip";
import { extractLeadingTextQuotes } from "../lib/text-quote-parse";
import { subscribeDocumentSelectionChange } from "../lib/selection-change-hub";

const LazyQuoteChips = React.lazy(() =>
  import("./quote-chip").then((m) => ({ default: m.QuoteChips })),
);
import { MessageAttachments } from "./message-attachments";
import { describeRichLink, MAX_RICH_LINKS_PER_MESSAGE, tokenizeWebLinks } from "../lib/rich-link";
import { RichLink, RichLinkBudget } from "./rich-link";
import { cn } from "../lib/ui-utils";
import {
  USER_MESSAGE_FOLD_LINES,
  userMessageFolds,
  userMessageMayFold,
} from "../lib/user-message-fold";

export interface MessageBubbleProps {
  imageScope?: string;
  role: ChatMessage["role"];
  content: string;
  attachments?: Attachment[];
  grabbedElements?: readonly GrabbedElementContextV1[];
  skill?: SkillProvenanceV1;
  /** Aiden Live sent this user message for the person: show "By voice" under it. */
  inputSource?: ChatInputSourceV1;
  /** The chat that started this one sent it: "From “Release prep”" under it. */
  fromLeadChat?: string;
  /** Render the assistant reply through the stable streaming reveal path. */
  streaming?: boolean;
  streamComplete?: boolean;
  replayedTextLength?: number;
  /** A later step has closed this text: it can no longer grow, though the turn runs on. */
  textClosed?: boolean;
  onStreamHandoffComplete?: () => void;
  /** Split assistant prose renders one whole-response copy action on its tail. */
  showCopy?: boolean;
  copyText?: string;
  /** Read-aloud action for the latest eligible whole response. */
  readAloud?: ReadAloudActionProps;
  /** Settled turn facts rendered at the trailing edge of the action row. */
  footer?: React.ReactNode;
  /** Fork from a settled reply, or edit a sent prompt in a fork. */
  fork?: MessageForkAction;
}

/** Isolate untrusted model-formatting failures to the individual message. */
export const SafeMessageBubble = React.memo(function SafeMessageBubble(props: MessageBubbleProps) {
  return (
    <ErrorBoundary
      fallback={<UnrenderableMessage content={props.content} />}
      resetKey={props.content}
    >
      <MessageBubble {...props} />
    </ErrorBoundary>
  );
});

export const MessageBubble = React.memo(function MessageBubble({
  imageScope,
  role,
  content,
  attachments,
  grabbedElements,
  skill,
  inputSource,
  fromLeadChat,
  streaming,
  streamComplete,
  replayedTextLength,
  textClosed,
  onStreamHandoffComplete,
  showCopy = true,
  copyText,
  readAloud,
  footer,
  fork,
}: MessageBubbleProps) {
  // A reply first drawn while streaming keeps that one Markdown tree after it
  // settles, so its blocks, code, and links stay the same elements.
  const [revealed, setRevealed] = React.useState(Boolean(streaming));
  if (streaming && !revealed) setRevealed(true);

  if (role === "user") {
    const { quotes, body } = extractLeadingTextQuotes(content);
    return (
      <RichLinkBudget limit={MAX_RICH_LINKS_PER_MESSAGE}>
        <div className="flex justify-end">
          <div className="group flex min-w-0 max-w-[80%] flex-col items-end gap-2">
            {skill ? (
              <div
                className="flex max-w-full items-center gap-1.5 rounded-menu bg-status-accent-surface px-2 py-1 text-small text-secondary"
                aria-label={`${skill.name}, ${skill.source} skill`}
              >
                <AidenIcon aria-hidden="true" className="size-3.5 shrink-0 text-accent-text" />
                <span className="truncate font-medium text-primary">{skill.name}</span>
                <span className="text-mini capitalize text-tertiary">{skill.source}</span>
              </div>
            ) : null}
            {quotes.length > 0 ? (
              <React.Suspense fallback={null}>
                <LazyQuoteChips quotes={quotes} mode="transcript" />
              </React.Suspense>
            ) : null}
            {grabbedElements && grabbedElements.length > 0 ? (
              <GrabbedElementChips
                elements={grabbedElements}
                attachments={attachments}
                mode="transcript"
              />
            ) : null}
            {attachments && attachments.length > 0 ? (
              <MessageAttachments attachments={attachments} role="user" />
            ) : null}
            {body ? <UserMessageBody content={body} showCopy={showCopy} /> : null}
            {inputSource === "voice" ? <VoiceInputLabel /> : null}
            {fromLeadChat ? <LeadChatLabel label={fromLeadChat} /> : null}
            {fork ? (
              <div className="flex items-center gap-0.5">
                <ForkMessageButton
                  action={fork}
                  kind="edit"
                  className="opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100 focus-visible:opacity-100"
                />
              </div>
            ) : null}
          </div>
        </div>
      </RichLinkBudget>
    );
  }

  return (
    <RichLinkBudget limit={MAX_RICH_LINKS_PER_MESSAGE}>
      <div className="group/reply flex w-full">
        <div className="flex min-w-0 flex-1 flex-col gap-2">
          {attachments && attachments.length > 0 ? (
            <MessageAttachments attachments={attachments} role="assistant" />
          ) : null}
          {revealed ? (
            <StreamingMarkdownReveal
              imageScope={imageScope}
              content={content}
              replayedTextLength={replayedTextLength}
              // Text that settled or whose turn ended shows in full in the same
              // tree; text a tool step closed still joins at the next release.
              complete={streaming ? Boolean(streamComplete) : true}
              closed={Boolean(streaming && textClosed)}
              onHandoffComplete={streamComplete ? onStreamHandoffComplete : undefined}
              richLinks
            />
          ) : (
            <Markdown content={content} richLinks imageScope={imageScope} />
          )}
          {content && showCopy ? (
            <MessageActions
              copyText={copyText ?? content}
              readAloud={readAloud}
              hidden={Boolean(streaming && !streamComplete)}
              footer={footer}
              fork={streaming ? undefined : fork}
            />
          ) : null}
        </div>
      </div>
    </RichLinkBudget>
  );
});

/** A small, quiet mark under a message the chat that started this one sent. */
function LeadChatLabel({ label }: { label: string }) {
  return (
    <div
      data-message-from-lead-chat
      className="-mt-1 flex min-w-0 max-w-full items-center gap-1 px-1 text-mini text-tertiary"
    >
      <MessagesSquare aria-hidden="true" className="size-3 shrink-0" />
      <span className="min-w-0 truncate">{label}</span>
    </div>
  );
}

/** A small, quiet mark under a message Aiden Live sent for the person. */
function VoiceInputLabel() {
  return (
    <div
      data-message-input-source="voice"
      className="-mt-1 flex items-center gap-1 px-1 text-mini text-tertiary"
    >
      <Mic aria-hidden="true" className="size-3 shrink-0" />
      <span>{CHAT_VOICE_INPUT_LABEL}</span>
    </div>
  );
}

const userBodyResizeCallbacks = new WeakMap<Element, () => void>();
let sharedUserBodyResizeObserver: ResizeObserver | null = null;
let sharedResizeObserverCtor: typeof ResizeObserver | null = null;

function observeUserBodyResize(body: HTMLElement, onResize: () => void): () => void {
  if (typeof ResizeObserver === "undefined") return () => {};
  if (!sharedUserBodyResizeObserver || sharedResizeObserverCtor !== ResizeObserver) {
    sharedUserBodyResizeObserver?.disconnect();
    sharedResizeObserverCtor = ResizeObserver;
    sharedUserBodyResizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        userBodyResizeCallbacks.get(entry.target)?.();
      }
    });
  }
  userBodyResizeCallbacks.set(body, onResize);
  sharedUserBodyResizeObserver.observe(body);
  return () => {
    userBodyResizeCallbacks.delete(body);
    sharedUserBodyResizeObserver?.unobserve(body);
  };
}

const USER_LINE_HEIGHT_CACHE_LIMIT = 64;
const userBodyLineHeightCache = new Map<string, number>();
let cachedComputedStyleFn: typeof getComputedStyle | null = null;

function userMessageFontKey(): string {
  if (typeof document === "undefined") return "";
  const root = document.documentElement;
  const rootStyle = root.style;
  const bodyStyle = document.body?.style;
  return [
    rootStyle.getPropertyValue("--ui-font-size"),
    rootStyle.getPropertyValue("--font-ui-family"),
    rootStyle.fontSize,
    rootStyle.fontFamily,
    root.dataset.theme ?? "",
    root.className,
    bodyStyle?.fontSize ?? "",
    bodyStyle?.fontFamily ?? "",
  ].join("\0");
}

function measureUserBodyLineHeight(body: HTMLElement): number {
  if (typeof getComputedStyle === "undefined") return Number.NaN;
  if (cachedComputedStyleFn !== getComputedStyle) {
    userBodyLineHeightCache.clear();
    cachedComputedStyleFn = getComputedStyle;
  }
  const key = userMessageFontKey();
  if (userBodyLineHeightCache.has(key)) {
    return userBodyLineHeightCache.get(key)!;
  }
  const measured = Number.parseFloat(getComputedStyle(body).lineHeight);
  if (userBodyLineHeightCache.size >= USER_LINE_HEIGHT_CACHE_LIMIT) {
    userBodyLineHeightCache.clear();
  }
  userBodyLineHeightCache.set(key, measured);
  return measured;
}

const foldedUserBodies = new Map<HTMLElement, () => void>();
let unsubscribeFoldSelection: (() => void) | null = null;

function findFoldedBody(node: Node | null): HTMLElement | null {
  for (let current: Node | null = node; current; current = current.parentNode) {
    if (foldedUserBodies.has(current as HTMLElement)) return current as HTMLElement;
  }
  return null;
}

function handleSharedFoldSelectionChange(): void {
  if (foldedUserBodies.size === 0 || typeof document === "undefined") return;
  const selection = document.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount === 0) return;
  const anchorMatch = findFoldedBody(selection.anchorNode);
  if (anchorMatch) foldedUserBodies.get(anchorMatch)?.();
  const focusMatch = findFoldedBody(selection.focusNode);
  if (focusMatch && focusMatch !== anchorMatch) foldedUserBodies.get(focusMatch)?.();
}

function observeFoldedUserBody(body: HTMLElement, reveal: () => void): () => void {
  if (typeof document === "undefined") return () => {};
  foldedUserBodies.set(body, reveal);
  if (!unsubscribeFoldSelection) {
    unsubscribeFoldSelection = subscribeDocumentSelectionChange(handleSharedFoldSelectionChange);
  }
  return () => {
    foldedUserBodies.delete(body);
    if (foldedUserBodies.size === 0 && unsubscribeFoldSelection) {
      unsubscribeFoldSelection();
      unsubscribeFoldSelection = null;
    }
  };
}

/**
 * The sent prompt's bubble. A long prompt folds to a few lines with a chevron
 * that shows the rest, and hovering the bubble offers a copy of the full text
 * at its top-right corner. Folding never hides text from selection, Find, or
 * assistive technology: the whole prompt stays in the DOM.
 */
function UserMessageBody({ content, showCopy }: { content: string; showCopy: boolean }) {
  const bodyId = React.useId();
  const bubbleRef = React.useRef<HTMLDivElement>(null);
  const bodyRef = React.useRef<HTMLDivElement>(null);
  const [foldable, setFoldable] = React.useState(() => userMessageMayFold(content));
  const [expanded, setExpanded] = React.useState(false);
  const restoreAfterCollapseRef = React.useRef(false);
  const revealSelectionRef = React.useRef(false);
  const folded = foldable && !expanded;

  // Measure the wrapped height once the row lays out, and again whenever its
  // width changes. A row whose layout the transcript defers reports nothing
  // until it nears the viewport, so the first-paint guess holds until then.
  React.useEffect(() => {
    const body = bodyRef.current;
    if (!body) return;
    return observeUserBodyResize(body, () => {
      const lineHeight = measureUserBodyLineHeight(body);
      setFoldable(userMessageFolds(body.scrollHeight, lineHeight));
    });
  }, [content]);

  // Find selects its match without focusing anything, so a match (or any
  // selection) inside a folded body opens it; otherwise the match stays clipped.
  React.useEffect(() => {
    const body = bodyRef.current;
    if (!folded || !body) return;
    return observeFoldedUserBody(body, () => {
      revealSelectionRef.current = true;
      setExpanded(true);
    });
  }, [folded]);

  // Find scrolled while the match was still clipped, so once the body has
  // opened (after its height eases), bring the selected match itself into view.
  React.useEffect(() => {
    const body = bodyRef.current;
    if (!expanded || !body || !revealSelectionRef.current) return;
    revealSelectionRef.current = false;
    let done = false;
    const show = () => {
      if (done) return;
      done = true;
      const selection = document.getSelection();
      if (!selection || selection.rangeCount === 0 || !body.contains(selection.anchorNode)) return;
      const scroller = body.closest<HTMLElement>("[data-scroll-top]");
      const match = selection.getRangeAt(0).getBoundingClientRect();
      if (!scroller) return;
      const view = scroller.getBoundingClientRect();
      if (match.top >= view.top && match.bottom <= view.bottom) return;
      scroller.scrollTop += match.top - view.top - (view.height - match.height) / 2;
    };
    body.addEventListener("transitionend", show, { once: true });
    // Reduce Motion (or no transition) ends without an event worth waiting for.
    const timer = setTimeout(show, USER_MESSAGE_FOLD_REVEAL_MS);
    return () => {
      done = true;
      body.removeEventListener("transitionend", show);
      clearTimeout(timer);
    };
  }, [expanded]);

  // Collapsing a prompt read from below its top would leave the reader where
  // its hidden tail used to be, so bring its top back into view.
  React.useLayoutEffect(() => {
    if (expanded || !restoreAfterCollapseRef.current) return;
    restoreAfterCollapseRef.current = false;
    bubbleRef.current?.scrollIntoView({ block: "start", behavior: "auto" });
  }, [expanded]);

  const toggle = () => {
    if (expanded) {
      const bubble = bubbleRef.current;
      const scroller = bubble?.closest("[data-scroll-top]");
      restoreAfterCollapseRef.current = Boolean(
        bubble &&
        scroller &&
        bubble.getBoundingClientRect().top < scroller.getBoundingClientRect().top,
      );
    }
    setExpanded((open) => !open);
  };

  return (
    <div
      ref={bubbleRef}
      data-user-message-bubble
      className="user-message-bubble group/bubble relative max-w-full select-text rounded-dialog bg-control px-4 py-2.5"
    >
      <div
        ref={bodyRef}
        id={bodyId}
        // The fold measures in this element's own line height (`lh`).
        className="user-message-fold text-regular"
        data-foldable={foldable ? "true" : undefined}
        data-folded={folded ? "true" : undefined}
        style={{ "--user-message-fold-lines": USER_MESSAGE_FOLD_LINES } as React.CSSProperties}
        // Tabbing to a link in the hidden tail shows the whole prompt.
        onFocus={folded ? () => setExpanded(true) : undefined}
      >
        <UserMessageContent content={content} />
      </div>
      {foldable ? (
        <div className="-mr-2 -mb-1.5 flex justify-end">
          <Button
            variant="transparent"
            size="small"
            iconOnly
            aria-expanded={expanded}
            aria-controls={bodyId}
            aria-label={expanded ? "Show less" : "Show full message"}
            title={expanded ? "Show less" : "Show full message"}
            data-user-message-fold-toggle
            className="size-6 text-tertiary hover:text-secondary"
            onClick={toggle}
          >
            <ChevronDown
              aria-hidden="true"
              className={cn(
                "size-3.5 transition-transform duration-(--motion-duration) ease-standard",
                expanded && "rotate-180",
              )}
            />
          </Button>
        </div>
      ) : null}
      {showCopy ? (
        <CopyButton
          text={content}
          label="Copy message"
          className="absolute right-1.5 top-1.5 bg-popover/95 text-secondary opacity-0 shadow-popover transition-opacity group-hover/bubble:opacity-100 group-focus-within/bubble:opacity-100 focus-visible:opacity-100"
        />
      ) : null}
    </div>
  );
}

// Just past the fold's height transition (`--motion-duration`, 200ms).
const USER_MESSAGE_FOLD_REVEAL_MS = 260;

const UserMessageContent = React.memo(function UserMessageContent({
  content,
}: {
  content: string;
}) {
  const segments = React.useMemo(() => tokenizeWebLinks(content), [content]);
  let richLinkCount = 0;
  return (
    // `anywhere`, not `break-word`: only it lets an unbroken token (a key, hash,
    // or URL) shrink the bubble's min-content width, so a right-aligned bubble
    // wraps inside its column instead of spilling left under the sidebar.
    <Text className="whitespace-pre-wrap [overflow-wrap:anywhere]">
      {segments.map((segment) => {
        if (segment.kind === "text") return segment.text;
        const descriptor = describeRichLink(segment.href);
        const canRenderRichLink = Boolean(descriptor && richLinkCount < MAX_RICH_LINKS_PER_MESSAGE);
        if (canRenderRichLink) richLinkCount += 1;
        const key = `${segment.start}:${segment.end}`;
        if (descriptor && canRenderRichLink) {
          return (
            <RichLink
              key={key}
              href={segment.href}
              descriptor={descriptor}
              className="text-accent-text underline underline-offset-2"
            >
              {segment.text}
            </RichLink>
          );
        }
        return (
          <a
            key={key}
            href={segment.href}
            className="rounded-xs text-accent-text underline underline-offset-2"
          >
            {segment.text}
          </a>
        );
      })}
    </Text>
  );
});

// Markdown, KaTeX, and highlighting all run over untrusted model output. If one
// message throws, keep the rest of the transcript alive and show its raw text.
function UnrenderableMessage({ content }: { content: string }) {
  return (
    <Callout color="red">
      <Text variant="small-strong" color="red">
        This message could not be formatted
      </Text>
      <Text
        variant="small"
        color="secondary"
        className="mt-0.5 block select-text whitespace-pre-wrap"
      >
        {content}
      </Text>
    </Callout>
  );
}
