import { toCents, fromCents } from "./money.js";
import { discountFor } from "./discounts.js";

export function total(items, code) {
  const subtotal = items.reduce((s, it) => s + toCents(it.price) * it.qty, 0);
  const discount = discountFor(code, subtotal);
  return fromCents(Math.max(0, subtotal - discount));
}
