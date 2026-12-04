import React from "react";

export default function dynamic(loader, options = {}) {
  const Lazy = React.lazy(async () => {
    const loaded = typeof loader === "function" ? await loader() : await loader;
    if (loaded && typeof loaded === "object" && "default" in loaded) {
      return loaded;
    }
    return { default: loaded };
  });
  return function DynamicWrapper(props) {
    const fallback =
      options && typeof options.loading === "function"
        ? React.createElement(options.loading, { error: null, isLoading: true, pastDelay: false })
        : null;
    return React.createElement(React.Suspense, { fallback }, React.createElement(Lazy, props));
  };
}
