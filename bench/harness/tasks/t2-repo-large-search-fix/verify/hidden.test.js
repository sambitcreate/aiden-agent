import test from "node:test";
import assert from "node:assert/strict";
import { calculateCheckout } from "./src/domains/orders/checkout.js";

test("whitespace and mixed-case region exempts clothing in NY", () => {
  const res = calculateCheckout({
    items: [
      { category: "clothing", priceCents: 4000, qty: 1 },
      { category: "books", priceCents: 2000, qty: 1 },
    ],
    region: " ny ",
  });
  assert.equal(res.taxCents, 178);
});

test("non-stackable fixed coupon applies proportionally to taxable items", () => {
  const res = calculateCheckout({
    items: [
      { category: "groceries", priceCents: 5000, qty: 1 },
      { category: "hardware", priceCents: 5000, qty: 1 },
    ],
    region: "tx",
    coupon: { type: "fixed", value: 2000, stackable: false },
  });
  // Taxable share = 0.5 -> taxableDiscount = 1000 -> basis = 4000 -> 6.25% = 250
  assert.equal(res.taxCents, 250);
  assert.equal(res.discountedSubtotalCents, 8000);
});

test("exact free-shipping boundary after discount qualifies for free shipping", () => {
  const res = calculateCheckout({
    items: [{ category: "hardware", priceCents: 6000, qty: 1 }],
    region: "de",
    coupon: { type: "fixed", value: 1000, freeShippingApplies: "post_discount" },
  });
  assert.equal(res.discountedSubtotalCents, 5000);
  assert.equal(res.shippingCents, 0);
  assert.equal(res.taxCents, 0);
  assert.equal(res.totalCents, 5000);
});

test("default pre-discount shipping basis stays free when pre-discount >= 5000", () => {
  const res = calculateCheckout({
    items: [{ category: "hardware", priceCents: 5500, qty: 1 }],
    region: "OR",
    coupon: { type: "fixed", value: 1000 },
  });
  assert.equal(res.shippingCents, 0);
});
