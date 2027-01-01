import Foundation
import Observation

/// Contract revision 61 (`approvals:settings`): the routes the Approvals page reads and writes.
protocol AidenApprovalSettingsTransport: Sendable {
    func approvalMode() async throws -> AidenApprovalModeView
    func setApprovalMode(_ mode: AidenApprovalMode) async throws -> AidenApprovalModeView
    func approvalRules() async throws -> AidenApprovalRulesView
    func approvalRulePicker() async throws -> AidenApprovalRulePicker
    func addApprovalRule(_ request: AidenApprovalRuleAddRequest) async throws -> AidenApprovalRulesView
    func changeApprovalRule(_ request: AidenApprovalRuleChangeRequest) async throws -> AidenApprovalRulesView
    func removeApprovalRule(_ request: AidenApprovalRuleRemoveRequest) async throws -> AidenApprovalRulesView
}

extension AidenRemoteClient: AidenApprovalSettingsTransport {}

enum AidenApprovalSettingsCopy {
    static func title(_ mode: AidenApprovalMode) -> String {
        switch mode {
        case .auto: "Auto"
        case .ask: "Ask"
        case .never: "Never ask"
        }
    }

    /// The Mac's one-line helper for each mode.
    static func help(_ mode: AidenApprovalMode) -> String {
        switch mode {
        case .auto: "A model approves routine actions and asks you about the rest."
        case .ask: "Asks before sending, spending or changing anything."
        case .never: "Runs commands on your computer, changes files, uses Computer Use and goes ahead with purchases without asking. Passwords and codes still come to you, and your block rules, hand-off rules and approval hooks apply."
        }
    }

    static let autoUnavailable = "Auto needs an approval model. Choose one on your computer."

    static func groupTitle(_ group: AidenApprovalRuleGroup) -> String {
        switch group {
        case .allow: "Always allow"
        case .ask: "Always ask"
        case .block: "Blocked"
        case .mac: "Allowed on your computer"
        }
    }

    /// The line under a rule: what happens, what it's about, and where it holds.
    static func line(_ row: AidenApprovalRuleRow) -> String {
        [
            row.group == .mac ? nil : groupTitle(row.group),
            row.kind,
            scope(row),
            row.handOff?.on == true ? "Hands the step to you" : nil,
        ].compactMap { $0 }.joined(separator: " · ")
    }

    /// What a new rule will do, said before it's added.
    static func outcome(_ decision: AidenApprovalRuleDecision, for option: AidenApprovalRulePickerOption) -> String {
        switch decision {
        case .allow: "\(option.label) goes ahead without asking, in every Bot and workspace."
        case .ask: "Aiden asks each time before \(option.label), in every Bot and workspace."
        case .block: "\(option.label) is stopped in every mode, in every Bot and workspace."
        }
    }

    static func decisionTitle(_ decision: AidenApprovalRuleDecision) -> String {
        switch decision {
        case .allow: "Allow"
        case .ask: "Ask me"
        case .block: "Block"
        }
    }

    static func scope(_ row: AidenApprovalRuleRow) -> String {
        switch row.scope.kind {
        case .mac: "Every Bot and workspace"
        case .workspace: "Only in \(row.scope.label ?? "a workspace")"
        case .bot: "Only for \(row.scope.label ?? "a Bot")"
        case .chat: "\(row.scope.label ?? "A Bot") · one chat"
        }
    }

    static let unreadable = "Aiden couldn’t read your rules. Fix them on your computer, then try again."
    static let failed = "That didn’t reach your computer. Please try again."
}

/// The Approvals page: the Mac's approval mode and its rules. Every change
/// shows at once and goes back if the Mac refuses it (R18). `ref` and
/// `target` are sent back exactly as the Mac gave them.
@MainActor
@Observable
final class AidenApprovalSettingsModel {
    private(set) var mode: AidenApprovalModeView?
    private(set) var rules: AidenApprovalRulesView?
    private(set) var picker: AidenApprovalRulePicker?
    private(set) var isLoading = false
    private(set) var isSavingMode = false
    private(set) var isAdding = false
    /// Rows with a change on its way, by `ref`, until the page is settled again.
    private(set) var busyRefs: Set<AidenOpaqueJSON> = []
    /// Why each thing didn't work. One that works later clears only its own.
    private(set) var loadFailure: String?
    private(set) var modeFailure: String?
    private(set) var ruleFailure: String?
    /// These two show in the Add rule sheet, which covers the page.
    private(set) var pickerFailure: String?
    private(set) var addFailure: String?
    private(set) var isLoadingPicker = false

    /// The one line the page shows when something didn't work.
    var errorMessage: String? { modeFailure ?? ruleFailure ?? loadFailure }

    @ObservationIgnored private let transport: any AidenApprovalSettingsTransport
    @ObservationIgnored private var modeMachine = AidenApprovalModeMachine()
    @ObservationIgnored private var rulesMachine = AidenApprovalRulesMachine()
    @ObservationIgnored private var choices = AidenReadPhase<AidenApprovalRulePicker>()
    @ObservationIgnored private var loads = 0

    init(transport: any AidenApprovalSettingsTransport) {
        self.transport = transport
    }

    /// Auto can be picked only when the Mac has a usable approval model.
    var canPickAuto: Bool { mode?.autoAvailable == true }

    /// The rules in the computer's order, so one that changes stays where it is.
    var decided: [AidenApprovalRuleRow] { rules?.rows.filter { $0.group != .mac } ?? [] }

    func rows(in group: AidenApprovalRuleGroup) -> [AidenApprovalRuleRow] {
        rules?.rows.filter { $0.group == group } ?? []
    }

    // MARK: Reading

    func load() async {
        loads += 1
        let latest = loads
        isLoading = true
        async let modeRead = readMode()
        async let rulesRead = readRules()
        let results = await [modeRead, rulesRead]
        guard latest == loads else { return }
        isLoading = false
        if results.contains(.failed) {
            loadFailure = "Aiden couldn’t read your approvals. Please try again."
        } else if !results.contains(.cancelled) {
            loadFailure = nil
        }
    }

    private enum ReadResult { case read, failed, cancelled }

    private func readMode() async -> ReadResult {
        for case .read(let token) in send(mode: .load) {
            do {
                send(mode: .loaded(token, try await transport.approvalMode()))
            } catch {
                // A choice made meanwhile took over, so this read no longer matters.
                let isOver = aidenIsCancellation(error) || !modeMachine.isReading(token)
                send(mode: isOver ? .loadCancelled(token) : .loadFailed(token))
                return isOver ? .cancelled : .failed
            }
        }
        return .read
    }

    private func readRules() async -> ReadResult {
        await run(send(rules: .load))
    }

    /// Runs what the rules machine asks for. A change answers through `write`.
    @discardableResult
    private func run(_ effects: [AidenApprovalRulesMachine.Effect]) async -> ReadResult {
        for case .read(let token) in effects {
            do {
                send(rules: .loaded(token, try await transport.approvalRules()))
            } catch {
                let isOver = aidenIsCancellation(error) || !rulesMachine.isReading(token)
                send(rules: .loadFailed(token))
                return isOver ? .cancelled : .failed
            }
        }
        return .read
    }

    @discardableResult
    private func send(mode event: AidenApprovalModeMachine.Event) -> [AidenApprovalModeMachine.Effect] {
        let effects = modeMachine.handle(event)
        if mode != modeMachine.shown { mode = modeMachine.shown }
        if isSavingMode != modeMachine.isSaving { isSavingMode = modeMachine.isSaving }
        return effects
    }

    @discardableResult
    private func send(rules event: AidenApprovalRulesMachine.Event) -> [AidenApprovalRulesMachine.Effect] {
        let effects = rulesMachine.handle(event)
        if rules != rulesMachine.shown { rules = rulesMachine.shown }
        return effects
    }

    // MARK: Changing

    @discardableResult
    func setMode(_ next: AidenApprovalMode) async -> Bool {
        guard let current = mode, current.mode != next, !isSavingMode, next != .auto || current.autoAvailable else { return false }
        for case .save(let token, let wanted) in send(mode: .choose(next)) {
            modeFailure = nil
            do {
                send(mode: .saved(token, try await transport.setApprovalMode(wanted)))
                return true
            } catch {
                send(mode: .refused(token))
                if !aidenIsCancellation(error) { modeFailure = "Couldn’t change approvals." }
            }
        }
        return false
    }

    /// Moves a row to Allow, Ask or Block, as far as the row offers.
    @discardableResult
    func change(_ row: AidenApprovalRuleRow, to decision: AidenApprovalRuleDecision) async -> Bool {
        guard row.decisions.contains(decision), canChange(row) else { return false }
        return await write(.move(row.ref, Self.group(for: decision)), failure: "Couldn’t change that rule.") { [transport] in
            try await transport.changeApprovalRule(AidenApprovalRuleChangeRequest(ref: row.ref, decision: decision))
        }
    }

    @discardableResult
    func remove(_ row: AidenApprovalRuleRow) async -> Bool {
        guard canChange(row) else { return false }
        return await write(.remove(row.ref), failure: "Couldn’t remove that rule.") { [transport] in
            try await transport.removeApprovalRule(AidenApprovalRuleRemoveRequest(ref: row.ref))
        }
    }

    private func canChange(_ row: AidenApprovalRuleRow) -> Bool {
        guard let rules, !rules.unreadable, !busyRefs.contains(row.ref) else { return false }
        return rules.rows.contains { $0.ref == row.ref }
    }

    /// Reads what a rule can be about. What it last said stays through a failure.
    func loadPicker() async {
        let token = choices.begin()
        publishPicker()
        do {
            choices.finish(token, try await transport.approvalRulePicker())
        } catch {
            if aidenIsCancellation(error) { choices.cancel(token) } else { choices.fail(token, "Couldn’t load what a rule can be about.") }
        }
        publishPicker()
    }

    private func publishPicker() {
        if picker != choices.value { picker = choices.value }
        if pickerFailure != choices.failure { pickerFailure = choices.failure }
        if isLoadingPicker != choices.isLoading { isLoadingPicker = choices.isLoading }
    }

    /// The Add rule sheet starts again without the last try's failure.
    func beginAdding() { addFailure = nil }

    /// Adds a rule for a picker option. The new row appears once the Mac
    /// returns the page.
    @discardableResult
    func add(_ option: AidenApprovalRulePickerOption, decision: AidenApprovalRuleDecision) async -> Bool {
        guard !isAdding, rules?.unreadable != true else { return false }
        isAdding = true
        defer { isAdding = false }
        return await write(.add, failure: "Couldn’t add that rule.") { [transport] in
            try await transport.addApprovalRule(AidenApprovalRuleAddRequest(target: option.target, decision: decision))
        }
    }

    private func write(
        _ edit: AidenApprovalRulesMachine.Edit,
        failure: String,
        send request: @escaping @Sendable () async throws -> AidenApprovalRulesView
    ) async -> Bool {
        if let ref = edit.ref { busyRefs.insert(ref) }
        defer { if let ref = edit.ref { busyRefs.remove(ref) } }
        for case .send(let id, _) in send(rules: .change(edit)) {
            say(nil, about: edit)
            do {
                await run(send(rules: .answered(id, try await request())))
                return true
            } catch AidenRemoteClientError.server(404, _) where edit.ref != nil {
                // The rule is gone on the Mac: it stays gone here.
                await run(send(rules: .gone(id)))
                if case .remove = edit { return true }
            } catch {
                let isOver = aidenIsCancellation(error)
                if !isOver { say(message(for: error, fallback: failure), about: edit) }
                await run(send(rules: isOver ? .cancelled(id) : .refused(id)))
            }
        }
        return false
    }

    private func say(_ failure: String?, about edit: AidenApprovalRulesMachine.Edit) {
        if case .add = edit { addFailure = failure } else { ruleFailure = failure }
    }

    private func message(for error: Error, fallback: String) -> String {
        if case let AidenRemoteClientError.server(409, body) = error, !body.message.isEmpty { return body.message }
        return fallback
    }

    static func group(for decision: AidenApprovalRuleDecision) -> AidenApprovalRuleGroup {
        switch decision {
        case .allow: .allow
        case .ask: .ask
        case .block: .block
        }
    }
}
