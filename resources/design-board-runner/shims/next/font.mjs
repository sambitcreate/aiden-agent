function slugify(name) {
  return String(name)
    .replace(/_/gu, "-")
    .toLowerCase()
    .replace(/[^a-z0-9-]/gu, "");
}

export function __aidenCreateGoogleFont(name) {
  const family = String(name).replace(/_/gu, " ");
  const slug = slugify(name) || "font";
  return function googleFont(options = {}) {
    const variable = typeof options.variable === "string" ? options.variable : `--font-${slug}`;
    return {
      className: `aiden-font-${slug}`,
      variable,
      style: {
        fontFamily: `${JSON.stringify(family)}, system-ui, sans-serif`,
      },
    };
  };
}

export const __aidenGoogleFontNamespace = new Proxy(
  {},
  {
    get(_target, prop) {
      if (typeof prop !== "string" || prop === "__esModule" || prop === "then") return undefined;
      return __aidenCreateGoogleFont(prop);
    },
  },
);

export function localFont(options = {}) {
  const variable = typeof options.variable === "string" ? options.variable : "--font-local";
  return {
    className: "aiden-font-local",
    variable,
    style: {
      fontFamily: "system-ui, sans-serif",
    },
  };
}

export default localFont;
