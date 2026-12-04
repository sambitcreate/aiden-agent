import React from "react";

const LINK_OMIT_PROPS = ["as", "replace", "scroll", "shallow", "passHref", "prefetch", "locale", "legacyBehavior"];

function formatHref(href) {
  if (typeof href === "string") return href;
  if (!href || typeof href !== "object") return "#";
  const pathname = typeof href.pathname === "string" ? href.pathname : "/";
  let search = "";
  if (href.query && typeof href.query === "object") {
    const params = new globalThis.URLSearchParams();
    for (const [k, v] of Object.entries(href.query)) {
      if (v === undefined || v === null) continue;
      if (Array.isArray(v)) {
        for (const item of v) params.append(k, String(item));
      } else {
        params.set(k, String(v));
      }
    }
    const qs = params.toString();
    if (qs) search = `?${qs}`;
  }
  const rawHash = typeof href.hash === "string" ? href.hash : "";
  const hash = rawHash ? (rawHash.startsWith("#") ? rawHash : `#${rawHash}`) : "";
  return `${pathname}${search}${hash}`;
}

export default React.forwardRef(function NextLink(
  {
    href,
    children,
    onClick,
    ...rest
  },
  ref,
) {
  const domProps = { ...rest };
  for (const key of LINK_OMIT_PROPS) delete domProps[key];
  const resolvedHref = formatHref(href);
  return React.createElement(
    "a",
    {
      ...domProps,
      ref,
      href: resolvedHref,
      onClick: (event) => {
        if (typeof onClick === "function") onClick(event);
        event.preventDefault();
      },
    },
    children,
  );
});
