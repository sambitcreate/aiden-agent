import { inspectFrameworkElement, type FrameworkInspectionResult } from "./inspect-frameworks.js";
import {
  findReactComponentBoundaryElement,
  inspectReactElement,
  type ReactInspectionResult,
} from "./inspect-react.js";

/**
 * Grab runs in an isolated world, where the page's scripts can't reach its
 * state or forge its calls. Framework internals (React fibers, Vue instances,
 * Angular's `ng`) are JavaScript properties only the page's own world can see,
 * so a small inspector runs there and answers over DOM events.
 *
 * Everything the inspector says is page-controlled, just as it was when the
 * whole runtime shared the page's world: the page can hear the requests and
 * answer them itself. It can change component names, props or the ArrowUp
 * target, never when a grab happens or what main makes of the payload.
 *
 * Requests are dispatched on the element itself when it belongs to the top
 * document (bubbling and composed, so open shadow trees keep their exact
 * target), and on the top document carrying the element as `relatedTarget`
 * when it lives in a same-origin frame's document. Answers come back
 * synchronously, during the request's own dispatch.
 */

export interface FrameworkInspection {
  react: ReactInspectionResult | null;
  fw: FrameworkInspectionResult | null;
}

type Op = "label" | "inspect" | "inspect-sensitive" | "boundary";
const OPS: readonly Op[] = ["label", "inspect", "inspect-sensitive", "boundary"];
const MAX_ANSWER_CHARS = 64 * 1024;

const replyEvent = (channel: string) => `${channel}:reply`;
const disposeEvent = (channel: string) => `${channel}:dispose`;

function requestTarget(event: Event): Element | null {
  const related = (event as MouseEvent).relatedTarget;
  if (related && (related as Node).nodeType === 1) return related as Element;
  const first = typeof event.composedPath === "function" ? event.composedPath()[0] : event.target;
  return first && (first as Node).nodeType === 1 ? (first as Element) : null;
}

/** Runs in the page's world. Answers until the isolated side disposes the channel. */
export function installFrameworkInspector(channel: string): void {
  const root = window;
  const answer = (detail: string | null, element?: Element | null) => {
    const reply = element
      ? new MouseEvent(replyEvent(channel), { relatedTarget: element })
      : new CustomEvent(replyEvent(channel), { detail });
    document.dispatchEvent(reply);
  };
  const handlers = OPS.map((op) => {
    const handler = (event: Event) => {
      event.stopImmediatePropagation();
      const element = requestTarget(event);
      if (!element) return;
      try {
        if (op === "boundary") {
          const boundary = findReactComponentBoundaryElement(element);
          if (boundary) answer(null, boundary);
          return;
        }
        const react = inspectReactElement(element, op === "inspect-sensitive");
        const fw = react ? null : inspectFrameworkElement(element);
        if (op === "label") {
          answer(JSON.stringify(react?.componentName ?? fw?.componentName ?? null));
          return;
        }
        answer(JSON.stringify({ react, fw }));
      } catch {
        // No answer: the isolated side falls back to the DOM.
      }
    };
    return [`${channel}:${op}`, handler] as const;
  });
  for (const [name, handler] of handlers) root.addEventListener(name, handler, true);
  const dispose = () => {
    for (const [name, handler] of handlers) root.removeEventListener(name, handler, true);
    document.removeEventListener(disposeEvent(channel), dispose, true);
  };
  document.addEventListener(disposeEvent(channel), dispose, true);
}

/** Runs in the isolated world and asks the page's world about one element at a time. */
export class FrameworkBridge {
  private awaiting = false;
  private detail: unknown;
  private element: Element | null = null;
  private readonly onReply = (event: Event) => {
    event.stopImmediatePropagation();
    // An answer outside a request's own dispatch is never one we asked for.
    if (!this.awaiting) return;
    const related = (event as MouseEvent).relatedTarget;
    if (related && (related as Node).nodeType === 1) {
      this.element = related as Element;
      return;
    }
    const detail = (event as CustomEvent).detail;
    if (typeof detail === "string") this.detail = detail;
  };

  constructor(private readonly channel: string | undefined) {
    if (channel) document.addEventListener(replyEvent(channel), this.onReply, true);
  }

  private ask(op: Op, element: Element): { detail: unknown; element: Element | null } {
    this.detail = undefined;
    this.element = null;
    if (!this.channel) return { detail: undefined, element: null };
    const sameDocument = element.ownerDocument === document;
    const request = new MouseEvent(`${this.channel}:${op}`, {
      bubbles: sameDocument,
      composed: sameDocument,
      ...(sameDocument ? {} : { relatedTarget: element }),
    });
    this.awaiting = true;
    try {
      (sameDocument ? element : document).dispatchEvent(request);
    } catch {
      // The page's listeners threw; treat it as no answer.
    } finally {
      this.awaiting = false;
    }
    const answer = { detail: this.detail, element: this.element };
    this.detail = undefined;
    this.element = null;
    return answer;
  }

  private parsed(op: Op, element: Element): unknown {
    const { detail } = this.ask(op, element);
    if (typeof detail !== "string" || detail.length > MAX_ANSWER_CHARS) return undefined;
    try {
      return JSON.parse(detail) as unknown;
    } catch {
      return undefined;
    }
  }

  componentName(element: Element): string | null {
    const name = this.parsed("label", element);
    return typeof name === "string" && name ? name : null;
  }

  inspect(element: Element, sensitiveTarget: boolean): FrameworkInspection {
    const value = this.parsed(sensitiveTarget ? "inspect-sensitive" : "inspect", element);
    if (!value || typeof value !== "object") return { react: null, fw: null };
    const { react, fw } = value as { react?: unknown; fw?: unknown };
    // Shapes are checked again, field by field, by main's grab sanitizer.
    return {
      react: react && typeof react === "object" ? (react as ReactInspectionResult) : null,
      fw: !react && fw && typeof fw === "object" ? (fw as FrameworkInspectionResult) : null,
    };
  }

  boundary(element: Element): Element | null {
    const found = this.ask("boundary", element).element;
    return found && found !== element && found.isConnected ? found : null;
  }

  dispose(): void {
    if (!this.channel) return;
    document.removeEventListener(replyEvent(this.channel), this.onReply, true);
    try {
      document.dispatchEvent(new CustomEvent(disposeEvent(this.channel)));
    } catch {
      // Best effort.
    }
  }
}
