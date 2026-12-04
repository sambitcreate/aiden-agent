---
version: alpha
name: Fixture Styles
description: The Styles frame E2E's DESIGN.md (design mode v2 Phase 5b). The helper copies it to the workspace copy's root as DESIGN.md; the app never reads it.
colors:
  light:
    primary: "#1A1C1E"
  dark:
    primary: "#F5F5F5"
  accent: "#3366FF"
  overlay: "#1A1C1E80"
typography:
  body:
    fontFamily: sans-serif
    fontSize: 16px
    lineHeight: "1.5"
  missing:
    fontFamily: Aiden Missing Font Zz
    fontSize: 20px
  hostile:
    fontFamily: "x; color: red"
    fontSize: 14px
rounded:
  md: 8px
spacing:
  md: 16px
components:
  button-primary:
    backgroundColor: "{colors.accent}"
    borderColor: "{colors.missing}"
motion:
  fast: 120ms
---

## Overview

A small design system for the fixture app. Read the [link](https://example.com) for more, and keep it **bold** but calm.

## Colors

One accent over a light and a dark primary.

## Do's and Don'ts

- Do use the accent for one action per screen.
- Don't set text in the missing font.
