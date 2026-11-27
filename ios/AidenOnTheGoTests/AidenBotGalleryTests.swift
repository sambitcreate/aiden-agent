import SwiftUI
import XCTest
@testable import AidenOnTheGo

/// What the Bots gallery and the top of a Bot's chat say.
final class AidenBotGalleryTests: XCTestCase {
    private var calendar: Calendar {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "America/Los_Angeles")!
        return calendar
    }

    private let locale = Locale(identifier: "en_US")

    private func date(_ raw: String) -> Date {
        AidenRemoteTimestamp(rawValue: raw)!.date
    }

    /// The shortened clock may use a narrow no-break space before AM/PM.
    private func plain(_ text: String) -> String {
        text.replacingOccurrences(of: "\u{202F}", with: " ")
    }

    private func message(_ id: String, at raw: String?) -> AidenBotSessionEntry {
        .message(AidenBotSessionMessage(
            id: id, role: .assistant, text: "Hi", createdAt: raw.flatMap(AidenRemoteTimestamp.init(rawValue:)),
            label: nil, interrupted: false
        ))
    }

    // MARK: Chat intro

    func testIntroSubtitleNamesTheMachineAndMemoryOnlyWhenKnown() {
        XCTAssertEqual(
            AidenBotIntroCopy.subtitle(machine: "Studio Mac", remembers: true),
            "Runs on Studio Mac · Remembers what you tell it"
        )
        XCTAssertEqual(AidenBotIntroCopy.subtitle(machine: "Studio Mac", remembers: false), "Runs on Studio Mac")
        XCTAssertEqual(AidenBotIntroCopy.subtitle(machine: "  ", remembers: true), "Remembers what you tell it")
        XCTAssertNil(AidenBotIntroCopy.subtitle(machine: nil, remembers: false))
    }

    func testIntroTimestampSaysTodayYesterdayOrTheDate() {
        let now = date("2026-11-27T20:00:00.000Z") // 12:00 PM on Nov 27 in Los Angeles
        XCTAssertEqual(
            plain(AidenBotIntroCopy.timestamp(date("2026-11-27T17:41:00.000Z"), now: now, calendar: calendar, locale: locale)),
            "Today 9:41 AM"
        )
        XCTAssertEqual(
            plain(AidenBotIntroCopy.timestamp(date("2026-11-26T17:41:00.000Z"), now: now, calendar: calendar, locale: locale)),
            "Yesterday 9:41 AM"
        )
        XCTAssertEqual(
            plain(AidenBotIntroCopy.timestamp(date("2026-11-20T17:41:00.000Z"), now: now, calendar: calendar, locale: locale)),
            "Nov 20, 9:41 AM"
        )
        XCTAssertEqual(
            plain(AidenBotIntroCopy.timestamp(date("2025-11-20T17:41:00.000Z"), now: now, calendar: calendar, locale: locale)),
            "Nov 20, 2025, 9:41 AM"
        )
    }

    func testConversationStartsAtTheFirstDatedMessage() {
        let entries: [AidenBotSessionEntry] = [
            .memoryUpdate(id: "u0", createdAt: AidenRemoteTimestamp(rawValue: "2026-11-27T16:00:00.000Z")),
            message("m0", at: nil),
            message("m1", at: "2026-11-27T17:41:00.000Z"),
            message("m2", at: "2026-11-27T18:00:00.000Z"),
        ]
        XCTAssertEqual(AidenBotIntroCopy.startedAt(entries), date("2026-11-27T17:41:00.000Z"))
        XCTAssertNil(AidenBotIntroCopy.startedAt([message("m0", at: nil)]), "a Mac that sends no times shows none")
        XCTAssertNil(AidenBotIntroCopy.startedAt([]))
    }

    func testComposerPlaceholderAddressesTheBot() {
        XCTAssertEqual(AidenBotIntroCopy.composerPlaceholder(name: "Scout"), "Message Scout")
        XCTAssertEqual(AidenBotIntroCopy.composerPlaceholder(name: " "), "Message")
        XCTAssertEqual(AidenBotIntroCopy.composerPlaceholder(name: nil), "Message")
    }

    func testIntroAvatarStaysWithinItsBoundsAtEveryTextSize() {
        XCTAssertEqual(AidenBotIntroHeader<EmptyView>.avatarSide(scaled: 40), 56)
        XCTAssertEqual(AidenBotIntroHeader<EmptyView>.avatarSide(scaled: 72), 72)
        XCTAssertEqual(AidenBotIntroHeader<EmptyView>.avatarSide(scaled: 200), 112)
    }

    // MARK: Routine suggestions

    private func proposal(_ status: AidenBotRoutineProposalStatus) throws -> AidenBotRoutineProposalCard {
        var json: [String: Any] = [
            "type": "routine_proposal", "id": "e1", "proposalId": "0b9e2c4d-1a3f-4e5b-8c7d-6f5e4d3c2b1a", "name": "Weekly meal plan",
            "prompt": "Plan the week's meals.", "label": "Sundays at 9:00 AM", "status": status.rawValue,
        ]
        if status == .accepted { json["routineId"] = "task_9" }
        let entry = try AidenRemoteJSONDecoder.decode(AidenBotSessionEntry.self, from: JSONSerialization.data(withJSONObject: json))
        var card: AidenBotRoutineProposalCard?
        if case let .routineProposal(decoded) = entry { card = decoded }
        return try XCTUnwrap(card, "a routine_proposal entry decodes as a suggestion card")
    }

    func testRoutineSuggestionOffersTurnOnOnlyWhileAnswerable() throws {
        XCTAssertEqual(AidenBotRoutineProposalPresentation(try proposal(.pending), canRespond: true), .offer)
        XCTAssertEqual(AidenBotRoutineProposalPresentation(try proposal(.pending), canRespond: false), .readOnly)
        XCTAssertEqual(
            AidenBotRoutineProposalPresentation(try proposal(.accepted), canRespond: false),
            .receipt(symbol: "calendar.badge.checkmark", text: "Weekly meal plan turned on · Sundays at 9:00 AM")
        )
        XCTAssertEqual(
            AidenBotRoutineProposalPresentation(try proposal(.dismissed), canRespond: true),
            .receipt(symbol: "calendar", text: "Weekly meal plan not added")
        )
    }

    // MARK: Gallery

    func testGallerySubtitleCountsBotsOnTheirMachines() {
        XCTAssertEqual(AidenBotGalleryCopy.subtitle(botCount: 3, machines: ["Studio Mac"]), "3 Bots on Studio Mac")
        XCTAssertEqual(AidenBotGalleryCopy.subtitle(botCount: 1, machines: ["Studio Mac"]), "1 Bot on Studio Mac")
        XCTAssertEqual(
            AidenBotGalleryCopy.subtitle(botCount: 5, machines: ["Studio Mac", "MacBook Air"]),
            "5 Bots on 2 computers"
        )
        XCTAssertEqual(AidenBotGalleryCopy.subtitle(botCount: 4, machines: ["Studio Mac", "Studio Mac"]), "4 Bots on Studio Mac")
        XCTAssertEqual(AidenBotGalleryCopy.subtitle(botCount: 2, machines: [""]), "2 Bots")
        XCTAssertNil(AidenBotGalleryCopy.subtitle(botCount: 0, machines: ["Studio Mac"]), "an empty gallery has no count")
    }

    func testGalleryFallsToOneColumnAtAccessibilitySizes() {
        XCTAssertEqual(AidenBotGalleryLayout.columnCount(isAccessibilitySize: false), 2)
        XCTAssertEqual(AidenBotGalleryLayout.columnCount(isAccessibilitySize: true), 1)
    }

    /// A tile's summary is small secondary text on the Bot's wash, so the
    /// wash it asks for keeps that text at 4.5:1 too, wherever the plain page does.
    func testTileWashKeepsTheSummaryReadableInEveryThemeAndColour() {
        for preset in AidenThemePresetID.allCases {
            for scheme in [ColorScheme.light, .dark] {
                let palette = AidenThemeCatalog.palette(preset: preset, scheme: scheme)
                guard Color.contrastRatio(palette.secondaryHex, palette.canvasHex) >= 4.5 else { continue }
                for color in AidenBotAvatarColor.allCases {
                    let wash = AidenBotTint.washHex(
                        color, palette: palette, isDark: scheme == .dark, secondaryContrast: 4.5
                    )
                    let label = "\(preset)/\(scheme)/\(color)"
                    XCTAssertGreaterThanOrEqual(Color.contrastRatio(palette.secondaryHex, wash), 4.5, label)
                    XCTAssertGreaterThanOrEqual(Color.contrastRatio(palette.foregroundHex, wash), 4.5, label)
                }
            }
        }
    }

    // MARK: Demo

    #if DEBUG
    /// The Bot UX demo answers with what a real Mac sends: its four presets,
    /// one already made into the demo Bot, and a chat whose suggestion and
    /// memory line decode with the real models and can be answered.
    @MainActor
    func testBotUXDemoServesThePresetsAndASuggestionThePhoneCanAnswer() async throws {
        let responder = AidenDemoResponder()
        let coordinator = AidenDemoHosts.coordinator(.one, responder: responder)
        let installation = try XCTUnwrap(coordinator.installationStore.installations.first)
        let client = AidenRemoteClient(endpoint: installation.endpoint, credential: "demo-test-credential", session: responder.session)
        let listed = try await client.bots()
        let botId = try XCTUnwrap(listed.bots.first?.id, "the demo Mac has a Bot")
        AidenDemoBotUX.register(instanceId: installation.instanceId, botId: botId, responder: responder)

        let presets = try await client.botPresets()
        XCTAssertEqual(presets.map(\.name), ["Chief of Staff", "Meal Planner", "Inbox Helper", "Researcher"])
        XCTAssertEqual(presets.first { $0.template?.existingBotId == botId }?.id, "chief-of-staff")

        let entries = try AidenDemoBotUX.entries(now: Date()).map {
            try AidenRemoteJSONDecoder.decode(AidenBotSessionEntry.self, from: JSONSerialization.data(withJSONObject: $0))
        }
        let proposal = try XCTUnwrap(entries.lazy.compactMap { entry -> AidenBotRoutineProposalCard? in
            if case let .routineProposal(card) = entry { return card }
            return nil
        }.first)
        XCTAssertEqual(AidenBotRoutineProposalPresentation(proposal, canRespond: true), .offer)
        XCTAssertTrue(entries.contains { if case .memoryUpdate = $0 { return true } else { return false } })

        let answer = try await client.respondToBotRoutineProposal(
            botId: botId,
            proposalId: proposal.proposalId,
            request: AidenBotRoutineProposalRespondRequest(decision: .accept),
            idempotencyKey: UUID()
        )
        XCTAssertEqual(answer.status, AidenBotRoutineProposalStatus.accepted)
    }
    #endif
}
