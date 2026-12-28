export function camelCase(text) {
  if (typeof text !== "string") throw new TypeError("expected a string");
  return text.toLowerCase().replace(/[-_\s]+(.)?/g, (_, c) => (c ? c.toUpperCase() : ""));
}

export function kebabCase(text) {
  if (typeof text !== "string") throw new TypeError("expected a string");
  return text
    .replace(/([a-z0-9])([A-Z])/g, "$1-$2")
    .replace(/[_\s]+/g, "-")
    .toLowerCase();
}
