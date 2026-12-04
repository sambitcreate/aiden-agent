// What a page's inspect core reports, raw, for the canvas tests that play the
// page (design mode v2 Phase 4a). Test-only.

export const rawInspectValues = (over: Record<string, unknown> = {}) => ({
  fontFamily: '"Inter", system-ui, sans-serif',
  fontSize: "16px",
  fontWeight: "600",
  lineHeight: "24px",
  letterSpacing: "normal",
  paddingTop: "24px",
  paddingRight: "16px",
  paddingBottom: "24px",
  paddingLeft: "16px",
  display: "flex",
  rowGap: "12px",
  columnGap: "normal",
  alignItems: "center",
  justifyContent: "space-between",
  radiusTopLeft: "12px",
  radiusTopRight: "12px",
  radiusBottomRight: "12px",
  radiusBottomLeft: "12px",
  color: "rgb(26, 28, 30)",
  backgroundColor: "rgb(255, 255, 255)",
  ...over,
});

export const rawInspected = (over: Record<string, unknown> = {}) => ({
  selector: "#main > section:nth-of-type(2)",
  tag: "section",
  text: "Pro plan",
  rect: { x: 40, y: 120, w: 320, h: 200 },
  parentRect: { x: 16, y: 96, w: 368, h: 248 },
  crumbs: ["body", "div#root", "main#main", "section.card"],
  values: rawInspectValues(),
  steps: { parent: true, child: true, previous: true, next: false },
  ...over,
});
