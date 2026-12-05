// The accessibility tree of one element, from CDP `Accessibility.getFullAXTree` (Playwright 1.62
// has no `page.accessibility`), normalised to `{role, name, states, children}`. Ignored nodes are
// dropped and their children lifted, as assistive technology sees them.

const STATE_PROPERTIES = new Set([
  "checked",
  "disabled",
  "expanded",
  "focused",
  "invalid",
  "modal",
  "pressed",
  "readonly",
  "required",
  "selected",
  "busy",
  "current",
  "haspopup",
]);

function states(node) {
  const out = [];
  for (const property of node.properties ?? []) {
    if (!STATE_PROPERTIES.has(property.name)) continue;
    const value = property.value?.value;
    if (value === false || value === "false" || value === undefined || value === "") continue;
    out.push(value === true || value === "true" ? property.name : `${property.name}=${value}`);
  }
  return out.sort();
}

function normalise(byId, id) {
  const node = byId.get(id);
  // InlineTextBox nodes are layout fragments of their StaticText, not tree nodes.
  if (!node || node.role?.value === "InlineTextBox") return [];
  const children = (node.childIds ?? []).flatMap((child) => normalise(byId, child));
  if (node.ignored) return children;
  return [
    {
      role: node.role?.value ?? "",
      name: node.name?.value ?? "",
      states: states(node),
      children,
    },
  ];
}

/** The tree under the element marked `[data-reference-shot]` on `page`. */
export async function axTreeOf(page, marker = "[data-reference-shot]") {
  const cdp = await page.context().newCDPSession(page);
  try {
    const { root } = await cdp.send("DOM.getDocument", { depth: 0 });
    const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector: marker });
    if (!nodeId) throw new Error(`no element matches ${marker}`);
    const { node } = await cdp.send("DOM.describeNode", { nodeId });
    const { nodes } = await cdp.send("Accessibility.getFullAXTree", {});
    const byId = new Map(nodes.map((n) => [n.nodeId, n]));
    const start = nodes.find((n) => n.backendDOMNodeId === node.backendNodeId);
    if (!start) throw new Error(`no accessibility node for ${marker}`);
    const roots = normalise(byId, start.nodeId);
    return roots.length === 1 ? roots[0] : { role: "generic", name: "", states: [], children: roots };
  } finally {
    await cdp.detach();
  }
}
