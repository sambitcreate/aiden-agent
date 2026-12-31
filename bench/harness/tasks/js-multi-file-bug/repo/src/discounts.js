const CODES = { SAVE10: { type: "percent", value: 10 }, FIVEOFF: { type: "fixed", value: 5 } };

// Returns the discount in cents for a subtotal in cents.
export function discountFor(code, subtotalCents) {
  const d = CODES[code];
  if (!d) return 0;
  if (d.type === "percent") return Math.round((subtotalCents * d.value) / 100);
  return d.value; // fixed discount
}
