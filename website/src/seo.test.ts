import { describe, expect, it } from "vitest";
import { routePaths, SITE_UPDATED } from "./content";
import { buildJsonLd, routeMeta, type RoutePath } from "./seo";

type JsonLdNode = Record<string, unknown>;

function graphFor(path: RoutePath) {
  return buildJsonLd(path)["@graph"] as JsonLdNode[];
}

function findNode(graph: JsonLdNode[], type: string) {
  return graph.find((node) => node["@type"] === type);
}

describe("SEO metadata", () => {
  it("keeps route titles search-friendly", () => {
    for (const path of routePaths) {
      expect(routeMeta[path].title.length).toBeLessThanOrEqual(60);
    }
  });

  it("offers the beta download without claiming an unpublished price", () => {
    const software = findNode(graphFor("/"), "SoftwareApplication");
    const offer = software?.offers as JsonLdNode | undefined;

    expect(offer?.availability).toBe("https://schema.org/InStock");
    expect(offer?.price).toBeUndefined();
    expect(offer?.priceCurrency).toBeUndefined();
  });

  it("includes organization trust signals and subpage breadcrumbs", () => {
    const homeGraph = graphFor("/");
    const organization = findNode(homeGraph, "Organization");

    expect(organization?.logo).toMatchObject({
      "@type": "ImageObject",
      url: "https://chatwithaiden.com/assets/aiden-app-icon-512.png",
    });
    expect(organization?.sameAs).toContain("https://github.com/sambitcreate/aiden-agent");

    const providerGraph = graphFor("/providers");
    expect(findNode(providerGraph, "BreadcrumbList")).toBeTruthy();
    expect(findNode(providerGraph, "TechArticle")).toMatchObject({
      author: { "@id": "https://chatwithaiden.com/#organization" },
      publisher: { "@id": "https://chatwithaiden.com/#organization" },
      dateModified: SITE_UPDATED,
    });
  });
});
