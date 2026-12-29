export function padLeft(text, width, fill = " ") {
  if (typeof text !== "string") throw new TypeError("expected a string");
  while (text.length < width) text = fill + text;
  return text;
}
