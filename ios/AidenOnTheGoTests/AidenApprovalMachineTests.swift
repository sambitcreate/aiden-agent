import XCTest
@testable import AidenOnTheGo

/// Calls a fake computer holds until the test answers them, in any order.
@MainActor
final class AidenHeldCalls<Value: Sendable> {
    private var waiting: [Int: CheckedContinuation<Value, Error>] = [:]
    private(set) var count = 0

    func call() async throws -> Value {
        let index = count
        count += 1
        return try await withCheckedThrowingContinuation { waiting[index] = $0 }
    }

    /// Waits until `number` calls have arrived.
    func arrived(_ number: Int, file: StaticString = #filePath, line: UInt = #line) async {
        for _ in 0..<2_000 where count < number { await Task.yield() }
        for _ in 0..<200 where count < number { try? await Task.sleep(for: .milliseconds(5)) }
        if count < number { XCTFail("Only \(count) of \(number) calls arrived", file: file, line: line) }
    }

    func answer(_ index: Int, _ value: Value) { waiting.removeValue(forKey: index)?.resume(returning: value) }
    func refuse(_ index: Int, _ error: Error = URLError(.networkConnectionLost)) {
        waiting.removeValue(forKey: index)?.resume(throwing: error)
    }
}

@MainActor
private final class HeldApprovals: AidenApprovalSettingsTransport {
    let modeReads = AidenHeldCalls<AidenApprovalModeView>()
    let modeWrites = AidenHeldCalls<AidenApprovalModeView>()
    let ruleReads = AidenHeldCalls<AidenApprovalRulesView>()
    let pickerReads = AidenHeldCalls<AidenApprovalRulePicker>()
    let writes = AidenHeldCalls<AidenApprovalRulesView>()

    func approvalMode() async throws -> AidenApprovalModeView { try await modeReads.call() }
    func setApprovalMode(_ mode: AidenApprovalMode) async throws -> AidenApprovalModeView { try await modeWrites.call() }
    func approvalRules() async throws -> AidenApprovalRulesView { try await ruleReads.call() }
    func approvalRulePicker() async throws -> AidenApprovalRulePicker { try await pickerReads.call() }
    func addApprovalRule(_ request: AidenApprovalRuleAddRequest) async throws -> AidenApprovalRulesView { try await writes.call() }
    func changeApprovalRule(_ request: AidenApprovalRuleChangeRequest) async throws -> AidenApprovalRulesView { try await writes.call() }
    func removeApprovalRule(_ request: AidenApprovalRuleRemoveRequest) async throws -> AidenApprovalRulesView { try await writes.call() }
}

/// The Approvals page: its mode, its rules and what a rule can be about, when
/// reads and writes overlap, fail or are given up.
@MainActor
final class AidenApprovalMachineTests: XCTestCase {
    private func row(_ id: String, _ group: AidenApprovalRuleGroup = .allow) throws -> AidenApprovalRuleRow {
        let json: [String: Any] = [
            "ref": ["id": id], "group": group.rawValue, "title": id, "kind": "Tool",
            "scope": ["kind": "mac"], "decisions": ["allow", "ask", "block"],
        ]
        return try JSONDecoder().decode(AidenApprovalRuleRow.self, from: JSONSerialization.data(withJSONObject: json))
    }

    private func page(_ rows: AidenApprovalRuleRow...) -> AidenApprovalRulesView {
        AidenApprovalRulesView(rows: rows, unreadable: false)
    }

    private func picker() throws -> AidenApprovalRulePicker {
        try JSONDecoder().decode(AidenApprovalRulePicker.self, from: Data(#"{"options":[{"target":{"id":"t"},"label":"Send email","group":"Gmail"}]}"#.utf8))
    }

    private func view(_ mode: AidenApprovalMode) -> AidenApprovalModeView {
        AidenApprovalModeView(mode: mode, autoAvailable: true)
    }

    private func missing() throws -> Error {
        let body = try JSONDecoder().decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(#"{"code":"not_found","message":"Gone.","requestId":"r","retryable":false}"#.utf8)
        )
        return AidenRemoteClientError.server(statusCode: 404, body: body)
    }

    /// The page as it stands after its first read.
    private func loaded(_ rules: AidenApprovalRulesView) async -> (AidenApprovalSettingsModel, HeldApprovals) {
        let computer = HeldApprovals()
        let model = AidenApprovalSettingsModel(transport: computer)
        let load = Task { await model.load() }
        await computer.modeReads.arrived(1)
        await computer.ruleReads.arrived(1)
        computer.modeReads.answer(0, view(.ask))
        computer.ruleReads.answer(0, rules)
        await load.value
        return (model, computer)
    }

    // MARK: Mode

    func testARefusedModeGoesBackAndSaysSo() async throws {
        let (model, computer) = await loaded(page())
        let choice = Task { await model.setMode(.never) }
        await computer.modeWrites.arrived(1)
        XCTAssertEqual(model.mode?.mode, .never, "The choice shows at once")
        XCTAssertTrue(model.isSavingMode)
        computer.modeWrites.refuse(0)
        let changed = await choice.value
        XCTAssertFalse(changed)
        XCTAssertEqual(model.mode?.mode, .ask)
        XCTAssertFalse(model.isSavingMode)
        XCTAssertEqual(model.errorMessage, "Couldn’t change approvals.")
    }

    // MARK: Rules

    func testAnAnswerKeepsALaterChangeThatIsStillOut() async throws {
        let first = try row("first"), second = try row("second")
        let (model, computer) = await loaded(page(first, second))
        let one = Task { await model.change(first, to: .block) }
        await computer.writes.arrived(1)
        let two = Task { await model.change(second, to: .ask) }
        await computer.writes.arrived(2)
        var answer = page(first, second)
        answer.rows[0].group = .block
        computer.writes.answer(0, answer)
        _ = await one.value
        XCTAssertEqual(model.rows(in: .ask).map(\.title), ["second"], "The newer move stays on screen")
        answer.rows[1].group = .ask
        computer.writes.answer(1, answer)
        _ = await two.value
        XCTAssertEqual(model.rules, answer)
    }

    func testARuleThatIsGoneWhenChangedLeavesThePageAndThePageIsReadAgain() async throws {
        let first = try row("first"), second = try row("second")
        let (model, computer) = await loaded(page(first, second))
        let change = Task { await model.change(first, to: .ask) }
        await computer.writes.arrived(1)
        computer.writes.refuse(0, try missing())
        await computer.ruleReads.arrived(2)
        XCTAssertEqual(model.rules, page(second))
        XCTAssertTrue(model.busyRefs.contains(first.ref), "Busy until the page has been read again")
        computer.ruleReads.answer(1, page(second))
        let changed = await change.value
        XCTAssertFalse(changed)
        XCTAssertTrue(model.busyRefs.isEmpty)
        XCTAssertNil(model.errorMessage)
    }

    func testAnAddedRuleAppearsOnlyInTheComputersAnswer() async throws {
        let added = try row("added", .ask)
        let option = try picker().options[0]
        let (model, computer) = await loaded(page())
        let add = Task { await model.add(option, decision: .ask) }
        await computer.writes.arrived(1)
        XCTAssertTrue(model.isAdding)
        XCTAssertEqual(model.rules, page())
        computer.writes.answer(0, page(added))
        let worked = await add.value
        XCTAssertTrue(worked)
        XCTAssertFalse(model.isAdding)
        XCTAssertEqual(model.rules, page(added))
    }
}
