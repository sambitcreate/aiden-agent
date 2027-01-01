import Observation
import SwiftUI

/// Revision 47: what a chat or Bot says about its spending limit above the
/// composer. The words match the Mac and Android.
enum AidenSpendingCopy {
    struct Notice: Equatable {
        let title: String
        let body: String
        let allowMore: String
    }

    /// "$5.00", "$1,250.00"; an amount under half a cent reads "less than $0.01".
    static func usd(_ amount: Double) -> String {
        guard amount.isFinite, amount > 0 else { return "$0.00" }
        if amount < 0.005 { return "less than $0.01" }
        let formatter = NumberFormatter()
        formatter.locale = Locale(identifier: "en_US")
        formatter.numberStyle = .decimal
        formatter.minimumFractionDigits = 2
        formatter.maximumFractionDigits = 2
        return "$" + (formatter.string(from: NSNumber(value: amount)) ?? String(format: "%.2f", amount))
    }

    /// Nothing while the chat or Bot is under 80% of its limit.
    static func notice(_ spending: AidenSpending, botName: String?) -> Notice? {
        let isBot = spending.period == .month
        let name = botName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        let who = isBot ? (name.isEmpty ? "This Bot" : name) : "This chat"
        let period = isBot ? " this month" : ""
        let allowMore = "Allow \(usd(spending.allowMoreUsd)) more"
        switch spending.state {
        case .under:
            return nil
        case .nearing:
            return Notice(
                title: "\(who) has used \(usd(spending.spentUsd)) of its \(usd(spending.allowedUsd)) limit\(period).",
                body: isBot ? "\(who) stops when it reaches the limit." : "Replies stop when the chat reaches its limit.",
                allowMore: allowMore
            )
        case .reached:
            return Notice(
                title: "\(who) reached its \(usd(spending.allowedUsd)) spending limit\(period).",
                body: "It has spent \(usd(spending.spentUsd)). \(allowMore) to keep going, or change the limit on your computer.",
                allowMore: allowMore
            )
        }
    }
}

/// The spending routes, so the model can be driven without a Mac.
protocol AidenSpendingTransport: Sendable {
    func spending(owner: AidenSpendingOwner) async throws -> AidenSpendingStatus
    func allowMoreSpending(owner: AidenSpendingOwner, revision: String) async throws -> AidenSpendingStatus
}

extension AidenRemoteClient: AidenSpendingTransport {}

/// Pure state machine for `AidenSpendingNoticeModel` (`remote-spending-notice`).
/// Token-fences refreshes and Allow-more mutations against owner changes and
/// clears stale spending state when switching owners or losing transport.
struct AidenSpendingNoticeMachine: Equatable, Sendable {
    typealias Token = UInt64

    struct State: Equatable, Sendable {
        var owner: AidenSpendingOwner?
        var spending: AidenSpending?
        var refreshToken: Token?
        var allowToken: Token?
        var errorMessage: String?

        var isAllowing: Bool { allowToken != nil }
    }

    enum Event: Equatable, Sendable {
        case refreshRequested(owner: AidenSpendingOwner, hasTransport: Bool)
        case refreshSucceeded(owner: AidenSpendingOwner, token: Token, spending: AidenSpending?)
        case refreshFailed(owner: AidenSpendingOwner, token: Token)
        case allowMoreRequested(hasTransport: Bool)
        case allowMoreSucceeded(owner: AidenSpendingOwner, token: Token, spending: AidenSpending?)
        case allowMoreConflict(owner: AidenSpendingOwner, token: Token)
        case allowMoreFailed(owner: AidenSpendingOwner, token: Token, message: String)
    }

    enum Effect: Equatable, Sendable {
        case load(owner: AidenSpendingOwner, token: Token)
        case allowMore(owner: AidenSpendingOwner, revision: String, token: Token)
    }

    private(set) var state = State()
    private var lastToken: Token = 0

    private mutating func nextToken() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .refreshRequested(let owner, let hasTransport):
            if state.owner != owner {
                state.owner = owner
                state.spending = nil
                state.allowToken = nil
                state.errorMessage = nil
                state.refreshToken = nil
            }
            guard hasTransport else {
                state.spending = nil
                state.refreshToken = nil
                return []
            }
            let token = nextToken()
            state.refreshToken = token
            return [.load(owner: owner, token: token)]

        case .refreshSucceeded(let owner, let token, let spending):
            guard state.owner == owner, state.refreshToken == token else { return [] }
            state.refreshToken = nil
            state.spending = spending
            return []

        case .refreshFailed(let owner, let token):
            guard state.owner == owner, state.refreshToken == token else { return [] }
            state.refreshToken = nil
            return []

        case .allowMoreRequested(let hasTransport):
            guard let owner = state.owner, hasTransport, let current = state.spending, state.allowToken == nil else {
                AidenMachineTrace.refused(event, in: state, by: Self.self)
                return []
            }
            let token = nextToken()
            state.allowToken = token
            state.errorMessage = nil
            return [.allowMore(owner: owner, revision: current.revision, token: token)]

        case .allowMoreSucceeded(let owner, let token, let spending):
            guard state.owner == owner, state.allowToken == token else { return [] }
            state.allowToken = nil
            state.spending = spending
            return []

        case .allowMoreConflict(let owner, let token):
            guard state.owner == owner, state.allowToken == token else { return [] }
            state.allowToken = nil
            let loadToken = nextToken()
            state.refreshToken = loadToken
            return [.load(owner: owner, token: loadToken)]

        case .allowMoreFailed(let owner, let token, let message):
            guard state.owner == owner, state.allowToken == token else { return [] }
            state.allowToken = nil
            state.errorMessage = message
            return []
        }
    }
}

@MainActor
@Observable
final class AidenSpendingNoticeModel {
    private(set) var spending: AidenSpending?
    private(set) var isAllowing = false
    private(set) var errorMessage: String?
    @ObservationIgnored private var machine = AidenSpendingNoticeMachine()

    private func publish() {
        if spending != machine.state.spending { spending = machine.state.spending }
        if isAllowing != machine.state.isAllowing { isAllowing = machine.state.isAllowing }
        if errorMessage != machine.state.errorMessage { errorMessage = machine.state.errorMessage }
    }

    /// Reads the owner's status again. A Mac without the feature, or a failed
    /// read, shows nothing: the Mac still refuses a send over the limit.
    func refresh(owner: AidenSpendingOwner, transport: AidenSpendingTransport?) async {
        let effects = machine.handle(.refreshRequested(owner: owner, hasTransport: transport != nil))
        publish()
        await run(effects, transport: transport)
    }

    /// Allow more once. A tap that crossed another (a second phone, the Mac)
    /// re-reads the status rather than adding twice.
    func allowMore(transport: AidenSpendingTransport?) async {
        let effects = machine.handle(.allowMoreRequested(hasTransport: transport != nil))
        publish()
        await run(effects, transport: transport)
    }

    private func run(_ effects: [AidenSpendingNoticeMachine.Effect], transport: AidenSpendingTransport?) async {
        for effect in effects {
            switch effect {
            case .load(let owner, let token):
                guard let transport else { continue }
                if let status = try? await transport.spending(owner: owner) {
                    let followUp = machine.handle(.refreshSucceeded(owner: owner, token: token, spending: status.spending))
                    publish()
                    await run(followUp, transport: transport)
                } else {
                    let followUp = machine.handle(.refreshFailed(owner: owner, token: token))
                    publish()
                    await run(followUp, transport: transport)
                }
            case .allowMore(let owner, let revision, let token):
                guard let transport else { continue }
                do {
                    let status = try await transport.allowMoreSpending(owner: owner, revision: revision)
                    let followUp = machine.handle(.allowMoreSucceeded(owner: owner, token: token, spending: status.spending))
                    publish()
                    await run(followUp, transport: transport)
                } catch AidenRemoteClientError.server(let statusCode, let body)
                    where statusCode == 409 || body.code == AidenRemoteErrorCode(rawValue: "revision_conflict") {
                    let followUp = machine.handle(.allowMoreConflict(owner: owner, token: token))
                    publish()
                    await run(followUp, transport: transport)
                } catch {
                    let followUp = machine.handle(.allowMoreFailed(owner: owner, token: token, message: error.localizedDescription))
                    publish()
                    await run(followUp, transport: transport)
                }
            }
        }
    }
}

/// A quiet line from 80% of the limit; once it is reached, a card with Allow
/// more. Status lives in the icon's tint, never in a border.
struct AidenSpendingNotice: View {
    let spending: AidenSpending
    let botName: String?
    let isAllowing: Bool
    let canAllow: Bool
    let errorMessage: String?
    let onAllowMore: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        if let notice = AidenSpendingCopy.notice(spending, botName: botName) {
            if spending.state == .nearing {
                Label {
                    Text(notice.title)
                } icon: {
                    Image(systemName: "dollarsign.circle")
                        .foregroundStyle(palette.warning)
                }
                .font(.footnote)
                .foregroundStyle(palette.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 4)
                .padding(.bottom, 6)
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    Label {
                        Text(notice.title)
                            .foregroundStyle(palette.foreground)
                    } icon: {
                        Image(systemName: "dollarsign.circle.fill")
                            .foregroundStyle(palette.warning)
                    }
                    .font(.subheadline.weight(.semibold))
                    Text(notice.body)
                        .font(.footnote)
                        .foregroundStyle(palette.secondary)
                    if let errorMessage {
                        Text(errorMessage)
                            .font(.footnote)
                            .foregroundStyle(palette.danger)
                    }
                    Button(notice.allowMore, action: onAllowMore)
                        .buttonStyle(.borderedProminent)
                        .buttonBorderShape(.capsule)
                        .aidenSolidFillTint()
                        .disabled(isAllowing || !canAllow)
                }
                .padding(16)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(palette.raised, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                .accessibilityElement(children: .contain)
                .padding(.bottom, 8)
            }
        }
    }
}
