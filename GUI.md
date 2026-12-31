# GUI — Untitled design language

Use this guide and the accompanying skills to build with the supplied theme. The download contains Markdown guidance and theme references. Implement the theme in the receiving app’s existing styling system and components.

## Add to a project

Keep `GUI.md` and `gui/` at the project root, and put the three skills in the project’s `.agents/skills/` directory without overwriting existing skills or local edits. To adopt the reference theme in a new app, use `graphical-convert`: read the [theme reference](gui/themes.md), define its light/dark values as named tokens in the app’s current theme system, and map the relevant parts and states to shared components. Preserve framework, routing, behavior, dependencies, and intentional local customizations; add only missing packages, using the project’s package manager and version policy.

Fonts are references only. Users license, download, and configure their own files; preserve the app’s configured families, weights, and fallback stacks, and report unavailable fonts rather than substituting them silently.

## Find the actual theme values

The [theme index](gui/themes.md) links to the included project’s literal typography, spacing, radii, borders, shadows, motion, and resolved CSS variables for both modes, and to its component token assignments. These references capture the project at download time: after deliberate local customization, the app’s active token definitions and components take precedence. Read only the theme and component sections the task needs.

## Rules for UI work

- Locate the active theme, color mode, shared components, and nearby patterns before choosing styles. Preserve existing behavior and intentional customizations.
- Use the existing theme vocabulary. Do not introduce colors, text steps, spacing steps, radii, shadows, or motion values to finish a screen. Identify a gap when no suitable choice exists; change the theme when requested.
- Keep named references at use sites. Typography includes font role, weight, size, line height, and letter spacing. Literal values belong in token definitions.
- Reuse shared components and visual roles. Compose new patterns while keeping equivalent controls consistent. Give information a clear home and avoid redundant content.
- Grid tracks, breakpoints, content widths, aspect ratios, and positioning can be structural choices. Preserve verified aliases, meaningful data encodings, and external widgets in context.
- Preserve keyboard focus, accessible labels, form values, interaction states, and theme propagation into portals. Render edges with the app's composed shadows or border tokens, retaining opacity and theme stroke placement.
- Preserve dependency versions, ranges, overrides, and lockfiles. Check APIs against installed versions and follow the project’s verification and browser-review policy.

## Read what the task needs

For interface creation or revision, read Interface judgment and Foundations, then the relevant component guide. A small edit does not trigger an application-wide audit.

| Need                                                                           | Reference                                       |
| ------------------------------------------------------------------------------ | ----------------------------------------------- |
| Ownership, token definitions, shared assignments, and deliberate theme changes | [Theme contract](gui/theme-contract.md)         |
| Hierarchy, composition, navigation, charts, and clear controls                 | [Interface judgment](gui/interface-judgment.md) |
| Color, typography, spacing, surfaces, icons, and motion                        | [Foundations](gui/foundations.md)               |
| Working with Base UI primitives                                                | [Base UI](gui/base-ui.md)                       |
| Custom markup and existing component libraries                                 | [Custom components](gui/custom-components.md)   |
| The downloaded project’s concrete values and assignments                       | [Theme reference](gui/themes.md)                |
| Proportional checks and integration failures                                   | [Verification](gui/verification.md)             |

| Request                                           | Skill               |
| ------------------------------------------------- | ------------------- |
| Build or edit UI using the current theme          | `graphical-ui`      |
| Apply the supplied theme to an existing interface | `graphical-convert` |
| Find theme drift and repair it when requested     | `graphical-audit`   |
