import { describe, expect, it } from "vitest";
import llmsTxt from "../public/llms.txt?raw";
import pricingMd from "../public/pricing.md?raw";
import sitemapXml from "../public/sitemap.xml?raw";
import { LINKS, screenshots, SITE_UPDATED } from "./content";

describe("release downloads", () => {
  it("uses the stable latest-release DMG alias", () => {
    expect(LINKS.agentBetaDownload).toBe(
      "https://github.com/sambitcreate/aiden-agent/releases/latest/download/Aiden-Agent-Beta-arm64.dmg",
    );
  });
});

describe("published site files", () => {
  it("keeps every freshness date on SITE_UPDATED", () => {
    expect(llmsTxt).toContain(`Last updated: ${SITE_UPDATED}`);
    expect(pricingMd).toContain(`Last updated: ${SITE_UPDATED}`);

    const lastmods = [...sitemapXml.matchAll(/<lastmod>(.+?)<\/lastmod>/g)].map(
      (match) => match[1],
    );
    expect(lastmods.length).toBeGreaterThan(0);
    expect(new Set(lastmods)).toEqual(new Set([SITE_UPDATED]));
  });

  it("has a file for every screenshot", () => {
    const files = Object.keys(import.meta.glob("../public/assets/screens/*"));
    const published = files.map((file) => file.replace("../public", ""));

    for (const shot of Object.values(screenshots)) {
      expect(published).toContain(shot.src);
    }
  });
});
