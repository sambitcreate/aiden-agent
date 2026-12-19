//! `DESIGN.md` section aliases, as `@google/design.md` 0.4.0's `spec-config.yaml`
//! declares them (`main/services/design-canvas/design-md/sections.ts`).

/// Canonical section order defined by `@google/design.md` 0.4.0.
pub const CANONICAL_SECTION_ORDER: [&str; 8] =
    ["Overview", "Colors", "Typography", "Layout", "Elevation & Depth", "Shapes", "Components", "Do's and Don'ts"];

/// Section aliases declared by `@google/design.md` 0.4.0's `spec-config.yaml`.
pub const DESIGN_MD_SECTION_ALIASES: [(&str, &str); 3] =
    [("Brand & Style", "Overview"), ("Layout & Spacing", "Layout"), ("Elevation", "Elevation & Depth")];

/// Fold known section aliases to their canonical section name.
pub fn canonical_section(name: &str) -> &str {
    DESIGN_MD_SECTION_ALIASES.iter().find(|(alias, _)| *alias == name).map_or(name, |(_, canonical)| *canonical)
}
