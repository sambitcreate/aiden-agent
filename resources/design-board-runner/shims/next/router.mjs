import React from "react";

const ROUTER_STUB = {
  route: "/",
  pathname: "/",
  query: {},
  asPath: "/",
  basePath: "",
  locale: undefined,
  locales: undefined,
  defaultLocale: undefined,
  isReady: true,
  isFallback: false,
  isPreview: false,
  isLocaleDomain: false,
  push: async () => true,
  replace: async () => true,
  reload: () => {},
  back: () => {},
  forward: () => {},
  prefetch: async () => {},
  beforePopState: () => {},
  events: {
    on: () => {},
    off: () => {},
    emit: () => {},
  },
};

export function useRouter() {
  return React.useMemo(() => ROUTER_STUB, []);
}

export function withRouter(Component) {
  return function WithRouter(props) {
    const router = useRouter();
    return React.createElement(Component, { ...props, router });
  };
}

export default ROUTER_STUB;
