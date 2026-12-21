export const CANONICAL_DMG_URL =
  "https://github.com/sambitcreate/aiden-agent/releases/latest/download/Aiden-Agent-Beta-arm64.dmg";

const DOWNLOAD_PATHS = new Set(["/", "/Aiden-Agent-Beta.dmg", "/Aiden-Agent-Beta-arm64.dmg"]);

const RESPONSE_HEADERS = Object.freeze({
  "Cache-Control": "no-store",
  "X-Content-Type-Options": "nosniff",
});

export function handleDownloadRedirect(request) {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return new Response("Method Not Allowed", {
      status: 405,
      headers: {
        ...RESPONSE_HEADERS,
        Allow: "GET, HEAD",
      },
    });
  }

  const url = new URL(request.url);
  if (!DOWNLOAD_PATHS.has(url.pathname)) {
    return new Response("Not Found", {
      status: 404,
      headers: RESPONSE_HEADERS,
    });
  }

  return new Response(null, {
    status: 307,
    headers: {
      ...RESPONSE_HEADERS,
      Location: CANONICAL_DMG_URL,
    },
  });
}

export default {
  fetch: handleDownloadRedirect,
};
