/** Host-owned Generative UI artifact limits and iframe containment constants. */

export const MAX_HTML_ARTIFACT_BYTES = 512 * 1024;
export const MAX_HTML_ARTIFACT_TITLE_CHARS = 120;
export const MAX_HTML_ARTIFACTS_PER_RESPONSE = 4;
export const MAX_HTML_ARTIFACTS_PER_CHAT = 40;
export const MAX_HTML_ARTIFACT_BYTES_PER_CHAT = 8 * 1024 * 1024;
export const HTML_ARTIFACT_MIME_TYPE = "text/html" as const;

/** The agent tool that renders an inline HTML visualization. */
export const RENDER_ARTIFACT_TOOL_NAME = "render_artifact" as const;
/** The agent tool that draws a visual from Aiden's native component catalog. */
export const RENDER_UI_TOOL_NAME = "render_ui" as const;
/** The agent tool that returns a picture and the measured height of a visual drawn in this reply. */
export const PREVIEW_VISUAL_TOOL_NAME = "preview_visual" as const;
/**
 * Every inline-visual tool a chat declares together (the guide aside): the two
 * drawing tools and the self-check. They are declared and gated as one set.
 */
export const INLINE_VISUAL_TOOL_NAMES = [
  RENDER_UI_TOOL_NAME,
  RENDER_ARTIFACT_TOOL_NAME,
  PREVIEW_VISUAL_TOOL_NAME,
] as const;
/** The agent tool that returns the visual-design guide, read before a first visual. */
export const VISUALIZE_GUIDE_TOOL_NAME = "visualize_guide" as const;
/**
 * The inline-visual tools and their guide: what a visual turn preloads and what
 * the ACP tool bridge offers ahead of its tool cap.
 */
export const VISUAL_TOOL_NAMES_WITH_GUIDE: readonly string[] = [
  ...INLINE_VISUAL_TOOL_NAMES,
  VISUALIZE_GUIDE_TOOL_NAME,
];
export const GENERATIVE_UI_ESCAPE_MESSAGE = "aiden:generative-ui:escape" as const;

/** Unique-origin guest: scripts allowed, no parent origin, no forms/popups/downloads. */
export const GENERATIVE_UI_IFRAME_SANDBOX = "allow-scripts" as const;

/**
 * Guest document CSP. Network, frames, and forms are denied. Host libraries may
 * load only from the `aiden-genui:` protocol registered by main.
 */
export const GENERATIVE_UI_GUEST_CSP =
  "default-src 'none'; script-src 'unsafe-inline' aiden-genui://chart.js aiden-genui://plotly.js aiden-genui://katex.js; style-src 'unsafe-inline' aiden-genui://katex.css aiden-genui://aiden-ui.css; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:; webrtc 'block'";

/** Main recompiles a streaming draft at most this often per tool call. */
export const GENERATIVE_UI_DRAFT_THROTTLE_MS = 250;

/**
 * Draft guests render partial model HTML while it streams. Only the host
 * bridge (by nonce) and host libraries may run; model scripts wait for the
 * final artifact.
 */
export function generativeUiDraftCsp(nonce: string): string {
  return GENERATIVE_UI_GUEST_CSP.replace(
    "script-src 'unsafe-inline'",
    `script-src 'nonce-${nonce}'`,
  );
}

/** The sandboxed export guest has inlined libraries, so the custom protocol is not needed. */
export const GENERATIVE_UI_EXPORT_CSP =
  "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:; webrtc 'block'";

/**
 * The export host permits only its inline styles and its own srcdoc child. The
 * child inherits these network restrictions while its iframe sandbox blocks
 * top-level navigation, popups, forms, downloads, and same-origin access.
 */
export const GENERATIVE_UI_EXPORT_HOST_CSP =
  "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'; worker-src 'none'; media-src data:; webrtc 'block'";

/** Parent may embed aiden-genui preview documents, not arbitrary https frames. */
export const GENERATIVE_UI_PARENT_FRAME_SRC = "'self' aiden-genui:" as const;

export const GENERATIVE_UI_PROTOCOL_SCHEME = "aiden-genui" as const;
export const GENERATIVE_UI_PREVIEW_HOST = "preview" as const;

/** Third-party libraries vendored as files under resources/generative-ui. */
export const GENERATIVE_UI_VENDORED_LIBS = [
  "chart.js",
  "plotly.js",
  "katex.js",
  "katex.css",
] as const;
/** Aiden's generated component stylesheet, served from memory by main. */
export const GENERATIVE_UI_KIT_LIB = "aiden-ui.css" as const;
export const GENERATIVE_UI_HOST_LIBS = [
  ...GENERATIVE_UI_VENDORED_LIBS,
  GENERATIVE_UI_KIT_LIB,
] as const;

export const GENERATIVE_UI_UNSUPPORTED_DEVICE_COPY =
  "Can't view on this device. View in Aiden Agent." as const;

export function isHtmlArtifactTitle(value: unknown): value is string {
  if (
    typeof value !== "string" ||
    value.length === 0 ||
    value.length > MAX_HTML_ARTIFACT_TITLE_CHARS
  ) {
    return false;
  }
  if (value.trim() !== value) return false;
  for (let index = 0; index < value.length; index += 1) {
    const code = value.charCodeAt(index);
    if (code <= 0x1f || code === 0x7f) return false;
  }
  return true;
}

export function isHtmlArtifactMediaId(value: unknown): value is string {
  if (typeof value !== "string" || value.length === 0 || value.length > 256) return false;
  return /^[A-Za-z0-9._:-]+$/u.test(value);
}

export function generativeUiHostLibraryNameFromUrl(
  urlString: string,
): (typeof GENERATIVE_UI_HOST_LIBS)[number] | undefined {
  let url: URL;
  try {
    url = new URL(urlString);
  } catch {
    return undefined;
  }
  if (url.protocol !== `${GENERATIVE_UI_PROTOCOL_SCHEME}:`) return undefined;
  if (url.pathname !== "" && url.pathname !== "/") return undefined;
  if (url.search !== "" || url.hash !== "") return undefined;
  let name: string;
  try {
    name = decodeURIComponent(url.hostname || url.pathname.replace(/^\//u, ""));
  } catch {
    return undefined;
  }
  return GENERATIVE_UI_HOST_LIBS.find((item) => item === name);
}

const PREVIEW_TOKEN = /^[A-Fa-f0-9]{64}$/u;

export function generativeUiPreviewTokenFromUrl(urlString: string): string | undefined {
  let url: URL;
  try {
    url = new URL(urlString);
  } catch {
    return undefined;
  }
  if (url.protocol !== `${GENERATIVE_UI_PROTOCOL_SCHEME}:`) return undefined;
  if (url.hostname !== GENERATIVE_UI_PREVIEW_HOST) return undefined;
  if (url.search !== "" || url.hash !== "") return undefined;
  const token = url.pathname.replace(/^\//u, "");
  if (token.includes("/")) return undefined;
  return PREVIEW_TOKEN.test(token) ? token.toLowerCase() : undefined;
}
