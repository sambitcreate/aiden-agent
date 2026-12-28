import { describe, expect, it } from "vitest";
import { hashTargetId, normalizeRoutePath, routePathFromUrlPathname } from "./routing";

describe("routing helpers", () => {
  it("normalizes prerendered .html routes to their clean route path", () => {
    expect(routePathFromUrlPathname("/deep-research.html")).toBe("/deep-research");
    expect(routePathFromUrlPathname("/providers.html")).toBe("/providers");
    expect(normalizeRoutePath("/ollama-mac-client.html")).toBe("/ollama-mac-client");
  });

  it("rejects unknown routes", () => {
    expect(routePathFromUrlPathname("/not-real.html")).toBeNull();
    expect(normalizeRoutePath("/not-real.html")).toBe("/");
  });

  it("decodes valid hashes and ignores malformed hashes", () => {
    expect(hashTargetId("#workflows")).toBe("workflows");
    expect(hashTargetId("#Deep%20Research")).toBe("Deep Research");
    expect(hashTargetId("#%")).toBe("");
  });
});
