import Darwin
import SwiftUI
import UIKit
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenTranscriptUpgradeTests: XCTestCase {

    override func setUp() {
        super.setUp()
        Self.setAccessibilityAutomation(true)
        UIPasteboard.general.string = ""
    }

    override func tearDown() {
        Self.setAccessibilityAutomation(false)
        super.tearDown()
    }

    private static func setAccessibilityAutomation(_ isEnabled: Bool) {
        typealias Setter = @convention(c) (Int32) -> Void
        guard let library = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW),
              let symbol = dlsym(library, "_AXSSetAutomationEnabled") else {
            XCTFail("_AXSSetAutomationEnabled is missing, so the accessibility tree can't be read")
            return
        }
        unsafeBitCast(symbol, to: Setter.self)(isEnabled ? 1 : 0)
    }

    // MARK: - 1. Streaming Ink Reveal & Widow-Orphan lineHold

    func testLineHoldContainsClearZeroWidthJoinersAndDropsOnSettle() {
        let hold = AidenArrivingText<Text>.lineHold
        XCTAssertEqual(String(hold.characters), String(repeating: "\u{200B}\u{2060}", count: 6))
        XCTAssertEqual(hold.runs.first?.foregroundColor, .clear)

        let text = AttributedString("Hello streaming world")
        let arrivals = [AidenStreamingTextArrival(offset: 6, time: 10, duration: 0.18)]
        let split = AidenArrivingText<Text>.splitChunks(text, active: arrivals)
        XCTAssertEqual(split.overlays.count, 1)
        let slice = split.overlays[0]
        XCTAssertEqual(String(slice.characters.characters), "streaming world")
        XCTAssertTrue(String(slice.heldText(holding: true).characters).hasSuffix("\u{200B}\u{2060}"))
        XCTAssertFalse(String(slice.heldText(holding: false).characters).contains("\u{200B}"))
    }

    func testSplitChunksPreservesWordBoundariesAndStableChunkKeys() {
        let text = AttributedString("alpha beta gamma")
        let arrivals = [
            AidenStreamingTextArrival(offset: 6, time: 1.0, duration: 0.18),
            AidenStreamingTextArrival(offset: 8, time: 1.05, duration: 0.18),
        ]
        let split = AidenArrivingText<Text>.splitChunks(text, active: arrivals)
        XCTAssertEqual(split.count, 16)
        XCTAssertEqual(split.overlays.count, 2)
        // First overlay covers "be" (6..<8) and extends its layout word to "beta" (layoutEndOffset == 10).
        XCTAssertEqual(split.overlays[0].offset, 6)
        XCTAssertEqual(split.overlays[0].endOffset, 8)
        XCTAssertEqual(split.overlays[0].layoutEndOffset, 10)
        XCTAssertEqual(String(split.overlays[0].characters.characters), "be")
        // Second overlay covers "ta gamma" (8..<16).
        XCTAssertEqual(split.overlays[1].offset, 8)
        XCTAssertEqual(split.overlays[1].endOffset, 16)

        // ChunkKey is O(1) and distinguishes holding state cleanly.
        XCTAssertNotEqual(split.overlays[0].key(holding: true), split.overlays[0].key(holding: false))
        XCTAssertEqual(split.overlays[0].key(holding: true), split.overlays[0].key(holding: true))
    }

    func testSplitChunksAndHeldTextHandleEmojiZWJGraphemeClustersSafely() {
        let raw = "Hi 👨‍👩‍👧‍👦 café 🇺🇸 done"
        let text = AttributedString(raw)
        let arrivals = [AidenStreamingTextArrival(offset: 3, time: 1.0, duration: 0.18)]
        let split = AidenArrivingText<Text>.splitChunks(text, active: arrivals)
        XCTAssertEqual(split.overlays.count, 1)
        XCTAssertEqual(String(split.overlays[0].characters.characters), "👨‍👩‍👧‍👦 café 🇺🇸 done")
        let held = split.overlays[0].heldText(holding: true)
        XCTAssertTrue(String(held.characters).hasPrefix(raw))
        XCTAssertTrue(String(held.characters).hasSuffix("\u{200B}\u{2060}"))
    }

    func testStreamingDeltaTrackerRecordsGrowthExpiresAfterDurationAndResetsOnSettle() {
        var clock: TimeInterval = 100.0
        let tracker = AidenStreamingDeltaTracker(now: { clock })

        // First render of an existing chunk does not fade.
        XCTAssertEqual(tracker.record(chunkIndex: 0, characterCount: 10, isStreaming: true), [])

        // Subsequent token growth records an arrival starting at offset 10.
        clock = 100.05
        let firstGrowth = tracker.record(chunkIndex: 0, characterCount: 18, isStreaming: true)
        XCTAssertEqual(firstGrowth, [AidenStreamingTextArrival(offset: 10, time: 100.05, duration: 0.18)])

        // Second token before expiry keeps both active.
        clock = 100.12
        let secondGrowth = tracker.record(chunkIndex: 0, characterCount: 25, isStreaming: true)
        XCTAssertEqual(secondGrowth.count, 2)
        XCTAssertEqual(secondGrowth.map(\.offset), [10, 18])

        // After 0.18s the first arrival expires while the second remains.
        clock = 100.25
        let pruned = tracker.record(chunkIndex: 0, characterCount: 25, isStreaming: true)
        XCTAssertEqual(pruned.map(\.offset), [18])

        // Moving to a new chunk fades the newly arrived chunk from offset 0.
        clock = 100.30
        let newChunk = tracker.record(chunkIndex: 1, characterCount: 6, isStreaming: true)
        XCTAssertEqual(newChunk.map(\.offset), [0])

        // Shrinking / rewinding clears stale arrivals cleanly.
        clock = 100.32
        XCTAssertEqual(tracker.record(chunkIndex: 1, characterCount: 2, isStreaming: true), [])

        // Settling clears everything immediately.
        XCTAssertEqual(tracker.record(chunkIndex: 1, characterCount: 2, isStreaming: false), [])
        XCTAssertTrue(tracker.activeArrivals().isEmpty)
    }

    func testArrivingTextKeepsLineHoldOutOfVoiceOver() throws {
        let attributed = AttributedString("Streaming prose without jumping.")
        let arrival = AidenStreamingTextArrival(offset: 16, time: 100, duration: 0.18)
        let view = AidenArrivingText(
            text: attributed,
            arrivals: [arrival],
            holdsLines: true,
            clock: { 100.02 }
        ) { text in
            text.font(.body)
        }
        let window = try show(view)
        defer { close(window) }

        let labels = accessibleElements(in: window).compactMap(\.accessibilityLabel)
        XCTAssertEqual(labels, ["Streaming prose without jumping."])
        XCTAssertFalse(labels.joined().contains("\u{200B}"))
        XCTAssertFalse(labels.joined().contains("\u{2060}"))
    }

    func testPlainParagraphClassificationMatchesOnlySingleProseBlocks() {
        XCTAssertTrue(AidenStreamingInlineProse.isPlainParagraph("Hello **world** with `code`."))
        XCTAssertFalse(AidenStreamingInlineProse.isPlainParagraph("# Heading"))
        XCTAssertFalse(AidenStreamingInlineProse.isPlainParagraph("- bullet item"))
        XCTAssertFalse(AidenStreamingInlineProse.isPlainParagraph("1. ordered item"))
        XCTAssertFalse(AidenStreamingInlineProse.isPlainParagraph("> blockquote"))
        XCTAssertFalse(AidenStreamingInlineProse.isPlainParagraph("```swift\nlet x = 1"))
        XCTAssertFalse(AidenStreamingInlineProse.isPlainParagraph("First\n\nSecond"))
    }

    // MARK: - 2. Syntax Highlighting 4.5:1 Contrast & Incremental Reuse

    func testSyntaxPaletteMeetsWCAGAA45To1AcrossAllTenThemesLightDarkAndHighContrast() {
        let store = AidenAppearanceStore(defaults: UserDefaults(suiteName: "AidenTranscriptUpgradeTests-\(UUID().uuidString)")!)
        XCTAssertEqual(AidenThemePresetID.allCases.count, 10)

        for preset in AidenThemePresetID.allCases {
            store.selectTheme(preset)
            for scheme in [ColorScheme.light, ColorScheme.dark] {
                let grounds = AidenSyntaxPalette.codeBackgroundGrounds(for: scheme)
                for highContrast in [false, true] {
                    let palette = store.palette(for: scheme, systemHighContrast: highContrast)
                    let syntax = AidenSyntaxPalette(palette: palette, colorScheme: scheme)
                    for kind in AidenSyntaxPalette.TokenKind.allCases {
                        let tokenHex = syntax.hex(for: kind)
                        for ground in grounds {
                            let ratio = Color.contrastRatio(tokenHex, ground)
                            XCTAssertGreaterThanOrEqual(
                                ratio,
                                4.5,
                                "Preset \(preset.rawValue) (\(scheme), highContrast=\(highContrast)) token \(kind) (\(tokenHex)) failed 4.5:1 on \(ground): \(ratio)"
                            )
                        }
                    }
                }
            }
        }
    }

    func testSyntaxHighlighterHighlightsMajorLanguagesAndLeavesPlainTextUncolored() {
        let palette = AidenThemeCatalog.palette(preset: .slate, scheme: .dark)
        let samples: [(String, String)] = [
            ("swift", "@MainActor func greet() -> String { let n = 42; return \"hi\" } // ok"),
            ("ts", "export const count: number = 10; // comment"),
            ("py", "@staticmethod\ndef run(x):\n    return 'ok' # note"),
            ("json", "{\"name\": \"Aiden\", \"count\": 3, \"ok\": true}"),
            ("bash", "if true; then echo \"hi\"; fi # done"),
            ("go", "package main\nfunc main() { n := 7 }"),
            ("rust", "#[derive(Debug)]\nfn main() { let x: i32 = 5; }"),
            ("sql", "SELECT id FROM users WHERE active = true -- query"),
            ("html", "<!-- note --><div class=\"card\">Hello</div>"),
            ("css", "@media screen { .card { color: #ff00aa; display: flex; } }"),
        ]
        for (lang, code) in samples {
            let highlighted = AidenSyntaxHighlighter.highlight(
                code,
                language: lang,
                palette: palette,
                colorScheme: .dark
            )
            XCTAssertEqual(String(highlighted.characters), code)
            let coloredRuns = highlighted.runs.filter { $0.foregroundColor != nil }
            XCTAssertFalse(coloredRuns.isEmpty, "Expected syntax tokens for language \(lang)")
        }

        let plain = AidenSyntaxHighlighter.highlight(
            "func notCode() { return 1 }",
            language: "plaintext",
            palette: palette,
            colorScheme: .dark
        )
        XCTAssertTrue(plain.runs.allSatisfy { $0.foregroundColor == nil })
    }

    func testSyntaxHighlighterReusesSafePrefixDuringStreamingCodeBlocks() {
        let palette = AidenThemeCatalog.palette(preset: .midnight, scheme: .dark)
        let syntaxPalette = AidenSyntaxPalette(palette: palette, colorScheme: .dark)

        let step1 = "func add(_ a: Int, _ b: Int) -> Int {\n    let sum = a + b\n    return"
        let first = AidenSyntaxHighlighter.highlightIncremental(
            step1,
            language: "swift",
            syntaxPalette: syntaxPalette,
            reusing: nil
        )
        XCTAssertGreaterThan(first.safePrefixUTF8Count, 0)
        XCTAssertEqual(first.reusedPrefixBytes, 0)

        let reuse = AidenSyntaxHighlighter.ReuseState(
            source: step1,
            language: "swift",
            palette: syntaxPalette,
            safePrefixUTF8Count: first.safePrefixUTF8Count,
            safePrefixText: first.safePrefixText
        )
        let step2 = step1 + " sum\n}\n"
        let second = AidenSyntaxHighlighter.highlightIncremental(
            step2,
            language: "swift",
            syntaxPalette: syntaxPalette,
            reusing: reuse
        )
        XCTAssertEqual(second.reusedPrefixBytes, first.safePrefixUTF8Count)
        let fresh = AidenSyntaxHighlighter.highlight(
            step2,
            language: "swift",
            palette: palette,
            colorScheme: .dark
        )
        XCTAssertEqual(second.text, fresh)
    }

    func testSyntaxHighlighterHandlesCRLFUnclosedLiteralsMultiLineStringsAndBudgets() {
        let palette = AidenThemeCatalog.palette(preset: .aiden, scheme: .dark)
        let syntaxPalette = AidenSyntaxPalette.cached(palette: palette, colorScheme: .dark)

        // CRLF line endings terminate line comments and produce a safe prefix.
        let crlf = "// comment\r\nlet x = \"hi \\\"quote\\\"\"\r\nreturn x"
        let crlfResult = AidenSyntaxHighlighter.highlightWithSafePrefix(
            crlf,
            language: "swift",
            syntaxPalette: syntaxPalette
        )
        XCTAssertEqual(String(crlfResult.text.characters), crlf)
        XCTAssertGreaterThan(crlfResult.safePrefixUTF8Count, 0)
        // `let` on line 2 must still be highlighted (not swallowed by line 1 comment).
        let letRange = crlf.range(of: "let")!
        XCTAssertEqual(
            crlfResult.text[Range(letRange, in: crlfResult.text)!].foregroundColor,
            syntaxPalette.color(for: .keyword)
        )

        // Unclosed block comment and unclosed string never crash.
        let unclosed = "/* unclosed comment\nlet x = \"unclosed"
        XCTAssertEqual(
            String(AidenSyntaxHighlighter.highlight(unclosed, language: "swift", palette: palette, colorScheme: .dark).characters),
            unclosed
        )

        // Python triple-quoted multi-line string and JS backtick template string stay string-colored across newlines.
        let py = "x = \"\"\"line1\ndef not_kw:\n\"\"\"\nreturn x"
        let pyHighlighted = AidenSyntaxHighlighter.highlight(py, language: "python", palette: palette, colorScheme: .dark)
        let innerDef = py.range(of: "def")!
        XCTAssertEqual(
            pyHighlighted[Range(innerDef, in: pyHighlighted)!].foregroundColor,
            syntaxPalette.color(for: .string)
        )

        let js = "const s = `hello\nconst fake = 1\n`;\nreturn s;"
        let jsHighlighted = AidenSyntaxHighlighter.highlight(js, language: "js", palette: palette, colorScheme: .dark)
        let innerConst = js.range(of: "const fake")!
        XCTAssertEqual(
            jsHighlighted[Range(innerConst, in: jsHighlighted)!].foregroundColor,
            syntaxPalette.color(for: .string)
        )

        // Empty and >128KB blocks stay bounded and never crash.
        XCTAssertEqual(
            String(AidenSyntaxHighlighter.highlight("", language: "swift", palette: palette, colorScheme: .dark).characters),
            ""
        )
        let huge = String(repeating: "let a = 1\n", count: 15_000)
        XCTAssertEqual(
            String(AidenSyntaxHighlighter.highlight(huge, language: "swift", palette: palette, colorScheme: .dark).characters),
            huge
        )

        // Over-budget >1KB line is skipped without advancing safePrefixUTF8Count.
        let overBudgetLine = String(repeating: "a", count: 1_200) + "/*\nlet y = 1"
        let overBudgetResult = AidenSyntaxHighlighter.highlightWithSafePrefix(
            overBudgetLine,
            language: "swift",
            syntaxPalette: syntaxPalette
        )
        XCTAssertEqual(overBudgetResult.safePrefixUTF8Count, 0)
    }

    // MARK: - 3. Zero-Network Link Policy & Clean Bare URL Display

    func testCleanBareURLDisplayStripsHTTPSWwwAndTrailingRootSlashWhileKeepingHTTPExplicit() {
        XCTAssertEqual(AidenLinkPolicy.cleanBareURLDisplay("https://www.apple.com/"), "apple.com")
        XCTAssertEqual(AidenLinkPolicy.cleanBareURLDisplay("https://example.com/"), "example.com")
        XCTAssertEqual(AidenLinkPolicy.cleanBareURLDisplay("https://www.github.com/org/repo"), "github.com/org/repo")
        XCTAssertNil(AidenLinkPolicy.cleanBareURLDisplay("http://example.com/"))
        XCTAssertNil(AidenLinkPolicy.cleanBareURLDisplay("http://www.example.com"))
    }

    func testMarkdownBareURLCleanerRewritesOnlyBareHTTPSOutsideCode() {
        let input = """
        See https://www.apple.com/ and http://insecure.example.com and [Docs](https://docs.swift.org/).
        Keep `https://www.inline-code.com/` raw.

        ```sh
        curl https://www.fenced.example.com/
        ```
        """
        let cleaned = AidenMarkdownBareURLCleaner.clean(input)
        XCTAssertTrue(cleaned.contains("[apple.com](https://www.apple.com/)"))
        XCTAssertTrue(cleaned.contains("http://insecure.example.com"))
        XCTAssertFalse(cleaned.contains("[insecure.example.com]"))
        XCTAssertTrue(cleaned.contains("[Docs](https://docs.swift.org/)"))
        XCTAssertTrue(cleaned.contains("`https://www.inline-code.com/`"))
        XCTAssertTrue(cleaned.contains("curl https://www.fenced.example.com/"))

        // While streaming, an unfinished trailing bare URL stays untouched until whitespace arrives.
        let streaming = "Check https://www.exa"
        XCTAssertEqual(AidenMarkdownBareURLCleaner.clean(streaming, preservesTrailingOpenURL: true), streaming)

        // CommonMark link reference definitions keep their raw destination URL intact.
        let refDef = "See [the docs][docs].\n\n[docs]: https://example.invalid\n"
        XCTAssertEqual(AidenMarkdownBareURLCleaner.clean(refDef), refDef)

        // Markdown images, multi-line code spans, escaped backticks/brackets,
        // query strings, and trailing punctuation are handled without corruption.
        let imageLine = "![preview](https://www.example.com/pic.png)"
        XCTAssertEqual(AidenMarkdownBareURLCleaner.clean(imageLine), imageLine)

        let multiLineCodeSpan = "Inline `first line\nhttps://www.inside-span.com/\nlast line` end."
        XCTAssertEqual(AidenMarkdownBareURLCleaner.clean(multiLineCodeSpan), multiLineCodeSpan)

        let escapedBracketLink = "See [a \\[b\\]](https://www.example.com/docs)."
        XCTAssertEqual(AidenMarkdownBareURLCleaner.clean(escapedBracketLink), escapedBracketLink)

        let escapedBacktick = "Literal \\`https://www.example.com/path?a=1&b=2\\`."
        XCTAssertTrue(AidenMarkdownBareURLCleaner.clean(escapedBacktick).contains("[example.com/path?a=1&b=2](https://www.example.com/path?a=1&b=2)"))

        let punctuated = "Visit https://www.example.com/docs?q=1, then continue."
        XCTAssertEqual(
            AidenMarkdownBareURLCleaner.clean(punctuated),
            "Visit [example.com/docs?q=1](https://www.example.com/docs?q=1), then continue."
        )
    }

    func testLinkPolicyClassifiesPublicPrivateCredentialedAndInstallURLs() throws {
        let publicURLs = [
            "https://github.com/sambitcreate/aiden-agent",
            "https://docs.swift.org/swift-book/documentation/the-swift-programming-language/",
            "http://example.com/path?page=2",
        ]
        for raw in publicURLs {
            let url = try XCTUnwrap(URL(string: raw))
            XCTAssertTrue(AidenLinkPolicy.isPublicWebURL(url), raw)
            XCTAssertTrue(AidenLinkPolicy.allowsUniversalLinkProbe(url), raw)
            XCTAssertEqual(AidenLinkPolicy.actions(for: url), [.openInSafari, .copyLink, .share])
        }

        let privateOrSensitiveURLs = [
            "http://localhost:3000/app",
            "http://127.0.0.1:8080/health",
            "https://192.168.1.42/admin",
            "https://[::1]/local",
            "https://studio.local/api",
            "https://my-mac.tail1234.ts.net/remote",
            "http://intranet/wiki",
            "https://user:secret@example.com/private",
            "https://example.com/download?token=abc123",
            "https://s3.amazonaws.com/bucket/item?X-Amz-Signature=deadbeef",
        ]
        for raw in privateOrSensitiveURLs {
            let url = try XCTUnwrap(URL(string: raw))
            XCTAssertFalse(AidenLinkPolicy.isPublicWebURL(url), raw)
            XCTAssertFalse(AidenLinkPolicy.allowsUniversalLinkProbe(url), raw)
            XCTAssertEqual(AidenLinkPolicy.actions(for: url), [.openInSafari, .copyLink, .share])
        }

        let installURLs = [
            "itms://itunes.apple.com/app/id123",
            "itms-apps://apps.apple.com/app/id123",
            "itms-services://?action=download-manifest&url=https://example.com/app.plist",
        ]
        for raw in installURLs {
            let url = try XCTUnwrap(URL(string: raw))
            XCTAssertTrue(AidenLinkPolicy.isInstallLink(url), raw)
            XCTAssertFalse(AidenLinkPolicy.isPublicWebURL(url), raw)
            XCTAssertEqual(AidenLinkPolicy.actions(for: url), [])
        }
    }

    func testLinkOpenerProbesUniversalLinksOnlyForPublicURLsAndBlocksInstallSchemes() async throws {
        var calls: [(URL, Bool)] = []
        let installURL = try XCTUnwrap(URL(string: "itms-apps://apps.apple.com/app/id123"))
        let blocked = await AidenLinkOpener.open(installURL) { url, options in
            calls.append((url, (options[.universalLinksOnly] as? Bool) == true))
            return true
        }
        XCTAssertEqual(blocked, .blocked)
        XCTAssertTrue(calls.isEmpty)

        // Unsafe non-web schemes (`javascript:`, `file:`, `data:`) are also blocked outright.
        for rawUnsafe in ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,hi"] {
            let unsafeURL = try XCTUnwrap(URL(string: rawUnsafe))
            let outcome = await AidenLinkOpener.open(unsafeURL) { url, options in
                calls.append((url, (options[.universalLinksOnly] as? Bool) == true))
                return true
            }
            XCTAssertEqual(outcome, .blocked, rawUnsafe)
        }
        XCTAssertTrue(calls.isEmpty)

        // Public URL probes universalLinksOnly first, then falls back to Safari.
        let publicURL = try XCTUnwrap(URL(string: "https://github.com/apple/swift"))
        let fallbackOutcome = await AidenLinkOpener.open(publicURL) { url, options in
            let universalOnly = (options[.universalLinksOnly] as? Bool) == true
            calls.append((url, universalOnly))
            return !universalOnly
        }
        XCTAssertEqual(fallbackOutcome, .openedInSafari)
        XCTAssertEqual(calls.map(\.1), [true, false])

        // Private/tailnet URL never probes universalLinksOnly.
        calls.removeAll()
        let tailnetURL = try XCTUnwrap(URL(string: "https://mac.tail1234.ts.net/app"))
        let privateOutcome = await AidenLinkOpener.open(tailnetURL) { url, options in
            let universalOnly = (options[.universalLinksOnly] as? Bool) == true
            calls.append((url, universalOnly))
            return true
        }
        XCTAssertEqual(privateOutcome, .openedInSafari)
        XCTAssertEqual(calls.map(\.1), [false])
    }

    // MARK: - 4. Justified Natural-Aspect Image Rows & Media Dismiss Drag

    func testJustifiedImageRowsPreserveNaturalAspectCapLoneHeightAndPackRows() {
        // Lone landscape 16:9 fills column width at natural ratio.
        let landscape = AidenJustifiedImageRows(aspects: [16.0 / 9.0], width: 360)
        XCTAssertEqual(landscape.frames.count, 1)
        XCTAssertEqual(landscape.frames[0].width, 360, accuracy: 0.5)
        XCTAssertEqual(landscape.frames[0].height, 202.5, accuracy: 0.5)

        // Lone tall phone screenshot caps at 420pt and aligns trailing for user messages.
        let tall = AidenJustifiedImageRows(aspects: [9.0 / 19.5], width: 360, alignment: .trailing)
        XCTAssertEqual(tall.height, 420, accuracy: 0.5)
        XCTAssertLessThan(tall.frames[0].width, 200)
        XCTAssertEqual(tall.frames[0].maxX, 360, accuracy: 0.5)

        // Two squares share one row and fill the 360pt width with a 4pt gap.
        let pair = AidenJustifiedImageRows(aspects: [1, 1], width: 360)
        XCTAssertEqual(pair.frames.count, 2)
        XCTAssertEqual(pair.frames[0].minY, pair.frames[1].minY, accuracy: 0.1)
        XCTAssertEqual(pair.frames[1].minX - pair.frames[0].maxX, 4, accuracy: 0.1)
        XCTAssertEqual(pair.frames[1].maxX, 360, accuracy: 0.5)

        // Panorama followed by two squares puts panorama on row 0 and squares on row 1.
        let mixed = AidenJustifiedImageRows(aspects: [3.0, 1.0, 1.0], width: 360)
        XCTAssertEqual(mixed.frames[0].width, 360, accuracy: 0.5)
        XCTAssertGreaterThan(mixed.frames[1].minY, mixed.frames[0].maxY)
        XCTAssertEqual(mixed.frames[1].minY, mixed.frames[2].minY, accuracy: 0.1)

        // Overflow caps inline visible tiles at 12 with +N count.
        XCTAssertEqual(AidenJustifiedImageRows.visibleCount(for: 15), 12)
        XCTAssertEqual(AidenJustifiedImageRows.overflowCount(for: 15), 3)
        XCTAssertEqual(AidenJustifiedImageRows.overflowCount(for: 12), 0)

        // 2x2 grid outer corners assign each corner to its exact outer tile.
        let corners = AidenJustifiedImageRows.corners(aspects: [1, 1, 1, 1], width: 360)
        XCTAssertEqual(corners.count, 4)
        XCTAssertEqual(corners[0], [.layerMinXMinYCorner])
        XCTAssertEqual(corners[1], [.layerMaxXMinYCorner])
        XCTAssertEqual(corners[2], [.layerMinXMaxYCorner])
        XCTAssertEqual(corners[3], [.layerMaxXMaxYCorner])

        // Degenerate inputs (empty, invalid widths/heights, extreme/NaN/negative aspects, 20+ items).
        XCTAssertEqual(AidenJustifiedImageRows(aspects: [], width: 360).frames, [])
        XCTAssertEqual(AidenJustifiedImageRows(aspects: [1], width: 0).frames, [])
        XCTAssertEqual(AidenJustifiedImageRows(aspects: [1], width: -10).frames, [])
        XCTAssertEqual(AidenJustifiedImageRows(aspects: [1], width: .nan).frames, [])

        let fallbackHeight = AidenJustifiedImageRows(aspects: [1], width: 360, loneMaxHeight: -5)
        XCTAssertGreaterThan(fallbackHeight.height, 0)
        let extreme = AidenJustifiedImageRows(aspects: [0.01, 100, .nan, -1], width: 360)
        XCTAssertEqual(extreme.frames.count, 4)
        XCTAssertTrue(extreme.frames.allSatisfy { $0.width.isFinite && $0.height.isFinite && $0.width > 0 && $0.height > 0 })

        XCTAssertEqual(AidenJustifiedImageRows.visibleCount(for: 25), 12)
        XCTAssertEqual(AidenJustifiedImageRows.overflowCount(for: 25), 13)
    }

    func testAttachmentGalleryAndInlineMosaicExposeAccessibleLabelsAnd44ptControls() throws {
        let attachments = (1...15).map { idx in
            AidenMessageAttachment(
                id: "img-\(idx)",
                name: "Photo \(idx).png",
                mimeType: "image/png",
                kind: .image,
                size: 128
            )
        }
        let mosaicWindow = try show(
            AidenMessageImageAttachmentsView(
                attachments: attachments,
                edge: .leading,
                loadData: { _ in nil }
            )
        )
        defer { close(mosaicWindow) }
        let mosaicLabels = accessibleElements(in: mosaicWindow).compactMap(\.accessibilityLabel)
        XCTAssertTrue(mosaicLabels.contains("Image 1 of 15, Photo 1.png"))
        XCTAssertTrue(mosaicLabels.contains("Image 12 of 15, Photo 12.png, plus 3 more"))

        let galleryWindow = try show(
            AidenAttachmentGalleryView(
                attachments: Array(attachments.prefix(2)),
                initialAttachmentID: "img-1",
                loadData: { _ in nil }
            )
        )
        defer { close(galleryWindow) }
        let galleryElements = accessibleElements(in: galleryWindow)
        for label in ["Done", "Share image", "Image actions"] {
            let control = try XCTUnwrap(
                galleryElements.first { $0.accessibilityLabel == label },
                "Missing gallery control \(label)"
            )
            XCTAssertGreaterThanOrEqual(control.accessibilityFrame.width, 44 - 0.5, label)
            XCTAssertGreaterThanOrEqual(control.accessibilityFrame.height, 44 - 0.5, label)
        }
    }

    func testDarkTransparentInkDetectionDistinguishesDarkStrokesFromOpaqueAndLightImages() {
        func makeImage(opaque: Bool, strokeColor: UIColor) -> UIImage {
            let format = UIGraphicsImageRendererFormat()
            format.scale = 1
            format.opaque = opaque
            return UIGraphicsImageRenderer(size: CGSize(width: 64, height: 64), format: format).image { ctx in
                if opaque {
                    UIColor.black.setFill()
                    ctx.fill(CGRect(x: 0, y: 0, width: 64, height: 64))
                } else {
                    strokeColor.setFill()
                    ctx.fill(CGRect(x: 16, y: 16, width: 32, height: 32))
                }
            }
        }

        XCTAssertTrue(AidenAttachmentImageDecoding.hasDarkTransparentInk(makeImage(opaque: false, strokeColor: .black)))
        XCTAssertFalse(AidenAttachmentImageDecoding.hasDarkTransparentInk(makeImage(opaque: false, strokeColor: .white)))
        XCTAssertFalse(AidenAttachmentImageDecoding.hasDarkTransparentInk(makeImage(opaque: true, strokeColor: .black)))
    }

    func testMediaDismissDragThresholdsAndInterpolation() {
        let drag = AidenMediaDismissDrag(screenHeight: 800)
        XCTAssertEqual(drag.scale(at: 0), 1.0, accuracy: 0.001)
        XCTAssertEqual(drag.scale(at: 400), 0.6, accuracy: 0.001)
        XCTAssertEqual(drag.backdropAlpha(at: 0), 1.0, accuracy: 0.001)
        XCTAssertEqual(drag.backdropAlpha(at: 400), 0.0, accuracy: 0.001)

        XCTAssertTrue(AidenMediaDismissDrag.dismisses(distance: 150, velocity: 0))
        XCTAssertTrue(AidenMediaDismissDrag.dismisses(distance: 30, velocity: 1_000))
        XCTAssertFalse(AidenMediaDismissDrag.dismisses(distance: 80, velocity: 100))
        // Upward flick cancels dismiss even past distance.
        XCTAssertFalse(AidenMediaDismissDrag.dismisses(distance: 150, velocity: -400))
    }

    // MARK: - 5. Scroll-Follow Travel Gate, Instant Jump Hide & Transcript Polish

    func testStreamingScrollFollowRequires80ptUpwardFingerTravelBeforeBreaking() {
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: {})
        controller.setStreaming(true)
        XCTAssertTrue(controller.isFollowing)

        // Finger begins dragging at offsetY 1000.
        controller.handle(.userDragBegan(offsetY: 1_000))
        XCTAssertTrue(controller.isFollowing, "Touching down during streaming must not immediately break follow")

        // Small upward jitter (50pt < 80pt) keeps follow latched on.
        controller.updateMetrics(AidenChatScrollMetrics(
            distanceFromBottom: 50,
            isUserInteracting: true,
            movedAwayFromBottom: false,
            offsetY: 950,
            upwardDragTravel: 50
        ))
        XCTAssertTrue(controller.isFollowing)

        // Downward rubber-banding keeps follow latched on.
        controller.updateMetrics(AidenChatScrollMetrics(
            distanceFromBottom: 0,
            isUserInteracting: true,
            movedAwayFromBottom: false,
            offsetY: 1_020,
            upwardDragTravel: 0
        ))
        XCTAssertTrue(controller.isFollowing)

        // Releasing after a short drag keeps follow on even if streaming grew.
        controller.handle(.userScrollEnd(isAtBottom: false))
        XCTAssertTrue(controller.isFollowing)

        // Now start a deliberate upward scroll >= 80pt.
        controller.handle(.userDragBegan(offsetY: 1_000))
        controller.updateMetrics(AidenChatScrollMetrics(
            distanceFromBottom: 80,
            isUserInteracting: true,
            movedAwayFromBottom: false,
            offsetY: 920,
            upwardDragTravel: 80
        ))
        XCTAssertFalse(controller.isFollowing, "Upward finger travel >= 80pt must break streaming follow")
    }

    func testStreamingEndingMidDragDoesNotErroneouslyReArmFollowAwayFromBottom() {
        let controller = AidenTranscriptFollowController(followPause: {}, jumpButtonDelay: {})
        controller.setStreaming(true)
        controller.handle(.userDragBegan(offsetY: 1_000))
        XCTAssertTrue(controller.isFollowing)

        // Streaming ends while finger is still down, and reader is above bottom.
        controller.setStreaming(false)
        controller.updateMetrics(AidenChatScrollMetrics(
            distanceFromBottom: 240,
            isUserInteracting: true,
            movedAwayFromBottom: false,
            offsetY: 760,
            upwardDragTravel: 240
        ))
        XCTAssertFalse(controller.isFollowing)

        controller.handle(.userScrollEnd(isAtBottom: false))
        XCTAssertFalse(controller.isFollowing, "Ending a non-streaming drag away from bottom must never re-arm follow")
    }

    func testJumpButtonHidesImmediatelyOnReachingBottomWithNo150msHang() async {
        var revealWaiters: [CheckedContinuation<Void, Never>] = []
        let controller = AidenTranscriptFollowController(
            followPause: {},
            jumpButtonDelay: {
                await withCheckedContinuation { revealWaiters.append($0) }
            }
        )
        controller.handle(.userScrollBegin)
        controller.updateMetrics(AidenChatScrollMetrics(
            distanceFromBottom: 400,
            isUserInteracting: true,
            movedAwayFromBottom: false
        ))
        for _ in 0..<200 where revealWaiters.isEmpty { await Task.yield() }
        XCTAssertEqual(revealWaiters.count, 1)
        revealWaiters.removeFirst().resume()
        for _ in 0..<100 where !controller.showsJumpButton { await Task.yield() }
        XCTAssertTrue(controller.showsJumpButton)

        // Reaching bottom hides immediately on the exact synchronous call (zero delay).
        controller.updateMetrics(AidenChatScrollMetrics(
            distanceFromBottom: 4,
            isUserInteracting: true,
            movedAwayFromBottom: false
        ))
        XCTAssertFalse(controller.showsJumpButton)
    }

    func testLiveElapsedTimerGatesOnTabPresenceAndActiveScenePhase() {
        XCTAssertTrue(AidenTurnElapsed.shouldTickLiveTimer(isTabShowing: true, scenePhase: .active))
        XCTAssertFalse(AidenTurnElapsed.shouldTickLiveTimer(isTabShowing: false, scenePhase: .active))
        XCTAssertFalse(AidenTurnElapsed.shouldTickLiveTimer(isTabShowing: true, scenePhase: .inactive))
        XCTAssertFalse(AidenTurnElapsed.shouldTickLiveTimer(isTabShowing: true, scenePhase: .background))
        XCTAssertFalse(AidenTurnElapsed.shouldTickLiveTimer(isTabShowing: false, scenePhase: .background))
    }

    func testUserBubbleFoldThresholdsScaleThroughAX5AndPreserveFullVoiceOverText() throws {
        let large = AidenUserBubbleFold.Metrics(dynamicTypeSize: .large)
        let ax5 = AidenUserBubbleFold.Metrics(dynamicTypeSize: .accessibility5)
        XCTAssertGreaterThan(ax5.lineHeight, large.lineHeight)
        XCTAssertGreaterThan(ax5.limit, large.limit)
        XCTAssertGreaterThan(ax5.foldedHeight, large.foldedHeight)

        // 12 lines stays whole; 13 lines folds.
        XCTAssertFalse(AidenUserBubbleFold.folds(height: large.height(lines: 12), metrics: large))
        XCTAssertTrue(AidenUserBubbleFold.folds(height: large.height(lines: 13), metrics: large))

        let shortText = "Short prompt"
        let shortWindow = try show(
            AidenUserBubbleFoldView(accessibilityText: shortText) {
                Text(verbatim: shortText).font(.body)
            }
        )
        defer { close(shortWindow) }
        XCTAssertFalse(accessibleElements(in: shortWindow).contains { $0.accessibilityLabel == "Show More" })

        let longText = (1...20).map { "Line \($0) of a long user message that should fold cleanly." }.joined(separator: "\n")
        let longWindow = try show(
            AidenUserBubbleFoldView(accessibilityText: longText) {
                Text(verbatim: longText).font(.body).lineSpacing(AidenUserBubbleFold.lineSpacing)
            }
        )
        defer { close(longWindow) }
        let elements = accessibleElements(in: longWindow)
        let showMore = try XCTUnwrap(elements.first { $0.accessibilityLabel == "Show More" })
        XCTAssertGreaterThanOrEqual(showMore.accessibilityFrame.height, 44 - 0.5)
        // VoiceOver still receives the full un-truncated message text.
        XCTAssertTrue(elements.contains { $0.accessibilityLabel == longText })

        // Toggling Show More expands the bubble and switches the button label to Show Less.
        XCTAssertTrue(showMore.accessibilityActivate())
        RunLoop.main.run(until: Date().addingTimeInterval(0.25))
        XCTAssertTrue(accessibleElements(in: longWindow).contains { $0.accessibilityLabel == "Show Less" })

        // At AX5, Show More still renders with >= 44pt target height.
        let ax5Window = try show(
            AidenUserBubbleFoldView(accessibilityText: longText) {
                Text(verbatim: longText).font(.body).lineSpacing(AidenUserBubbleFold.lineSpacing)
            }
            .dynamicTypeSize(.accessibility5)
        )
        defer { close(ax5Window) }
        let ax5ShowMore = try XCTUnwrap(accessibleElements(in: ax5Window).first { $0.accessibilityLabel == "Show More" })
        XCTAssertGreaterThanOrEqual(ax5ShowMore.accessibilityFrame.height, 44 - 0.5)
    }

    func testTranscriptDayDividerHandlesFirstMessageOneHourPauseAndDayBoundaries() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try XCTUnwrap(TimeZone(secondsFromGMT: 0))
        let locale = Locale(identifier: "en_US_POSIX")
        let base = Date(timeIntervalSince1970: 1_780_050_000) // fixed reference timestamp
        let now = base.addingTimeInterval(3_600 * 3)

        // First message gets a day + time divider.
        let first = try XCTUnwrap(
            AidenTranscriptDayDividerPolicy.divider(
                for: base,
                after: nil,
                now: now,
                calendar: calendar,
                locale: locale
            )
        )
        XCTAssertNotNil(first.dayLabel)
        XCTAssertFalse(first.timeLabel.isEmpty)

        // 30 minutes later same day -> no divider.
        XCTAssertNil(
            AidenTranscriptDayDividerPolicy.divider(
                for: base.addingTimeInterval(30 * 60),
                after: base,
                now: now,
                calendar: calendar,
                locale: locale
            )
        )

        // 60 minutes later same day -> time-only pause divider.
        let pause = try XCTUnwrap(
            AidenTranscriptDayDividerPolicy.divider(
                for: base.addingTimeInterval(60 * 60),
                after: base,
                now: now,
                calendar: calendar,
                locale: locale
            )
        )
        XCTAssertNil(pause.dayLabel)
        XCTAssertFalse(pause.timeLabel.isEmpty)

        // Next calendar day -> day + time divider.
        let nextDay = try XCTUnwrap(calendar.date(byAdding: .day, value: 1, to: base))
        let crossed = try XCTUnwrap(
            AidenTranscriptDayDividerPolicy.divider(
                for: nextDay,
                after: base,
                now: nextDay,
                calendar: calendar,
                locale: locale
            )
        )
        XCTAssertNotNil(crossed.dayLabel)
        XCTAssertTrue(crossed.accessibilityLabel.contains(", "))
    }

    func testUserBubbleCornersPlanTightensConsecutiveInnerTrailingCorners() {
        let plan = AidenUserBubbleCorners.plan([
            .init(isQueued: false),
            .init(isQueued: false),
            .init(isQueued: false),
            nil,
            .init(isQueued: true),
            .init(isQueued: true),
        ])
        XCTAssertEqual(plan[0], AidenUserBubbleCorners(joinsAbove: false, joinsBelow: true))
        XCTAssertEqual(plan[1], AidenUserBubbleCorners(joinsAbove: true, joinsBelow: true))
        XCTAssertEqual(plan[2], AidenUserBubbleCorners(joinsAbove: true, joinsBelow: false))
        XCTAssertNil(plan[3])
        XCTAssertEqual(plan[4], AidenUserBubbleCorners(joinsAbove: false, joinsBelow: true))
        XCTAssertEqual(plan[5], AidenUserBubbleCorners(joinsAbove: true, joinsBelow: false))
        XCTAssertEqual(AidenUserBubbleCorners.tightRadius, 6)
    }

    func testReplyCopyGlyphKeepsExact44ptZeroHeightShiftAcrossStates() throws {
        let uncopiedHost = UIHostingController(rootView: AnyView(
            AidenReplyCopyGlyph(copied: false, onTap: {}).environment(AidenHapticCenter())
        ))
        let copiedHost = UIHostingController(rootView: AnyView(
            AidenReplyCopyGlyph(copied: true, onTap: {}).environment(AidenHapticCenter())
        ))
        let sizeUncopied = uncopiedHost.sizeThatFits(in: CGSize(width: 100, height: 100))
        let sizeCopied = copiedHost.sizeThatFits(in: CGSize(width: 100, height: 100))
        XCTAssertGreaterThanOrEqual(sizeUncopied.width, 44)
        XCTAssertGreaterThanOrEqual(sizeUncopied.height, 44)
        XCTAssertEqual(sizeUncopied.height, sizeCopied.height, accuracy: 0.001)

        let uncopiedWindow = try show(AidenReplyCopyGlyph(copied: false, onTap: {}))
        defer { close(uncopiedWindow) }
        XCTAssertTrue(accessibleElements(in: uncopiedWindow).contains { $0.accessibilityLabel == "Copy response" })

        let copiedWindow = try show(AidenReplyCopyGlyph(copied: true, onTap: {}))
        defer { close(copiedWindow) }
        XCTAssertTrue(accessibleElements(in: copiedWindow).contains { $0.accessibilityLabel == "Copied" })
    }

    func testSendScrollGlidesSmoothlyEvenWhileStreamingAndSnapsUnderReduceMotion() async {
        XCTAssertNotNil(AidenChatScrollPolicy.sendScrollAnimation(reduceMotion: false))
        XCTAssertNil(AidenChatScrollPolicy.sendScrollAnimation(reduceMotion: true))

        let controller = AidenTranscriptFollowController(
            followPause: {},
            jumpButtonDelay: {},
            animationSettle: {}
        )
        controller.setStreaming(true)
        controller.handle(.userScrollBegin)
        controller.handle(.userScrollEnd(isAtBottom: false))
        XCTAssertFalse(controller.isFollowing)

        var receivedAnimations: [Bool] = []
        await controller.scheduleSendScroll(reduceMotion: false) { animation in
            receivedAnimations.append(animation != nil)
            controller.updateMetrics(AidenChatScrollMetrics(
                distanceFromBottom: 0,
                isUserInteracting: false,
                movedAwayFromBottom: false
            ))
        }.value
        XCTAssertTrue(controller.isFollowing)
        XCTAssertEqual(receivedAnimations, [true], "Send scroll should glide smoothly even while streaming")

        receivedAnimations.removeAll()
        await controller.scheduleSendScroll(reduceMotion: true) { animation in
            receivedAnimations.append(animation != nil)
        }.value
        XCTAssertEqual(receivedAnimations, [false], "Reduce Motion snaps send scroll without animation")
    }

    func testSendArrivalTrackerAndSendLiftChoreography() {
        var clock: TimeInterval = 50.0
        let tracker = AidenSendArrivalTracker(window: 0.6, now: { clock })

        XCTAssertFalse(tracker.shouldAnimate("historical-msg"))
        tracker.markSent("msg-1")
        XCTAssertTrue(tracker.shouldAnimate("msg-1"))

        clock = 50.5
        XCTAssertTrue(tracker.shouldAnimate("msg-1"))

        clock = 50.7
        XCTAssertFalse(tracker.shouldAnimate("msg-1"), "Expired arrival window must stop animating")

        tracker.markSent("msg-2")
        tracker.complete("msg-2")
        XCTAssertFalse(tracker.shouldAnimate("msg-2"))

        var lift = AidenSendLift(enabled: true)
        let first = lift.step(gap: 24, elapsed: 0.01)
        XCTAssertGreaterThan(first, 24)
        XCTAssertTrue(lift.isLifting)
        // At elapsed == hold (0.3s) release begins smoothly with no step discontinuity.
        _ = lift.step(gap: 24, elapsed: 0.30)
        let midRelease = lift.step(gap: 24, elapsed: 0.38)
        XCTAssertLessThan(midRelease, first)
        let finished = lift.step(gap: 0, elapsed: 0.50)
        XCTAssertEqual(finished, 0, accuracy: 0.001)
        XCTAssertEqual(lift.phase, .off)
    }

    func testUserBubbleWidthLayoutProportionalWidthAndStackSpacing() throws {
        XCTAssertEqual(AidenUserBubbleCorners.stackSpacing, 4)
        let longBubble = String(repeating: "A trailing bubble word ", count: 20)
        let host = UIHostingController(rootView: AnyView(
            AidenUserBubbleWidthLayout(fraction: 0.8) {
                Text(verbatim: longBubble)
                    .font(.body)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(width: 300)
        ))
        let fitted = host.sizeThatFits(in: CGSize(width: 300, height: 10_000))
        XCTAssertEqual(fitted.width, 300, accuracy: 0.5)
        XCTAssertGreaterThan(fitted.height, 40)
    }

    // MARK: - Hosting helpers

    private func show(_ view: some View) throws -> UIWindow {
        func connectedScene() -> UIWindowScene? {
            UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first
        }
        let deadline = Date().addingTimeInterval(10)
        while connectedScene() == nil, Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.01))
        }
        let scene = try XCTUnwrap(connectedScene())
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 390, height: 800)
        let host = UIHostingController(rootView: AnyView(view.environment(AidenHapticCenter())))
        let wrapper = UIViewController()
        wrapper.addChild(host)
        wrapper.view.addSubview(host.view)
        host.view.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            host.view.leadingAnchor.constraint(equalTo: wrapper.view.leadingAnchor, constant: 16),
            host.view.trailingAnchor.constraint(equalTo: wrapper.view.trailingAnchor, constant: -16),
            host.view.topAnchor.constraint(equalTo: wrapper.view.safeAreaLayoutGuide.topAnchor, constant: 20),
        ])
        host.didMove(toParent: wrapper)
        window.rootViewController = wrapper
        window.makeKeyAndVisible()
        RunLoop.main.run(until: Date().addingTimeInterval(0.25))
        return window
    }

    private func close(_ window: UIWindow) {
        window.isHidden = true
        window.rootViewController = nil
    }

    private func accessibleElements(in root: NSObject) -> [NSObject] {
        var found: [NSObject] = []
        func walk(_ object: NSObject) {
            if object.isAccessibilityElement {
                found.append(object)
                return
            }
            if let elements = object.accessibilityElements {
                elements.compactMap { $0 as? NSObject }.forEach(walk)
            }
            (object as? UIView)?.subviews.forEach(walk)
        }
        walk(root)
        return found
    }
}
