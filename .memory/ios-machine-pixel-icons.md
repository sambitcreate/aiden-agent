# iOS pixel-art computer looks (2026-11-29)

Owner ask: replace the machine SF Symbol + colour picks with Aiden's own pixel-art devices in iMac and MacBook colours, with Linux Mini PC, Linux Workstation and Linux Desktop as options. Jam-mode lane `lane/machine-pixel-icons`, local commits only.

## Where it lives
- `Models/AidenMachinePreferences.swift`: `AidenMachineKind` (imac, macbook, mac-mini, mac-studio, linux-mini, linux-workstation, linux-desktop) and `AidenMachineFinish` (green, yellow, orange, pink, purple, blue, silver, blush, citrus, indigo, space-black) with `tones` (body, accent, ink, wash, screen) and `assignmentOrder`. `AidenMachinePreferences` keeps the JSON keys `symbol` and `color` under `aiden.machine-preferences.v1`, so old records decode; `AidenMachineKind(stored:)` and `AidenMachineFinish(stored:)` map legacy values and never throw.
- `Features/Shared/AidenMachinePixelArt.swift`: the seven 16x16 grids, `runs`/`rects` (whole-pixel cells, bounding-box centred, same-colour runs merged), `AidenMachineArt` (Canvas, non-antialiased), `AidenMachineChipImage` (art on the finish's wash), `AidenMachineLabel.menuImage` (UIKit image for `Menu` labels, `.alwaysOriginal`), `AidenMachineFinish.tintRGB(on:)` (light or dark tint by worst-case contrast on canvas and raised).
- `Features/Shared/AidenMachineEditSheet.swift`: `AidenMachineLook { kind, finish }`; Device grid of `AidenMachineKindTileFace` and Finish row of `AidenSwatch`. Identifiers `aiden.machine-kind.<raw>`, `aiden.machine-finish.<raw>`, `aiden.machine-look`.

## Decisions
- 2026-11-29 follow-up: owner asked to add Mac mini and Mac Studio too (seven devices). Mini is a low box on a recessed foot; Studio is taller with a vented base. Neither has a top face, so they stay distinct from the Linux Mini PC.
- Legacy map: desktopcomputer -> iMac, macstudio -> Mac Studio, laptopcomputer -> MacBook, macmini -> Mac mini, server.rack -> Linux Workstation, else iMac; teal -> Green, amber -> Yellow, red -> Orange, slate -> Space Black, unknown -> Silver.
- Any device takes any finish. The chip wash is the same in light and dark. No Apple logo or maker mark in the art. `aiden serve` keeps the server glyph on Run on.

## Tests
- `AidenMachinePreferencesTests` (legacy mapping, first-seen order), `AidenMachineDetailTests` (finish tint contrast in every theme), `AidenMachineChromeTests` (every device in every finish reads on its chip; Differentiate Without Color outline), UI `testSearchShowsTheNameThisPhoneGaveTheMachine` (picks Mac Studio + Blush, checks selection traits, attaches screenshots).
