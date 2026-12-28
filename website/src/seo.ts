import {
  faqItems,
  LINKS,
  providerGroups,
  routePaths,
  SITE_UPDATED,
  subpages,
  type SubpagePath,
} from "./content";

const SITE_URL = "https://chatwithaiden.com";
const SOCIAL_IMAGE = `${SITE_URL}/assets/aiden-screenshot.jpg`;
const APP_ICON_IMAGE = `${SITE_URL}/assets/aiden-app-icon-512.png`;
const GITHUB_URL = LINKS.github;

const siteFacts = {
  name: "Aiden",
  url: SITE_URL,
  socialImage: SOCIAL_IMAGE,
  description:
    "Aiden is a private AI workspace for Mac and Linux: chat with the models you choose, let an agent work in folders you pick, and run Bots with routines.",
  providers: providerGroups,
  updated: SITE_UPDATED,
} as const;

export type RoutePath = (typeof routePaths)[number];

export type RouteMeta = {
  path: RoutePath;
  title: string;
  description: string;
};

const subpageMeta = Object.fromEntries(
  Object.entries(subpages).map(([path, page]) => [
    path,
    {
      path,
      title: `${page.seoTitle} | Aiden`,
      description: page.seoDescription,
    },
  ]),
) as Record<SubpagePath, RouteMeta>;

export const routeMeta: Record<RoutePath, RouteMeta> = {
  "/": {
    path: "/",
    title: "Aiden - Private AI agent workspace for Mac and Linux",
    description:
      "Aiden is a private AI workspace for Mac and Linux. Chat, code in your folders, and run Bots with OpenAI, Claude, Gemini, OpenRouter, or local models.",
  },
  "/privacy": {
    path: "/privacy",
    title: "Aiden Privacy Policy",
    description:
      "Read Aiden privacy details for local chats, provider keys, encrypted key storage, anonymous app analytics you can turn off, third-party AI providers, and cookie-free website analytics.",
  },
  "/terms": {
    path: "/terms",
    title: "Aiden Terms of Use",
    description:
      "Read Aiden terms for using the Aiden app with your own model providers, API keys, prompts, files, local app data, and AI outputs.",
  },
  "/a-day-with-aiden": {
    path: "/a-day-with-aiden",
    title: "A day with Aiden: interactive tour | Aiden",
    description:
      "Click through a working copy of Aiden: accept a Bot routine, approve a code change, follow a pull request, wait out a usage limit and answer from your phone.",
  },
  ...subpageMeta,
};

export function canonicalUrl(path: RoutePath) {
  return path === "/" ? `${SITE_URL}/` : `${SITE_URL}${path}`;
}

function escapeHtml(str: string): string {
  return str
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

export function metadataForPath(path: string): RouteMeta {
  if ((routePaths as readonly string[]).includes(path)) return routeMeta[path as RoutePath];
  return routeMeta["/"];
}

export function buildJsonLd(path: RoutePath) {
  const website = {
    "@type": "WebSite",
    "@id": `${SITE_URL}/#website`,
    name: "Aiden",
    url: `${SITE_URL}/`,
    description: siteFacts.description,
    publisher: { "@id": `${SITE_URL}/#organization` },
    inLanguage: "en-US",
  };

  const organization = {
    "@type": "Organization",
    "@id": `${SITE_URL}/#organization`,
    name: "Aiden",
    url: `${SITE_URL}/`,
    logo: {
      "@type": "ImageObject",
      url: APP_ICON_IMAGE,
      width: 512,
      height: 512,
    },
    image: APP_ICON_IMAGE,
    sameAs: [GITHUB_URL],
    contactPoint: {
      "@type": "ContactPoint",
      contactType: "support",
      url: GITHUB_URL,
    },
  };

  const software = {
    "@type": "SoftwareApplication",
    "@id": `${SITE_URL}/#software`,
    name: "Aiden",
    applicationCategory: "ProductivityApplication",
    operatingSystem: "macOS (Apple silicon), Linux",
    url: `${SITE_URL}/`,
    image: SOCIAL_IMAGE,
    screenshot: SOCIAL_IMAGE,
    description: siteFacts.description,
    publisher: { "@id": `${SITE_URL}/#organization` },
    creator: { "@id": `${SITE_URL}/#organization` },
    softwareHelp: `${SITE_URL}/privacy`,
    offers: {
      "@type": "Offer",
      availability: "https://schema.org/InStock",
      url: `${SITE_URL}/#download`,
      description:
        "Aiden is a beta download for Apple silicon Macs and Linux. Final pricing has not been announced.",
    },
    featureList: [
      "Coding agent that works inside folders you choose, with access levels",
      "Changes, Files, Terminal, and Browser panels beside the chat",
      "Up to four subagents for scouting, planning, reviewing, and implementing",
      "Bots with memory, routines, wake-ups, and their own browser",
      `Supported providers and runtimes include ${providerGroups.join(", ")}`,
      "Sign in with ChatGPT to use an existing ChatGPT subscription",
      "Google Antigravity agent over the Agent Client Protocol (beta)",
      "Spending limits per chat, per Bot, and per routine run",
      "Command K palette and full keyboard control",
      "Headless Aiden server (aiden serve) and Aiden On The Go phone apps (beta)",
      "Local chat history and encrypted provider key storage",
      "No Aiden cloud account required",
    ],
  };

  const webPage = {
    "@type": "WebPage",
    "@id": `${canonicalUrl(path)}#webpage`,
    url: canonicalUrl(path),
    name: routeMeta[path].title,
    description: routeMeta[path].description,
    isPartOf: { "@id": `${SITE_URL}/#website` },
    about: { "@id": `${SITE_URL}/#software` },
    publisher: { "@id": `${SITE_URL}/#organization` },
    primaryImageOfPage: {
      "@type": "ImageObject",
      url: SOCIAL_IMAGE,
      width: 1800,
      height: 1108,
    },
    dateModified: siteFacts.updated,
    inLanguage: "en-US",
  };

  const graph: object[] = [website, organization, software, webPage];

  if (path !== "/") {
    graph.push({
      "@type": "BreadcrumbList",
      "@id": `${canonicalUrl(path)}#breadcrumb`,
      itemListElement: [
        {
          "@type": "ListItem",
          position: 1,
          name: "Aiden",
          item: `${SITE_URL}/`,
        },
        {
          "@type": "ListItem",
          position: 2,
          name: routeMeta[path].title.replace(" | Aiden", ""),
          item: canonicalUrl(path),
        },
      ],
    });
  }

  if (path === "/") {
    graph.push({
      "@type": "FAQPage",
      "@id": `${SITE_URL}/#faq`,
      isPartOf: { "@id": `${SITE_URL}/#webpage` },
      mainEntity: faqItems.map((item) => ({
        "@type": "Question",
        name: item.question,
        acceptedAnswer: {
          "@type": "Answer",
          text: item.answer,
        },
      })),
    });
  }

  if (path in subpages) {
    const page = subpages[path as SubpagePath];
    graph.push({
      "@type": "TechArticle",
      "@id": `${canonicalUrl(path)}#details`,
      headline: page.title,
      description: page.summary,
      about: { "@id": `${SITE_URL}/#software` },
      keywords: page.proof.join(", "),
      isPartOf: { "@id": `${SITE_URL}/#website` },
      mainEntityOfPage: { "@id": `${canonicalUrl(path)}#webpage` },
      author: { "@id": `${SITE_URL}/#organization` },
      publisher: { "@id": `${SITE_URL}/#organization` },
      dateModified: siteFacts.updated,
      inLanguage: "en-US",
    });
  }

  return {
    "@context": "https://schema.org",
    "@graph": graph,
  };
}

export function renderHead(path: RoutePath) {
  const meta = routeMeta[path];
  const canonical = escapeHtml(canonicalUrl(path));
  const jsonLd = JSON.stringify(buildJsonLd(path))
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e");

  return [
    `<link rel="canonical" href="${canonical}" />`,
    `<meta property="og:type" content="website" />`,
    `<meta property="og:site_name" content="Aiden" />`,
    `<meta property="og:locale" content="en_US" />`,
    `<meta property="og:title" content="${escapeHtml(meta.title)}" />`,
    `<meta property="og:description" content="${escapeHtml(meta.description)}" />`,
    `<meta property="og:url" content="${canonical}" />`,
    `<meta property="og:image" content="${SOCIAL_IMAGE}" />`,
    `<meta property="og:image:width" content="1800" />`,
    `<meta property="og:image:height" content="1108" />`,
    `<meta property="og:image:alt" content="Aiden desktop app fixing a web page, with the code change open beside the chat" />`,
    `<meta name="twitter:card" content="summary_large_image" />`,
    `<meta name="twitter:title" content="${escapeHtml(meta.title)}" />`,
    `<meta name="twitter:description" content="${escapeHtml(meta.description)}" />`,
    `<meta name="twitter:image" content="${SOCIAL_IMAGE}" />`,
    `<meta name="twitter:image:alt" content="Aiden desktop app fixing a web page, with the code change open beside the chat" />`,
    `<script type="application/ld+json">${jsonLd}</script>`,
  ].join("\n    ");
}
