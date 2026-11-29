import SwiftUI
import UIKit

// MARK: Names

extension AidenMachineKind {
    /// The caption in the editor, and what VoiceOver says.
    var title: String {
        switch self {
        case .imac: String(localized: "iMac")
        case .macbook: String(localized: "MacBook")
        case .macMini: String(localized: "Mac mini")
        case .macStudio: String(localized: "Mac Studio")
        case .linuxMini: String(localized: "Linux Mini PC")
        case .linuxWorkstation: String(localized: "Linux Workstation")
        case .linuxDesktop: String(localized: "Linux Desktop")
        }
    }
}

extension AidenMachineFinish {
    /// What VoiceOver says for the finish, so colour is never the only signal.
    var title: String {
        switch self {
        case .green: String(localized: "Green")
        case .yellow: String(localized: "Yellow")
        case .orange: String(localized: "Orange")
        case .pink: String(localized: "Pink")
        case .purple: String(localized: "Purple")
        case .blue: String(localized: "Blue")
        case .silver: String(localized: "Silver")
        case .blush: String(localized: "Blush")
        case .citrus: String(localized: "Citrus")
        case .indigo: String(localized: "Indigo")
        case .spaceBlack: String(localized: "Space Black")
        }
    }

    /// The finish as text on this palette's page: of its light and dark tints,
    /// the one that holds more contrast on both the canvas and a raised card.
    func tintRGB(on palette: AidenPalette) -> UInt32 {
        func worst(_ rgb: UInt32) -> Double {
            let hex = Self.hex(rgb)
            return min(Color.contrastRatio(hex, palette.canvasHex), Color.contrastRatio(hex, palette.raisedHex))
        }
        let light = tint(dark: false), dark = tint(dark: true)
        return worst(light) >= worst(dark) ? light : dark
    }

    func tintColor(on palette: AidenPalette) -> Color { Color(aidenRGB: tintRGB(on: palette)) }

    static func hex(_ rgb: UInt32) -> String { String(format: "#%06X", rgb & 0xFFFFFF) }
}

// MARK: Art

/// Aiden's own pixel art for each kind of computer, in the Bot sprite's Hi-bit
/// style: a 16 × 16 grid of whole cells, outlined, with no anti-aliasing and no
/// raster assets. Each finish colours the same grid.
enum AidenMachinePixelArt {
    static let gridSize = 16

    /// One run of same-coloured cells along a row, in grid units.
    struct Run: Equatable, Sendable {
        let row: Int
        let column: Int
        let length: Int
        let rgb: UInt32
    }

    /// The drawing, a row of characters per grid row:
    /// `o` outline, `k` dark detail, `b` body, `a` accent, `s` screen,
    /// `h` screen glint, `p` wallpaper, `w` white bezel, `l` lamp, `.` nothing.
    static func rows(for kind: AidenMachineKind) -> [String] {
        switch kind {
        case .imac:
            [
                "................",
                ".oooooooooooooo.",
                "owwwwwwwwwwwwwwo",
                "owssssssssshhswo",
                "owsssssssshhsswo",
                "owsssssssssssswo",
                "owssspppssssppwo",
                "owppppppppppppwo",
                "owwwwwwwwwwwwwwo",
                "obbbbbbbbbbbbbbo",
                "obbbbbbbbbbbbbbo",
                ".oooooooooooooo.",
                "......oaao......",
                "......oaao......",
                "....oaaaaaao....",
                "....oooooooo....",
            ]
        case .macbook:
            [
                "................",
                "................",
                "...oooooooooo...",
                "..obbbbbbbbbbo..",
                "..obsssssshhbo..",
                "..obssssshhsbo..",
                "..obssssssssbo..",
                "..obsppsssppbo..",
                "..obppppppppbo..",
                "..obbbbbbbbbbo..",
                "oooooooooooooooo",
                "obbbbbbbbbbbbbbo",
                "oaaaaaaaaaaaaaao",
                ".oooooooooooooo.",
                "................",
                "................",
            ]
        case .macMini:
            // A short, square-cornered box on a recessed foot, ports and a
            // lamp on its front: lower than the Studio, with no top face.
            [
                "................",
                "................",
                "................",
                "................",
                "................",
                "...oooooooooo...",
                "..obbbbbbbbbbo..",
                "..obbbbbbbbbbo..",
                "..obkbkbbbbblo..",
                "..obbbbbbbbbbo..",
                "..oooooooooooo..",
                "....oaaaaaao....",
                "....oooooooo....",
                "................",
                "................",
                "................",
            ]
        case .macStudio:
            // Taller than the mini, with ports, a card slot and a lamp on its
            // front and a vented base.
            [
                "................",
                "................",
                "...oooooooooo...",
                "..obbbbbbbbbbo..",
                "..obbbbbbbbbbo..",
                "..obbbbbbbbbbo..",
                "..obbbbbbbbbbo..",
                "..obbbbbbbbbbo..",
                "..obkbkbkkbblo..",
                "..obbbbbbbbbbo..",
                "..oooooooooooo..",
                "...oakakakako...",
                "...oooooooooo...",
                "................",
                "................",
                "................",
            ]
        case .linuxMini:
            [
                "................",
                "................",
                "................",
                "................",
                "...oooooooooo...",
                "..obbbbbbbbbbo..",
                ".obbbbbbbbbbbbo.",
                "oooooooooooooooo",
                "oaaaaaaaaaaaaaao",
                "oakakakaaaaahaao",
                "oaaaaaaaaaaaaaao",
                ".oooooooooooooo.",
                ".oo..........oo.",
                "................",
                "................",
                "................",
            ]
        case .linuxWorkstation:
            [
                "................",
                "....oooooooo....",
                "...obbbbbbaao...",
                "...obkkkkbaao...",
                "...obbbbbbaao...",
                "...obkkkkbaao...",
                "...obbbbbbaao...",
                "...obbbblbaao...",
                "...obbbbbbaao...",
                "...obbbbbbaao...",
                "...obkbkbbaao...",
                "...obkbkbbaao...",
                "...obbbbbbaao...",
                "...oooooooooo...",
                "...oo......oo...",
                "................",
            ]
        case .linuxDesktop:
            // A monitor with a shell prompt and its own small tower beside it,
            // so it never reads as an iMac.
            [
                "................",
                "................",
                ".ooooooooo......",
                "obbbbbbbbbo.....",
                "obsssssssbo.....",
                "obhssssssbo.....",
                "obshsssssbo.oooo",
                "obhshhsssbo.obao",
                "obbbbbbbbbo.okao",
                ".ooooooooo..obao",
                "....oao.....olao",
                "...oaaao....obao",
                "...ooooo....oooo",
                "................",
                "................",
                "................",
            ]
        }
    }

    /// The colour of one drawing character in a finish, or nil for nothing.
    static func rgb(for code: Character, in finish: AidenMachineFinish) -> UInt32? {
        let tones = finish.tones
        switch code {
        case "o", "k": return tones.ink
        case "b": return tones.body
        case "a": return tones.accent
        case "s": return tones.screen
        case "h": return mix(tones.screen, 0xFFFFFF, 0.6)
        case "p": return mix(tones.accent, tones.screen, 0.3)
        case "w": return 0xF5F5F3
        case "l":
            // A lamp on the body: the accent, or a light dot on a dark body.
            return luminance(tones.body) < 0.25 ? mix(tones.accent, 0xFFFFFF, 0.6) : tones.accent
        default: return nil
        }
    }

    /// The drawing as runs of colour, moved so it sits in the middle of the grid.
    static func runs(_ kind: AidenMachineKind, _ finish: AidenMachineFinish) -> [Run] {
        let grid = rows(for: kind).map(Array.init)
        var minRow = gridSize, maxRow = -1, minColumn = gridSize, maxColumn = -1
        for (row, characters) in grid.enumerated() {
            for (column, code) in characters.enumerated() where code != "." {
                minRow = min(minRow, row); maxRow = max(maxRow, row)
                minColumn = min(minColumn, column); maxColumn = max(maxColumn, column)
            }
        }
        guard maxRow >= 0 else { return [] }
        let rowShift = (gridSize - (maxRow - minRow + 1)) / 2 - minRow
        let columnShift = (gridSize - (maxColumn - minColumn + 1)) / 2 - minColumn

        var runs: [Run] = []
        for (row, characters) in grid.enumerated() {
            var column = 0
            while column < characters.count {
                guard let rgb = rgb(for: characters[column], in: finish) else {
                    column += 1
                    continue
                }
                var end = column + 1
                while end < characters.count, self.rgb(for: characters[end], in: finish) == rgb { end += 1 }
                runs.append(Run(row: row + rowShift, column: column + columnShift, length: end - column, rgb: rgb))
                column = end
            }
        }
        return runs
    }

    /// Where each run lands in a square of `side` points, in points, on whole
    /// device pixels. A cell is a whole number of pixels, the largest that lets
    /// the grid fill no more than `fill` of the side, and the grid is centred on
    /// a whole pixel, so every edge is crisp at any size.
    static func rects(
        _ kind: AidenMachineKind,
        _ finish: AidenMachineFinish,
        side: CGFloat,
        scale: CGFloat,
        fill: CGFloat
    ) -> [(rect: CGRect, rgb: UInt32)] {
        let scale = max(scale, 1)
        let sidePixels = (side * scale).rounded(.down)
        let cell = max(1, ((sidePixels * fill) / CGFloat(gridSize)).rounded(.down))
        let origin = ((sidePixels - cell * CGFloat(gridSize)) / 2).rounded(.down)
        return runs(kind, finish).map { run in
            let rect = CGRect(
                x: (origin + CGFloat(run.column) * cell) / scale,
                y: (origin + CGFloat(run.row) * cell) / scale,
                width: CGFloat(run.length) * cell / scale,
                height: cell / scale
            )
            return (rect, run.rgb)
        }
    }

    /// The chip as a bitmap, for a menu row: the wash, then the art. It keeps
    /// its own colours, so a menu doesn't tint it like a symbol.
    static func image(
        _ kind: AidenMachineKind,
        _ finish: AidenMachineFinish,
        side: CGFloat = 24,
        scale: CGFloat = 3
    ) -> UIImage {
        let format = UIGraphicsImageRendererFormat()
        format.scale = scale
        format.opaque = false
        let size = CGSize(width: side, height: side)
        let image = UIGraphicsImageRenderer(size: size, format: format).image { context in
            UIColor(Color(aidenRGB: finish.tones.wash)).setFill()
            UIBezierPath(roundedRect: CGRect(origin: .zero, size: size), cornerRadius: side * 0.29).fill()
            context.cgContext.setShouldAntialias(false)
            for (rect, rgb) in rects(kind, finish, side: side, scale: scale, fill: AidenMachineChipImage.chipFill) {
                UIColor(Color(aidenRGB: rgb)).setFill()
                context.cgContext.fill(rect)
            }
        }
        return image.withRenderingMode(.alwaysOriginal)
    }

    private static func mix(_ from: UInt32, _ to: UInt32, _ amount: Double) -> UInt32 {
        func channel(_ value: UInt32, _ shift: UInt32) -> Double { Double((value >> shift) & 0xFF) }
        return [16, 8, 0].reduce(UInt32(0)) { result, shift in
            let start = channel(from, UInt32(shift))
            let mixed = (start + (channel(to, UInt32(shift)) - start) * amount).rounded()
            return result | (UInt32(mixed) << UInt32(shift))
        }
    }

    private static func luminance(_ rgb: UInt32) -> Double {
        Color.relativeLuminance(AidenMachineFinish.hex(rgb))
    }
}

extension AidenMachineLabel {
    /// The machine's chip for a menu row, which takes an image, not a view.
    var menuImage: UIImage { AidenMachinePixelArt.image(kind, finish) }
}

/// A kind of computer drawn in a finish, with nothing behind it.
struct AidenMachineArt: View {
    let kind: AidenMachineKind
    let finish: AidenMachineFinish
    /// How much of the square the grid may fill.
    var fill: CGFloat = 1

    @Environment(\.displayScale) private var displayScale

    var body: some View {
        Canvas { context, size in
            let side = min(size.width, size.height)
            // Centre a smaller square in a wider frame on a whole pixel too.
            let inset = CGPoint(
                x: ((size.width - side) * displayScale / 2).rounded(.down) / displayScale,
                y: ((size.height - side) * displayScale / 2).rounded(.down) / displayScale
            )
            let solid = FillStyle(antialiased: false)
            for (rect, rgb) in AidenMachinePixelArt.rects(kind, finish, side: side, scale: displayScale, fill: fill) {
                context.fill(Path(rect.offsetBy(dx: inset.x, dy: inset.y)), with: .color(Color(aidenRGB: rgb)), style: solid)
            }
        }
        .accessibilityHidden(true)
    }
}

/// A machine's art on its finish's wash. The wash and the art are the same in
/// every theme, so the contrast holds in all of them.
struct AidenMachineChipImage: View {
    /// How much of a chip the art fills: enough for whole cells of two or more
    /// pixels at the smallest chip.
    static let chipFill: CGFloat = 0.92

    let kind: AidenMachineKind
    let finish: AidenMachineFinish
    let size: CGFloat
    var cornerRadius = AidenRadius.code
    var fill: CGFloat = AidenMachineChipImage.chipFill

    var body: some View {
        AidenMachineArt(kind: kind, finish: finish, fill: fill)
            .frame(width: size, height: size)
            .background(Color(aidenRGB: finish.tones.wash), in: RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
            .accessibilityHidden(true)
    }
}
