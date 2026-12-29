// Tiny config store. `get("a.b")` reads a dotted path and returns undefined when missing.
export function createConfig(data) {
  const lookup = (path) =>
    path.split(".").reduce((node, key) => (node == null ? undefined : node[key]), data);
  return {
    get(path) {
      return lookup(path);
    },
  };
}
