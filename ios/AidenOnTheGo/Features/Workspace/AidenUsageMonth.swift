import Foundation

/// The span the Usage page reads. A computer that answers `GET /server` with
/// its `host` (revision 71) can give its own calendar month so far; an older
/// one gives the last 30 days only. The page asks every computer in scope for
/// the same span, so it never adds a month to 30 days.
enum AidenUsageWindow: String, Equatable, Sendable {
    case month
    case last30Days = "30d"

    /// The `range` sent to `GET /usage`, and the one its answer echoes.
    var range: String { rawValue }

    /// This month when every computer whose answer is known can give it, and
    /// at least one can; otherwise the last 30 days. A computer not heard from
    /// yet doesn't hold the page back, and its figures, if any, are only ever
    /// the ones it gave for the span shown.
    static func pick(_ support: [Bool?]) -> AidenUsageWindow {
        let known = support.compactMap { $0 }
        return !known.isEmpty && known.allSatisfy { $0 } ? .month : .last30Days
    }

    /// Whether this answer to `GET /server` can give the month; nil when
    /// there's no answer to go on.
    static func supportsMonth(_ server: AidenServer?) -> Bool? {
        server.map { $0.host != nil }
    }

    /// A host that turns `range=month` down answers `400 invalid_request`: the
    /// page then asks it for 30 days instead.
    static func refusesMonth(_ error: Error) -> Bool {
        guard case AidenRemoteClientError.server(400, let body)? = error as? AidenRemoteClientError else {
            return false
        }
        return body.code.rawValue == "invalid_request"
    }
}

extension AidenUsageOverview {
    /// How many days the heatmap shows: 30, or this month's days so far
    /// across every summary (each computer's month starts on its own first).
    static func dayCount(for window: AidenUsageWindow, summaries: [AidenUsageSummary]) -> Int {
        guard window == .month else { return dayCount }
        let starts = summaries.compactMap { AidenUsagePresentation.dayFormatter.date(from: $0.startDate) }
        let ends = summaries.compactMap { AidenUsagePresentation.dayFormatter.date(from: $0.endDate) }
        guard let start = starts.min(), let end = ends.max(), start <= end else { return dayCount }
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        let days = (calendar.dateComponents([.day], from: start, to: end).day ?? 0) + 1
        return min(max(days, 1), 31)
    }

    /// Tokens are always the large figure. This month's hosted cost shows
    /// as a row under them only when it reads as something: never "$0.00".
    var showsCost: Bool {
        window == .month && hostedCostUsd >= 0.005
    }

    /// The hosted cost, in dollars, as its row shows it.
    func formattedCost(locale: Locale = .current) -> String {
        hostedCostUsd.formatted(.currency(code: "USD").locale(locale))
    }

    /// The span as the captions word it.
    var windowPhrase: String {
        window == .month ? String(localized: "this month") : String(localized: "last 30 days")
    }
}
