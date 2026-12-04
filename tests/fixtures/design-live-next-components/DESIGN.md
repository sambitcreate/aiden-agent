---
version: alpha
name: Fixture Next Components
description: Lint-clean DESIGN.md for the offline Next.js component board E2E fixture (Phase 6b).
colors:
  primary: "#1A1C1E"
  accent: "#2563EB"
typography:
  body:
    fontFamily: sans-serif
    fontSize: 16px
    lineHeight: "1.5"
rounded:
  md: 8px
spacing:
  md: 16px
components:
  hero:
    backgroundColor: "{colors.primary}"
    borderColor: "{colors.accent}"
---

## Overview

Offline Next.js component board fixture for Phase 6b E2E tests.

## Components

The hero banner lives in @src/components/Hero.canvas.tsx.

## Do's and Don'ts

- Do keep component cards self-contained without server-only imports.
