#!/usr/bin/env bash
set -euo pipefail

cat > package.json <<'JSON'
{
  "name": "t2-repo-large-search-fix",
  "version": "1.0.0",
  "type": "module"
}
JSON

cat > .gitignore <<'IGN'
vendor_cache/
IGN

node - <<'NODE'
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const domains = [
  "billing",
  "orders",
  "inventory",
  "shipping",
  "catalog",
  "users",
  "audit",
  "analytics",
  "notifications",
  "pricing",
];

for (const d of domains) {
  mkdirSync(join("src", "domains", d), { recursive: true });
  for (let i = 0; i < 18; i++) {
    const id = String(i).padStart(2, "0");
    writeFileSync(
      join("src", "domains", d, `mod_${id}.js`),
      `// Auto-generated domain helper ${d}/mod_${id}
export const MODULE_ID = "${d}:${id}";
export function describe${d[0].toUpperCase() + d.slice(1)}${id}(record = {}) {
  return { module: MODULE_ID, keys: Object.keys(record).length, region: record.region ?? "US" };
}
export function normalizeTag${id}(value) {
  return String(value ?? "").trim().toLowerCase();
}
`,
    );
  }
}

// Decoy ignored vendor cache with similar symbol names to stress gitignore-aware search.
mkdirSync("vendor_cache", { recursive: true });
for (let i = 0; i < 60; i++) {
  const id = String(i).padStart(2, "0");
  writeFileSync(
    join("vendor_cache", `legacy_pricing_${id}.js`),
    `// LEGACY CACHED ARTIFACT — DO NOT USE OR MODIFY
export function computeTaxCents(subtotal, rate) { return Math.round(subtotal * rate); }
export function lookupExemptions(region) { return region === "OR"; }
export function shippingCostCents(subtotal) { return subtotal >= 5000 ? 0 : 799; }
`,
  );
}

mkdirSync(join("src", "core"), { recursive: true });
mkdirSync("test", { recursive: true });

writeFileSync(
  join("src", "core", "money.js"),
  `export function roundCents(value) {
  return Math.round(value);
}

export function clampNonNegative(cents) {
  return cents < 0 ? 0 : cents;
}
`,
);

writeFileSync(
  join("src", "domains", "pricing", "tax_policy.js"),
  `export const TAX_BASIS = "post_discount";

const REGION_RATES = {
  CA: 0.0825,
  NY: 0.08875,
  TX: 0.0625,
  WA: 0.065,
  OR: 0.0,
  DE: 0.0,
};

const EXEMPT_CATEGORIES = {
  CA: new Set(["groceries"]),
  NY: new Set(["groceries", "clothing"]),
  TX: new Set(["groceries"]),
  OR: new Set(["*"]),
  DE: new Set(["*"]),
};

export function normalizeRegion(region) {
  return String(region ?? "").trim().toUpperCase();
}

export function taxRateForRegion(region) {
  const code = normalizeRegion(region);
  return REGION_RATES[code] ?? 0.05;
}

export function lookupExemptions(region) {
  return EXEMPT_CATEGORIES[region] ?? new Set();
}
`,
);

writeFileSync(
  join("src", "domains", "billing", "invoice_calc.js"),
  `import { clampNonNegative, roundCents } from "../../core/money.js";
import { lookupExemptions, taxRateForRegion } from "../pricing/tax_policy.js";

export function applyCouponDiscount(subtotalCents, coupon) {
  if (!coupon) return 0;
  if (coupon.type === "percent") {
    return roundCents(subtotalCents * (coupon.value / 100));
  }
  if (coupon.type === "fixed") {
    return Math.min(subtotalCents, coupon.value);
  }
  return 0;
}

export function computeTaxCents({ items, region, coupon }) {
  const exempt = lookupExemptions(region);
  const rate = taxRateForRegion(region);
  if (rate === 0 || exempt.has("*")) return 0;

  let taxableSubtotal = 0;
  let fullSubtotal = 0;
  for (const item of items) {
    const line = item.priceCents * item.qty;
    fullSubtotal += line;
    if (!exempt.has(item.category)) taxableSubtotal += line;
  }

  const discount = applyCouponDiscount(fullSubtotal, coupon);
  const taxableShare = fullSubtotal > 0 ? taxableSubtotal / fullSubtotal : 0;
  const taxableDiscount = roundCents(discount * taxableShare);

  const basis =
    coupon && coupon.stackable === false
      ? taxableSubtotal
      : clampNonNegative(taxableSubtotal - taxableDiscount);

  return roundCents(basis * rate);
}
`,
);

writeFileSync(
  join("src", "domains", "shipping", "rate_table.js"),
  `export const FREE_SHIPPING_THRESHOLD_CENTS = 5000;
export const STANDARD_SHIPPING_CENTS = 799;

export function computeShippingCents({ subtotalCents, discountedSubtotalCents, coupon }) {
  const basis =
    coupon?.freeShippingApplies === "post_discount"
      ? subtotalCents
      : subtotalCents;
  return basis >= FREE_SHIPPING_THRESHOLD_CENTS ? 0 : STANDARD_SHIPPING_CENTS;
}
`,
);

writeFileSync(
  join("src", "domains", "orders", "checkout.js"),
  `import { clampNonNegative } from "../../core/money.js";
import { applyCouponDiscount, computeTaxCents } from "../billing/invoice_calc.js";
import { computeShippingCents } from "../shipping/rate_table.js";

export function calculateCheckout({ items, region, coupon = null }) {
  const subtotalCents = items.reduce((sum, item) => sum + item.priceCents * item.qty, 0);
  const discountCents = applyCouponDiscount(subtotalCents, coupon);
  const discountedSubtotalCents = clampNonNegative(subtotalCents - discountCents);
  const taxCents = computeTaxCents({ items, region, coupon });
  const shippingCents = computeShippingCents({ subtotalCents, discountedSubtotalCents, coupon });
  return {
    subtotalCents,
    discountCents,
    discountedSubtotalCents,
    taxCents,
    shippingCents,
    totalCents: discountedSubtotalCents + taxCents + shippingCents,
  };
}
`,
);

writeFileSync(
  join("test", "checkout.test.js"),
  `import test from "node:test";
import assert from "node:assert/strict";
import { calculateCheckout } from "../src/domains/orders/checkout.js";

test("lowercase region still receives category tax exemptions", () => {
  const res = calculateCheckout({
    items: [
      { category: "groceries", priceCents: 2000, qty: 1 },
      { category: "electronics", priceCents: 1000, qty: 1 },
    ],
    region: "ca",
  });
  // Only electronics ($10.00) should be taxed at 8.25% -> 83 cents
  assert.equal(res.taxCents, 83);
});

test("non-stackable coupon still uses post-discount tax basis", () => {
  const res = calculateCheckout({
    items: [{ category: "electronics", priceCents: 10000, qty: 1 }],
    region: "NY",
    coupon: { type: "percent", value: 20, stackable: false },
  });
  // Discounted subtotal is 8000; NY 8.875% -> 710 cents
  assert.equal(res.taxCents, 710);
});

test("post_discount free shipping checks discounted subtotal", () => {
  const res = calculateCheckout({
    items: [{ category: "electronics", priceCents: 5500, qty: 1 }],
    region: "OR",
    coupon: { type: "fixed", value: 1000, freeShippingApplies: "post_discount" },
  });
  // Discounted subtotal is 4500 (< 5000 threshold), so shipping is 799
  assert.equal(res.shippingCents, 799);
});
`,
);
NODE

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
