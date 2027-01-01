import ActivityKit
import Foundation

/// The approval a waiting card can answer: the chat stream's approval, or a
/// run's approval when `runID` is set. Only ids; the widget never sees what
/// is being approved.
struct AgentRunApprovalTarget: Codable, Hashable, Sendable {
    let approvalID: String
    let runID: String?
}

/// How the person answered a card's approval. The widget target has no
/// Remote contract types, so this mirrors `AidenApprovalDecision`.
enum AgentRunApprovalAnswer: Equatable, Sendable {
    case allow
    case deny
}

struct AgentRunActivityAttributes: ActivityAttributes {
    struct ContentState: Codable, Hashable {
        var sessionID: String
        var sessionTitle: String
        var status: AgentRunActivityStatus
        var currentActivity: String
        var responseExcerpt: String
        var startedAt: Date
        var updatedAt: Date
        var isStale: Bool
        var isFinal: Bool
        var errorSummary: String?
        /// Tool calls started during this run. It is a bounded counter only:
        /// tool names and arguments never reach the widget beyond the
        /// sanitized activity line.
        var toolCallCount: Int
        /// Set only while the run waits for an approval this device may
        /// answer; any other status clears it.
        var approval: AgentRunApprovalTarget?

        init(
            sessionID: String,
            sessionTitle: String,
            status: AgentRunActivityStatus,
            currentActivity: String,
            responseExcerpt: String = "",
            startedAt: Date,
            updatedAt: Date,
            isStale: Bool = false,
            isFinal: Bool = false,
            errorSummary: String? = nil,
            toolCallCount: Int = 0,
            approval: AgentRunApprovalTarget? = nil
        ) {
            self.sessionID = sessionID
            self.sessionTitle = AgentRunActivitySanitizer.sessionTitle(sessionTitle)
            self.status = status
            self.currentActivity = AgentRunActivitySanitizer.activityLine(currentActivity)
            self.responseExcerpt = AgentRunActivitySanitizer.responseExcerpt(responseExcerpt)
            self.startedAt = startedAt
            self.updatedAt = updatedAt
            self.isStale = isStale
            self.isFinal = isFinal
            self.errorSummary = errorSummary.map(AgentRunActivitySanitizer.activityLine)
            self.toolCallCount = AgentRunFreshness.clampedToolCallCount(toolCallCount)
            self.approval = status == .waitingForApproval ? approval : nil
        }

        // iOS persists running activities across app updates, so state encoded
        // by an older build (without `toolCallCount` or `approval`) must still decode.
        // Also supports the compact, non-identifying APNs Live Activity push
        // payload shape (`{v, status, started_at, updated_at, final?}` — never
        // carries private approval, question, or run identifiers).
        private enum PushCodingKeys: String, CodingKey {
            case v
            case status
            case startedAt = "started_at"
            case updatedAt = "updated_at"
            case isFinal = "final"
        }

        private static func statusFromCompactPush(_ raw: String) -> AgentRunActivityStatus {
            switch raw {
            case "working": .thinking
            case "needs_approval": .waitingForApproval
            case "needs_input": .waitingForAnswer
            case "done": .complete
            case "failed": .failed
            case "cancelled": .cancelled
            default: .thinking
            }
        }

        init(from decoder: Decoder) throws {
            let push = try decoder.container(keyedBy: PushCodingKeys.self)
            if let version = try push.decodeIfPresent(Int.self, forKey: .v) {
                let rawStatus = try push.decodeIfPresent(String.self, forKey: .status) ?? ""
                let mappedStatus: AgentRunActivityStatus =
                    version == 1 ? Self.statusFromCompactPush(rawStatus) : .thinking
                let startedEpoch = try push.decodeIfPresent(Double.self, forKey: .startedAt) ?? 0
                let updatedEpoch = try push.decodeIfPresent(Double.self, forKey: .updatedAt) ?? startedEpoch
                let isFinal = try push.decodeIfPresent(Bool.self, forKey: .isFinal)
                    ?? (mappedStatus == .complete || mappedStatus == .failed || mappedStatus == .cancelled)
                self.init(
                    sessionID: "",
                    sessionTitle: "",
                    status: mappedStatus,
                    currentActivity: "",
                    responseExcerpt: "",
                    startedAt: Date(timeIntervalSince1970: startedEpoch),
                    updatedAt: Date(timeIntervalSince1970: updatedEpoch),
                    isStale: false,
                    isFinal: isFinal,
                    errorSummary: nil,
                    toolCallCount: 0,
                    approval: nil
                )
                // Clear the default sanitizer fallback ("Aiden chat") so
                // `AgentRunTextPresentation.make` keeps `attributesTitle`.
                self.sessionTitle = ""
                return
            }
            let values = try decoder.container(keyedBy: CodingKeys.self)
            self.init(
                sessionID: try values.decode(String.self, forKey: .sessionID),
                sessionTitle: try values.decodeIfPresent(String.self, forKey: .sessionTitle) ?? "",
                status: try values.decode(AgentRunActivityStatus.self, forKey: .status),
                currentActivity: try values.decodeIfPresent(String.self, forKey: .currentActivity) ?? "",
                responseExcerpt: try values.decodeIfPresent(String.self, forKey: .responseExcerpt) ?? "",
                startedAt: try values.decode(Date.self, forKey: .startedAt),
                updatedAt: try values.decode(Date.self, forKey: .updatedAt),
                isStale: try values.decodeIfPresent(Bool.self, forKey: .isStale) ?? false,
                isFinal: try values.decodeIfPresent(Bool.self, forKey: .isFinal) ?? false,
                errorSummary: try values.decodeIfPresent(String.self, forKey: .errorSummary),
                toolCallCount: try values.decodeIfPresent(Int.self, forKey: .toolCallCount) ?? 0,
                approval: try values.decodeIfPresent(AgentRunApprovalTarget.self, forKey: .approval)
            )
        }
    }

    var instanceID: String
    var sessionID: String
    var sessionTitle: String
    var streamID: String?
    var startedAt: Date
    /// The pairing the run started under. Optional, and nil on an activity from
    /// an older build, so an activity already running keeps decoding.
    var deviceID: String?

    init(
        instanceID: String,
        deviceID: String? = nil,
        sessionID: String,
        sessionTitle: String,
        streamID: String? = nil,
        startedAt: Date
    ) {
        self.instanceID = instanceID
        self.deviceID = deviceID
        self.sessionID = sessionID
        self.sessionTitle = AgentRunActivitySanitizer.sessionTitle(sessionTitle)
        self.streamID = AgentLiveActivityReusePolicy.normalizedStreamID(streamID)
        self.startedAt = startedAt
    }
}

enum AgentRunActivityStatus: String, Codable, Hashable, CaseIterable {
    case starting
    case thinking
    case usingTool
    case searchingFiles
    case readingFiles
    case runningCommand
    case responding
    case waitingForApproval
    /// Client-derived: the wire projects an `ask_user_question` wait as
    /// `waiting_for_approval`; see `AgentRunBlockingStatus`.
    case waitingForAnswer
    case complete
    case failed
    case cancelled

    var title: String {
        switch self {
        case .starting:
            String(localized: "Starting")
        case .thinking:
            String(localized: "Thinking")
        case .usingTool:
            String(localized: "Using tool")
        case .searchingFiles:
            String(localized: "Searching files")
        case .readingFiles:
            String(localized: "Reading files")
        case .runningCommand:
            String(localized: "Running command")
        case .responding:
            String(localized: "Responding")
        case .waitingForApproval:
            String(localized: "Waiting for approval")
        case .waitingForAnswer:
            String(localized: "Waiting for answer")
        case .complete:
            String(localized: "Complete")
        case .failed:
            String(localized: "Failed")
        case .cancelled:
            String(localized: "Cancelled")
        }
    }

    var compactTitle: String {
        switch self {
        case .starting:
            String(localized: "Start")
        case .thinking:
            String(localized: "Think")
        case .usingTool:
            String(localized: "Tool")
        case .searchingFiles:
            String(localized: "Search")
        case .readingFiles:
            String(localized: "Files")
        case .runningCommand:
            String(localized: "Cmd")
        case .responding:
            String(localized: "Reply")
        case .waitingForApproval:
            String(localized: "Approve")
        case .waitingForAnswer:
            String(localized: "Answer")
        case .complete:
            String(localized: "Done")
        case .failed:
            String(localized: "Fail")
        case .cancelled:
            String(localized: "Stop")
        }
    }
}

extension AgentRunActivityStatus {
    /// The run is blocked until the user approves a tool call or answers a
    /// question; stale and quiet surfaces must keep this ask visible.
    var isAwaitingUser: Bool {
        self == .waitingForApproval || self == .waitingForAnswer
    }
}

/// The Remote contract projects a pending tool approval and a pending
/// `ask_user_question` prompt alike as `waiting_for_approval`. The phone
/// already holds both prompt snapshots, so it tells them apart client-side
/// without a contract change. An approval wins when both are pending (it gates
/// the tool call); a lone question reads as "Needs your answer".
enum AgentRunBlockingStatus {
    static func status(hasPendingApproval: Bool, hasPendingQuestion: Bool) -> AgentRunActivityStatus {
        hasPendingQuestion && !hasPendingApproval ? .waitingForAnswer : .waitingForApproval
    }

    static func activityLine(for status: AgentRunActivityStatus) -> String? {
        switch status {
        case .waitingForApproval: String(localized: "Needs your approval")
        case .waitingForAnswer: String(localized: "Needs your answer")
        default: nil
        }
    }

    /// A server status snapshot only says "waiting"; keep a question wait the
    /// phone already identified instead of flipping it back to approval.
    static func refreshedWaitingStatus(current: AgentRunActivityStatus) -> AgentRunActivityStatus {
        current == .waitingForAnswer ? .waitingForAnswer : .waitingForApproval
    }
}

enum AgentRunActivityToolKind: Equatable {
    case generic(String)
    case search
    case files
    case command
}

enum AgentRunActivitySanitizer {
    static let maximumSessionTitleCharacters = 42
    static let maximumActivityCharacters = 64
    static let maximumExcerptCharacters = 140
    static let maximumToolLabelCharacters = 28

    static func sessionTitle(_ rawValue: String) -> String {
        let normalized = normalizedSingleLine(rawValue)
        return trimmed(normalized.isEmpty ? String(localized: "Aiden chat") : normalized, limit: maximumSessionTitleCharacters)
    }

    static func activityLine(_ rawValue: String) -> String {
        trimmed(normalizedSingleLine(rawValue), limit: maximumActivityCharacters)
    }

    static func responseExcerpt(_ rawValue: String) -> String {
        let normalized = normalizedSingleLine(rawValue)
        return trimmed(normalized, limit: maximumExcerptCharacters)
    }

    static func toolKind(name: String?) -> AgentRunActivityToolKind {
        let label = toolLabel(name)
        let lowercasedName = (name ?? "").lowercased()
        let lowercasedLabel = label.lowercased()
        let haystack = "\(lowercasedName) \(lowercasedLabel)"

        if haystack.contains("shell")
            || haystack.contains("bash")
            || haystack.contains("terminal")
            || haystack.contains("exec")
            || haystack.contains("command")
            || haystack.contains("xcodebuild")
            || haystack.contains("simctl") {
            return .command
        }

        if haystack.contains("search")
            || haystack.contains("grep")
            || haystack.contains("ripgrep")
            || haystack.contains("rg")
            || haystack.contains("find") {
            return .search
        }

        if haystack.contains("read")
            || haystack.contains("file")
            || haystack.contains("list")
            || haystack.contains("glob")
            || haystack.contains("workspace") {
            return .files
        }

        return .generic(label)
    }

    static func toolLabel(_ rawValue: String?) -> String {
        let fallback = String(localized: "tool")
        guard let rawValue else { return fallback }

        let noPathSeparators = rawValue
            .replacingOccurrences(of: "\\", with: "/")
            .split(separator: "/")
            .last
            .map(String.init) ?? rawValue
        let words = noPathSeparators
            .replacingOccurrences(of: "_", with: " ")
            .replacingOccurrences(of: "-", with: " ")
        let normalized = normalizedSingleLine(words)
        return trimmed(normalized.isEmpty ? fallback : normalized, limit: maximumToolLabelCharacters)
    }

    private static func normalizedSingleLine(_ rawValue: String) -> String {
        rawValue
            .components(separatedBy: .whitespacesAndNewlines)
            .filter { !$0.isEmpty }
            .joined(separator: " ")
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private static func trimmed(_ value: String, limit: Int) -> String {
        guard value.count > limit else { return value }
        guard limit > 3 else {
            return String(value.prefix(limit))
        }

        let endIndex = value.index(value.startIndex, offsetBy: limit - 3)
        return String(value[..<endIndex]) + "..."
    }
}

/// When a Live Activity counts as stale: no real agent update for five
/// minutes, or the app marked it stale. The tool-call count stays a bounded
/// counter in the state.
enum AgentRunFreshness {
    static let staleAfter: TimeInterval = 300

    static func clampedToolCallCount(_ count: Int) -> Int {
        min(max(0, count), 9_999)
    }

    /// A finished run is never "stale"; otherwise either the app marked it
    /// stale (backgrounded, unreachable Mac) or ActivityKit passed its
    /// `staleDate` without a newer update.
    static func isStale(
        _ state: AgentRunActivityAttributes.ContentState,
        systemMarkedStale: Bool
    ) -> Bool {
        !state.isFinal && (state.isStale || systemMarkedStale)
    }

    static func staleDate(for state: AgentRunActivityAttributes.ContentState) -> Date? {
        state.isFinal ? nil : state.updatedAt.addingTimeInterval(staleAfter)
    }
}

/// Lock Screen and expanded Dynamic Island copy for a stale activity.
/// Staleness normally replaces the activity line with "Latest status shown",
/// but a run waiting for approval is still blocked on the user after the
/// phone stops receiving updates, so it keeps its ask and offers an action.
/// Fresh and finished runs return `nil`, so each surface keeps its own lead.
enum AgentRunStalePresentation {
    struct Copy: Equatable {
        var lead: String
        /// Present only when the user can unblock the run by opening the app.
        var action: String?
    }

    static func copy(
        for state: AgentRunActivityAttributes.ContentState,
        systemMarkedStale: Bool
    ) -> Copy? {
        guard AgentRunFreshness.isStale(state, systemMarkedStale: systemMarkedStale) else { return nil }
        return Copy(lead: lead(for: state.status), action: action(for: state.status))
    }

    static func lead(for status: AgentRunActivityStatus) -> String {
        status == .waitingForApproval ? status.title : String(localized: "Latest status shown")
    }

    static func action(for status: AgentRunActivityStatus) -> String? {
        status == .waitingForApproval ? String(localized: "Open to answer") : nil
    }
}

/// Everything a Live Activity surface shows, as plain words: a title, one
/// status line, an optional final excerpt and how time is drawn. Surfaces
/// render this text on a clean background with no status marks or colors.
/// Plain-text buttons a card can offer. Review opens the chat; Deny answers a
/// fresh approval without opening the app. Approve is never offered here.
enum AgentRunTextAction: Equatable {
    case review
    case deny
}

struct AgentRunTextPresentation: Equatable {
    enum Timing: Equatable {
        /// Live elapsed timer since the run started.
        case running(startedAt: Date)
        /// Stale: the system draws a relative "updated" time.
        case updated(at: Date)
        /// Final: no time is shown.
        case none
    }

    let title: String
    let status: String
    let compactStatus: String
    let detail: String?
    let timing: Timing
    var actions: [AgentRunTextAction] = []

    static func make(
        state: AgentRunActivityAttributes.ContentState,
        systemMarkedStale: Bool,
        attributesTitle: String? = nil
    ) -> AgentRunTextPresentation {
        let resolvedTitle = state.sessionTitle.isEmpty
            ? AgentRunActivitySanitizer.sessionTitle(attributesTitle ?? "")
            : state.sessionTitle
        if state.isFinal {
            let word: String
            var detail: String?
            switch state.status {
            case .failed:
                word = state.errorSummary.flatMap { $0.isEmpty ? nil : $0 } ?? String(localized: "Failed")
            case .cancelled:
                word = String(localized: "Stopped")
            default:
                word = String(localized: "Done")
                detail = state.responseExcerpt.isEmpty ? nil : state.responseExcerpt
            }
            return AgentRunTextPresentation(
                title: resolvedTitle,
                status: word,
                compactStatus: state.status == .failed ? String(localized: "Failed") : word,
                detail: detail,
                timing: .none
            )
        }

        if let stale = AgentRunStalePresentation.copy(for: state, systemMarkedStale: systemMarkedStale) {
            return AgentRunTextPresentation(
                title: resolvedTitle,
                status: stale.action.map { "\(stale.lead) · \($0)" } ?? stale.lead,
                compactStatus: String(localized: "Latest"),
                detail: nil,
                timing: .updated(at: state.updatedAt),
                // A stale card can't tell whether the ask still stands, so it
                // only offers to open the chat.
                actions: state.status.isAwaitingUser ? [.review] : []
            )
        }

        let status: String
        let compact: String
        var actions: [AgentRunTextAction] = []
        switch state.status {
        case .waitingForApproval:
            status = String(localized: "Needs your approval")
            compact = String(localized: "Needs you")
            actions = state.approval == nil ? [.review] : [.review, .deny]
        case .waitingForAnswer:
            status = String(localized: "Has a question for you")
            compact = String(localized: "Needs you")
            actions = [.review]
        default:
            status = state.currentActivity.isEmpty ? state.status.title : state.currentActivity
            compact = state.status.compactTitle
        }
        return AgentRunTextPresentation(
            title: resolvedTitle,
            status: status,
            compactStatus: compact,
            detail: nil,
            timing: .running(startedAt: state.startedAt),
            actions: actions
        )
    }
}

enum AgentLiveActivityReusePolicy {
    static func normalizedStreamID(_ streamID: String?) -> String? {
        guard let streamID else { return nil }

        let normalized = streamID.trimmingCharacters(in: .whitespacesAndNewlines)
        return normalized.isEmpty ? nil : normalized
    }
}

/// Every change to a card's content. The phase is read off the saved fields
/// rather than saved: iOS keeps a card's content across app updates, so its
/// shape can't change.
enum AgentRunActivityStateReducer {
    typealias ContentState = AgentRunActivityAttributes.ContentState

    enum Phase: Equatable, CaseIterable, Sendable {
        case working
        case waitingForApproval
        case waitingForAnswer
        case finished
    }

    enum Event: Equatable, Sendable {
        case token(String)
        case interimReply(String)
        case reasoning
        case toolStarted(name: String?)
        case toolCompleted
        /// The approval this device may answer from the card; nil leaves the
        /// card with Review only.
        case approvalRequired(AgentRunApprovalTarget?)
        case questionRequired
        /// Answered from a card or notification. Nil when it was settled
        /// without saying how.
        case approvalAnswered(AgentRunApprovalAnswer?)
        /// A reply sent from a notification, which the Mac took.
        case questionAnswered
        /// A status snapshot from the Mac. It can refresh the labels, but
        /// doesn't claim new progress.
        case statusRefreshed(AgentRunActivityStatus, activity: String)
        /// The same for a snapshot that only says the run is waiting.
        case waitingRefreshed
        case wentStale
        case renamed(String)
        case excerptCleared
        case finished(AgentRunActivityStatus, activity: String, errorSummary: String? = nil)
    }

    static func phase(of state: ContentState) -> Phase {
        if state.isFinal { return .finished }
        return switch state.status {
        case .waitingForApproval: .waitingForApproval
        case .waitingForAnswer: .waitingForAnswer
        case .starting, .thinking, .usingTool, .searchingFiles, .readingFiles, .runningCommand, .responding,
             .complete, .failed, .cancelled: .working
        }
    }

    /// `toolCallCount` lets a queued/reconciling restart keep the count the
    /// run already earned instead of resetting the freshness chip.
    static func initialState(
        sessionID: String,
        sessionTitle: String,
        startedAt: Date = Date(),
        toolCallCount: Int = 0
    ) -> ContentState {
        ContentState(
            sessionID: sessionID,
            sessionTitle: sessionTitle,
            status: .starting,
            currentActivity: String(localized: "Starting response"),
            startedAt: startedAt,
            updatedAt: startedAt,
            toolCallCount: toolCallCount
        )
    }

    /// The run's events and the Mac's answers don't arrive in order, so one
    /// from before the end can come after it. A run that really goes on again
    /// starts from `initialState`.
    private static func allows(_ event: Event, in phase: Phase) -> Bool {
        switch (event, phase) {
        case (_, .working), (_, .waitingForApproval), (_, .waitingForAnswer): true
        case (.wentStale, .finished), (.renamed, .finished), (.excerptCleared, .finished), (.finished, .finished): true
        case (.token, .finished), (.interimReply, .finished), (.reasoning, .finished), (.toolStarted, .finished),
             (.toolCompleted, .finished), (.approvalRequired, .finished), (.questionRequired, .finished),
             (.approvalAnswered, .finished), (.questionAnswered, .finished), (.statusRefreshed, .finished),
             (.waitingRefreshed, .finished): false
        }
    }

    static func reduce(_ event: Event, state: ContentState, now: Date = Date()) -> ContentState {
        guard allows(event, in: phase(of: state)) else { return state }
        switch event {
        case .token(let text):
            guard !text.isEmpty else { return state }
            return writing(excerpt: state.responseExcerpt + text, state: state, now: now)
        case .interimReply(let text):
            let excerpt = AgentRunActivitySanitizer.responseExcerpt(text)
            guard !excerpt.isEmpty else { return state }
            return writing(excerpt: excerpt, state: state, now: now)
        case .reasoning:
            return progressed(.thinking, String(localized: "Thinking"), state: state, now: now)
        case .toolStarted(let name):
            return toolStarted(name: name, state: state, now: now)
        case .toolCompleted:
            return progressed(.responding, String(localized: "Processing result"), state: state, now: now)

        case .approvalRequired(let target):
            var waiting = progressed(.waitingForApproval, state: state, now: now)
            waiting.approval = target
            return waiting
        case .questionRequired:
            return progressed(.waitingForAnswer, state: state, now: now)
        case .approvalAnswered(let decision):
            let line = switch decision {
            case .deny: String(localized: "Denied")
            case .allow: String(localized: "Approved")
            case nil: String(localized: "No longer waiting")
            }
            return progressed(.thinking, line, state: state, now: now)
        case .questionAnswered:
            return progressed(.thinking, String(localized: "Answered"), state: state, now: now)

        case .statusRefreshed(let status, let activity):
            return progressed(status, activity, state: state, now: state.updatedAt)
        case .waitingRefreshed:
            let status = AgentRunBlockingStatus.refreshedWaitingStatus(current: state.status)
            return progressed(status, state: state, now: state.updatedAt)

        // None of these is progress, so `updatedAt` stays and the "updated …
        // ago" chip keeps aging.
        case .wentStale:
            var next = state
            next.isStale = true
            if next.currentActivity.isEmpty {
                next.currentActivity = AgentRunStalePresentation.lead(for: state.status)
            }
            return next.sanitized()
        case .renamed(let title):
            var next = state
            next.sessionTitle = title
            return next.sanitized()
        case .excerptCleared:
            var next = state
            next.responseExcerpt = ""
            return next.sanitized()

        case .finished(let status, let activity, let errorSummary):
            return ContentState(
                sessionID: state.sessionID,
                sessionTitle: state.sessionTitle,
                status: status,
                currentActivity: activity,
                responseExcerpt: state.responseExcerpt,
                startedAt: state.startedAt,
                updatedAt: now,
                isFinal: true,
                errorSummary: errorSummary,
                toolCallCount: state.toolCallCount
            )
        }
    }

    private static func writing(excerpt: String, state: ContentState, now: Date) -> ContentState {
        var next = progressed(.responding, String(localized: "Writing response"), state: state, now: now)
        next.responseExcerpt = AgentRunActivitySanitizer.responseExcerpt(excerpt)
        return next
    }

    private static func toolStarted(name: String?, state: ContentState, now: Date) -> ContentState {
        var state = state
        state.toolCallCount = AgentRunFreshness.clampedToolCallCount(state.toolCallCount + 1)
        switch AgentRunActivitySanitizer.toolKind(name: name) {
        case .command:
            return progressed(.runningCommand, String(localized: "Running command"), state: state, now: now)
        case .search:
            return progressed(.searchingFiles, String(localized: "Searching files"), state: state, now: now)
        case .files:
            return progressed(.readingFiles, String(localized: "Reading files"), state: state, now: now)
        case .generic(let label):
            return progressed(.usingTool, String(localized: "Using \(label)"), state: state, now: now)
        }
    }

    /// Fresh and unfinished. The initializer drops the approval for every
    /// status but `.waitingForApproval`.
    private static func progressed(
        _ status: AgentRunActivityStatus,
        _ activity: String? = nil,
        state: ContentState,
        now: Date
    ) -> ContentState {
        ContentState(
            sessionID: state.sessionID,
            sessionTitle: state.sessionTitle,
            status: status,
            currentActivity: activity ?? AgentRunBlockingStatus.activityLine(for: status) ?? status.title,
            responseExcerpt: state.responseExcerpt,
            startedAt: state.startedAt,
            updatedAt: now,
            toolCallCount: state.toolCallCount,
            approval: state.approval
        )
    }
}

private extension AgentRunActivityAttributes.ContentState {
    /// Back through the initializer, which bounds every field the card shows.
    func sanitized() -> Self {
        Self(
            sessionID: sessionID,
            sessionTitle: sessionTitle,
            status: status,
            currentActivity: currentActivity,
            responseExcerpt: responseExcerpt,
            startedAt: startedAt,
            updatedAt: updatedAt,
            isStale: isStale,
            isFinal: isFinal,
            errorSummary: errorSummary,
            toolCallCount: toolCallCount,
            approval: approval
        )
    }
}
