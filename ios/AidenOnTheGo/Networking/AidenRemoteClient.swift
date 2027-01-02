import CryptoKit
import Foundation
import ImageIO
import zlib

/// A request query as the Mac reads it back. Macs before contract revision 41
/// refuse any `%` in a URL, so what they could read stays literal: a space
/// travels as `+`, which every Mac decodes, and the separators ids, dates and
/// cursors use stay as they are. Only a character that can't travel literally
/// (`& + # %`, accents, emoji) is percent-encoded, which revision 41 Macs
/// accept. `URLQueryItem` alone sends a space as `%20` and `+` as itself.
enum AidenHostQuery {
    private static let literal: CharacterSet = {
        var set = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789")
        // `=` is safe in a value (the Mac splits each pair at its first `=`),
        // and base64 cursors carry it, so it stays literal for older Macs.
        set.insert(charactersIn: "-._~!*'():@/$,;?= ")
        return set
    }()

    static func value(_ raw: String) -> String {
        (raw.addingPercentEncoding(withAllowedCharacters: literal) ?? "")
            .replacingOccurrences(of: " ", with: "+")
    }

    static func encode(_ items: [URLQueryItem]) -> String {
        items.map { "\(value($0.name))=\(value($0.value ?? ""))" }.joined(separator: "&")
    }
}

enum AidenDeviceType: String, Codable, Sendable {
    case iphone
    case ipad
}

enum AidenConnectionMode: String, Codable, Sendable {
    case lan
    case tailscale
    case both
}

struct AidenSpeechEngine: Codable, Equatable, Sendable {
    let ready: Bool
    let error: String?
}

struct AidenSpeechDownload: Codable, Equatable, Sendable {
    let id: String
    let percentage: Int
    let phase: String
    let status: String
    let error: String?
}

struct AidenSpeechModel: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let description: String
    let sizeLabel: String
    let languagesLabel: String
    let recommended: Bool
    let installed: Bool
    let download: AidenSpeechDownload?
}

struct AidenSpeechInputContract: Codable, Equatable, Sendable {
    let encoding: String
    let sampleRate: Int
    let channels: Int
    let maximumSeconds: Int
    let partialResults: Bool
}

struct AidenSpeechStatus: Codable, Equatable, Sendable {
    let engine: AidenSpeechEngine
    let selectedModelId: String?
    let models: [AidenSpeechModel]
    let input: AidenSpeechInputContract
}

struct AidenSpeechTranscription: Codable, Equatable, Sendable {
    let text: String
    let modelId: String
}

/// One triage write. Each field present is set; the rest are left alone.
struct AidenChatTriageChange: Equatable, Sendable {
    enum Snooze: Equatable, Sendable {
        case until(Date)
        case wake
    }

    var pinned: Bool?
    var done: Bool?
    var snooze: Snooze?
    var restoreDoneAt: Date?

    static func done(_ value: Bool) -> Self { Self(done: value) }
    static func snooze(until date: Date) -> Self { Self(snooze: .until(date)) }
    static var wake: Self { Self(snooze: .wake) }
}

/// The chat's triage after a write.
struct AidenChatTriageResult: Decodable, Equatable, Sendable {
    let chatId: String
    let revision: Int
    let updatedAt: Date
    let pinnedAt: Date?
    let doneAt: Date?
    let snoozedUntil: Date?

    init(
        chatId: String, revision: Int, updatedAt: Date, pinnedAt: Date? = nil, doneAt: Date? = nil,
        snoozedUntil: Date? = nil
    ) {
        self.chatId = chatId
        self.revision = revision
        self.updatedAt = updatedAt
        self.pinnedAt = pinnedAt
        self.doneAt = doneAt
        self.snoozedUntil = snoozedUntil
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        chatId = try values.decode(String.self, forKey: .chatId)
        revision = try values.decode(Int.self, forKey: .revision)
        // A write always leaves the chat at revision 1 or later.
        guard revision >= 1 else {
            throw DecodingError.dataCorruptedError(
                forKey: .revision, in: values, debugDescription: "Expected a triage revision.")
        }
        updatedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt).date
        pinnedAt = try values.decodeIfPresent(AidenRemoteTimestamp.self, forKey: .pinnedAt)?.date
        doneAt = try values.decodeIfPresent(AidenRemoteTimestamp.self, forKey: .doneAt)?.date
        snoozedUntil = try values.decodeIfPresent(AidenRemoteTimestamp.self, forKey: .snoozedUntil)?.date
    }

    private enum CodingKeys: String, CodingKey {
        case chatId, revision, updatedAt, pinnedAt, doneAt, snoozedUntil
    }
}

private struct ChatTriageRequest: Encodable {
    let change: AidenChatTriageChange
    let ifRevision: Int?

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encodeIfPresent(change.pinned, forKey: .pinned)
        try container.encodeIfPresent(change.done, forKey: .done)
        try container.encodeIfPresent(change.restoreDoneAt.map(Self.timestamp), forKey: .restoreDoneAt)
        switch change.snooze {
        case .until(let date):
            try container.encode(Self.timestamp(date), forKey: .snoozeUntil)
        case .wake:
            try container.encodeNil(forKey: .snoozeUntil)
        case nil:
            break
        }
        try container.encodeIfPresent(ifRevision.map { max(0, $0) }, forKey: .ifRevision)
    }

    /// RFC 3339 in UTC with milliseconds, as the host's parser accepts.
    static func timestamp(_ date: Date) -> String {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        formatter.timeZone = TimeZone(secondsFromGMT: 0)
        return formatter.string(from: date)
    }

    private enum CodingKeys: String, CodingKey { case pinned, done, snoozeUntil, ifRevision, restoreDoneAt }
}

/// Encodes to `{}` without a message id so the Mac reads through its newest message.
private struct ChatReadRequest: Encodable {
    let throughMessageId: String?

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encodeIfPresent(throughMessageId, forKey: .throughMessageId)
    }

    private enum CodingKeys: String, CodingKey { case throughMessageId }
}

private struct AidenSpeechSelectionRequest: Encodable {
    let modelId: String
}

private struct AidenSpeechTranscriptionRequest: Encodable {
    let encoding = "pcm_s16le"
    let sampleRate = 16_000
    let channels = 1
    let pcmBase64: String
    let modelId: String
}

struct AidenServer: Codable, Equatable, Sendable {
    static let speechRequestGzipFeature = "speech-request-gzip-v1"
    static let chatSummariesFeature = "chat-summaries-v1"
    static let chatTasksFeature = "chat-tasks-v1"
    static let chatAgentsFeature = "chat-agents-v1"
    static let chatRunInputFeature = "chat-run-input-v1"
    static let chatQuestionPromptsFeature = "chat-question-prompts-v1"
    static let chatSkillsFeature = "chat-skills-v1"
    static let chatAgentInterruptFeature = "chat-agent-interrupt-v1"
    static let chatReadStateFeature = "chat-read-state-v1"
    /// `POST /chats/{chatId}/triage` (Pin, Done, Snooze). Announced to phones
    /// since contract revision 52.
    static let chatTriageFeature = "chat-triage-v1"
    static let chatMessagesWindowFeature = "chat-messages-window-v1"
    static let chatMessagesWindowMetadataFeature = "chat-messages-window-metadata-v1"
    static let chatForkFeature = "chat-fork-v1"
    static let chatForkSummaryFeature = "chat-fork-summary-v1"
    /// Contract revision 24: phones may observe and control runs started on
    /// the Mac or by the scheduler.
    static let phoneRunControlFeature = "phone-run-control-v1"
    /// Contract revision 25: phones may view and control the Mac's shared
    /// iOS Simulators after negotiating `simulators:mobile`.
    static let mobileSimulatorsFeature = "mobile-simulators-v1"
    /// Contract revision 30: the status line, Steer and Queue, Queued bubbles
    /// and Chat activity, after negotiating `bot:activity`.
    static let botActivityFeature = "bot-activity-v1"
    /// Contract revision 28: assistant messages may carry `visuals`, each
    /// shown as the Mac's snapshot at its tool step. The field is additive, so
    /// the transcript renders visuals whenever a message carries them.
    static let chatVisualsFeature = "chat-visuals-v1"
    /// Contract revision 35: any visual may be opened full screen from
    /// `GET /chats/{chatId}/visuals/{visualId}/document`. Visual entries carry
    /// no new key, so the token alone gates the viewer.
    static let chatVisualViewerFeature = "chat-visual-viewer-v1"
    /// Contract revision 46: a completed `browser_recording_stop` step's video
    /// may be read from `GET /chats/{chatId}/recordings/{recordingId}`. The
    /// step's `recording` recap is additive; the token alone gates Play.
    static let chatBrowserRecordingsFeature = "chat-browser-recordings-v1"
    /// Contract revision 47: a chat's or Bot's spending limit, and Allow more
    /// once it is reached.
    static let spendingLimitsFeature = "spending-limits-v1"

    let protocolVersion: Int
    let instanceId: String
    let name: String
    let appVersion: String
    /// Capabilities granted to the authenticated device.
    let capabilities: [AidenRemoteCapability]
    /// Full server support inventory. Its absence identifies a legacy,
    /// capability-ambiguous response and must fail closed for Bots.
    let serverCapabilities: [AidenRemoteCapability]?
    /// Presentation-only label the Mac currently stores for this client.
    let deviceName: String?
    let connectionMode: AidenConnectionMode
    let minimumClientVersion: String?
    let serverTime: Date
    /// Additive, presentation/read-path feature advertisement. Unknown valid
    /// tokens are retained so newer Macs remain compatible with this client.
    let features: [String]
    /// Revision 71: what kind of computer answers. Nil from an older host, or
    /// when the host's answer is one this client can't read.
    let host: AidenServerHost?

    init(
        protocolVersion: Int,
        instanceId: String,
        name: String,
        appVersion: String,
        capabilities: [AidenRemoteCapability],
        serverCapabilities: [AidenRemoteCapability]? = nil,
        deviceName: String? = nil,
        connectionMode: AidenConnectionMode,
        minimumClientVersion: String?,
        serverTime: Date,
        features: [String] = [],
        host: AidenServerHost? = nil
    ) {
        self.protocolVersion = protocolVersion
        self.instanceId = instanceId
        self.name = name
        self.appVersion = appVersion
        self.capabilities = capabilities
        self.serverCapabilities = serverCapabilities
        self.deviceName = deviceName
        self.connectionMode = connectionMode
        self.minimumClientVersion = minimumClientVersion
        self.serverTime = serverTime
        self.features = features
        self.host = host
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        protocolVersion = try values.decode(Int.self, forKey: .protocolVersion)
        instanceId = try values.decode(String.self, forKey: .instanceId)
        name = try values.decode(String.self, forKey: .name)
        appVersion = try values.decode(String.self, forKey: .appVersion)
        capabilities = try values.decode([AidenRemoteCapability].self, forKey: .capabilities)
        if values.contains(.serverCapabilities) {
            serverCapabilities = try values.decode(
                [AidenRemoteCapability].self,
                forKey: .serverCapabilities
            )
        } else {
            serverCapabilities = nil
        }
        deviceName = try values.decodeIfPresent(String.self, forKey: .deviceName)
        connectionMode = try values.decode(AidenConnectionMode.self, forKey: .connectionMode)
        minimumClientVersion = try values.decodeIfPresent(
            String.self,
            forKey: .minimumClientVersion
        )
        serverTime = try values.decode(Date.self, forKey: .serverTime)
        if values.contains(.features) {
            features = try values.decode([String].self, forKey: .features)
        } else {
            features = []
        }
        // Presentation only, so a host this client can't read never fails `/server`.
        host = try? values.decodeIfPresent(AidenServerHost.self, forKey: .host)

        guard !instanceId.isEmpty,
            instanceId.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .instanceId,
                in: values,
                debugDescription: "Expected a non-empty bounded server identity."
            )
        }
        try Self.requireUniqueCapabilities(capabilities, forKey: .capabilities, in: values)
        if let serverCapabilities {
            try Self.requireUniqueCapabilities(
                serverCapabilities,
                forKey: .serverCapabilities,
                in: values
            )
            guard Set(capabilities).isSubset(of: Set(serverCapabilities)) else {
                throw DecodingError.dataCorruptedError(
                    forKey: .serverCapabilities,
                    in: values,
                    debugDescription: "Device grants must be a subset of server-supported capabilities."
                )
            }
        }
        if let deviceName {
            guard !deviceName.isEmpty,
                deviceName.count <= 80,
                !deviceName.unicodeScalars.contains(where: { scalar in
                    scalar.properties.generalCategory == .control
                        || scalar.properties.generalCategory == .format
                })
            else {
                throw DecodingError.dataCorruptedError(
                    forKey: .deviceName,
                    in: values,
                    debugDescription: "Expected a bounded visible client-device label."
                )
            }
        }
        guard features.count <= 32,
            Set(features).count == features.count,
            features.allSatisfy(Self.isValidFeatureToken)
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .features,
                in: values,
                debugDescription: "Expected unique bounded server feature tokens."
            )
        }
    }

    var supportsChatSummaries: Bool {
        features.contains(Self.chatSummariesFeature)
    }

    var supportsChatTasks: Bool {
        features.contains(Self.chatTasksFeature)
    }

    var supportsChatAgents: Bool {
        features.contains(Self.chatAgentsFeature)
    }

    var supportsChatRunInput: Bool {
        features.contains(Self.chatRunInputFeature)
    }

    var supportsQuestionPrompts: Bool {
        features.contains(Self.chatQuestionPromptsFeature)
    }

    var supportsChatSkills: Bool {
        features.contains(Self.chatSkillsFeature)
    }

    /// The Mac can stop one running delegated agent through its own subagent
    /// stop path. Advertised only alongside chat-agents-v1.
    var supportsChatAgentInterrupt: Bool {
        supportsChatAgents && features.contains(Self.chatAgentInterruptFeature)
    }

    /// Row states, unread markers, and `POST /chats/{id}/read` (revision 18).
    var supportsChatReadState: Bool {
        features.contains(Self.chatReadStateFeature)
    }

    /// Inbox triage writes (`POST /chats/{chatId}/triage`). The swipe actions
    /// for Done and Snooze appear only with this token.
    var supportsChatTriage: Bool {
        features.contains(Self.chatTriageFeature)
    }

    /// `GET /chats/{chatId}/messages` pages that also carry the chat's
    /// metadata (revisions 19 and 23). A revision-19 to 22 page has no title or
    /// model, so refreshing from it would leave a desktop rename or model
    /// change unseen; without both tokens the client keeps reading whole
    /// transcripts through `GET /chats/{chatId}`.
    var supportsChatMessagesWindow: Bool {
        features.contains(Self.chatMessagesWindowFeature)
            && features.contains(Self.chatMessagesWindowMetadataFeature)
    }

    /// `POST /chats/{id}/fork` and fork lineage (revision 21).
    var supportsChatFork: Bool {
        features.contains(Self.chatForkFeature)
    }

    /// Fork with summary and the `fork-summary` retry, skip, and cancel
    /// actions. Meaningful only alongside chat-fork-v1.
    var supportsChatForkSummary: Bool {
        supportsChatFork && features.contains(Self.chatForkSummaryFeature)
    }

    /// Tapping a visual opens the interactive viewer (revision 35) instead of
    /// the snapshot's image viewer.
    var supportsChatVisualViewer: Bool {
        features.contains(Self.chatVisualViewerFeature)
    }

    /// The Mac serves the agent's browser recordings (revision 46).
    var supportsChatBrowserRecordings: Bool {
        features.contains(Self.chatBrowserRecordingsFeature)
    }
    /// Revision 50: the Mac offers `attachments:raw` and this phone holds it, so
    /// pictures go to the upload routes as their own bytes (Android parity).
    var supportsRawUploads: Bool {
        serverCapabilities?.contains(.attachmentsRaw) == true && capabilities.contains(.attachmentsRaw)
    }

    /// The chat and Bot screens show the spending notice with Allow more (revision 47).
    var supportsSpendingLimits: Bool {
        features.contains(Self.spendingLimitsFeature)
    }

    /// The Mac offers the phone-scoped `runs:observe` / `runs:control` subset.
    var supportsPhoneRunControl: Bool {
        features.contains(Self.phoneRunControlFeature)
    }

    /// The Mac offers the phone simulator viewer (`simulators:mobile`).
    var supportsMobileSimulators: Bool {
        features.contains(Self.mobileSimulatorsFeature)
    }

    /// The Mac offers `bot:cards` (it lists the opt-in in its support
    /// inventory wherever it serves Bot sessions), so this device may ask for
    /// memory and routine proposal cards.
    var supportsBotCards: Bool {
        serverCapabilities?.contains(.botCards) == true
    }

    /// The Mac offers `bot:activity` (revision 30), so this device may ask for it.
    var offersBotActivity: Bool {
        serverCapabilities?.contains(.botActivity) == true
    }

    /// The Mac offers `bot:handoffs` (revision 37), so this device may ask for
    /// it. There is no feature token: the support inventory is the only signal.
    var offersBotHandoffs: Bool {
        serverCapabilities?.contains(.botHandoffs) == true
    }

    /// This device holds `bot:handoffs`: show hand-off cards and the paused
    /// state, and offer Pause and Resume.
    var supportsBotHandoffs: Bool {
        offersBotHandoffs && capabilities.contains(.botHandoffs)
    }

    var supportsBotWatches: Bool {
        serverCapabilities?.contains(.botWatches) == true
            && capabilities.contains(.botWatches) && capabilities.contains(.botRead)
    }

    var supportsBotPeers: Bool {
        let required: Set<AidenRemoteCapability> = [.botRead, .botPeers]
        return required.isSubset(of: Set(capabilities)) && required.isSubset(of: Set(serverCapabilities ?? []))
    }
    var supportsBotPeerExchanges: Bool {
        supportsBotPeers && capabilities.contains(.chatRead) && serverCapabilities?.contains(.chatRead) == true
    }

    var supportsBotRoutineModels: Bool {
        let required: Set<AidenRemoteCapability> = [.botRead, .chatRead, .botRoutineModels]
        return required.isSubset(of: Set(capabilities)) && required.isSubset(of: Set(serverCapabilities ?? []))
    }

    var supportsBotOpenWork: Bool {
        let required: Set<AidenRemoteCapability> = [.botRead, .chatRead, .botOpenWork]
        return required.isSubset(of: Set(capabilities)) && required.isSubset(of: Set(serverCapabilities ?? []))
    }

    /// The Mac announces `bot-activity-v1`, whatever this device holds.
    var announcesBotActivity: Bool {
        features.contains(Self.botActivityFeature)
    }

    /// The Mac announces `bot-activity-v1` and this device holds `bot:activity`:
    /// show the status line, Steer and Queue, Queued bubbles and Chat activity.
    var supportsBotActivity: Bool {
        announcesBotActivity && capabilities.contains(.botActivity)
    }

    /// This device both may and did negotiate foreign-run observation.
    var canObserveForeignRuns: Bool {
        supportsPhoneRunControl && capabilities.contains(.runsObserve)
    }

    /// This device may Stop, answer or steer a foreign run (per-chat grants
    /// are still checked by the Mac).
    var canControlForeignRuns: Bool {
        canObserveForeignRuns && capabilities.contains(.runsControl)
    }

    private static func isValidFeatureToken(_ value: String) -> Bool {
        guard (1...64).contains(value.utf8.count),
            let first = value.utf8.first,
            (first >= 97 && first <= 122) || (first >= 48 && first <= 57)
        else { return false }
        return value.utf8.allSatisfy { byte in
            (byte >= 97 && byte <= 122) || (byte >= 48 && byte <= 57) || byte == 45
        }
    }

    private static func requireUniqueCapabilities(
        _ capabilities: [AidenRemoteCapability],
        forKey key: CodingKeys,
        in values: KeyedDecodingContainer<CodingKeys>
    ) throws {
        guard Set(capabilities).count == capabilities.count,
            !capabilities.contains(.botWrite) || capabilities.contains(.botRead)
        else {
            throw DecodingError.dataCorruptedError(
                forKey: key,
                in: values,
                debugDescription: "Capability grants must be unique and bot:write requires bot:read."
            )
        }
    }

    private enum CodingKeys: String, CodingKey {
        case protocolVersion, instanceId, name, appVersion, capabilities, serverCapabilities, deviceName
        case connectionMode, minimumClientVersion, serverTime, features, host
    }
}

/// Revision 71: the operating system and kind of the computer behind `GET /server`.
struct AidenServerHost: Codable, Equatable, Sendable {
    enum Platform: String, Codable, Sendable {
        case darwin, linux, other
    }

    enum Kind: String, Codable, Sendable {
        /// The Aiden app on a Mac or Linux desktop.
        case desktop
        /// The headless `aiden serve`.
        case server
    }

    let platform: Platform
    let kind: Kind

    init(platform: Platform, kind: Kind) {
        self.platform = platform
        self.kind = kind
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        // A platform this client doesn't know is still a computer: `other`.
        platform = Platform(rawValue: try values.decode(String.self, forKey: .platform)) ?? .other
        kind = try values.decode(Kind.self, forKey: .kind)
    }

    var isMac: Bool { platform == .darwin }
    var isHeadlessServer: Bool { kind == .server }

    private enum CodingKeys: String, CodingKey { case platform, kind }
}

enum AidenWorkspacePermission: String, Codable, CaseIterable, Sendable {
    case full
    case ask
    case none
}

struct AidenWorkspaceGitSummary: Codable, Equatable, Sendable {
    let isRepo: Bool
    let branch: String?
    let uncommitted: Int?
}

struct AidenWorkspace: Codable, Identifiable, Equatable, Sendable {
    let id: String
    var name: String
    var permission: AidenWorkspacePermission
    var memoryEnabled: Bool = true
    let hasFolder: Bool
    let isManagedWorktree: Bool
    /// Contract revision 51: a hidden folder the Mac made for one chat without a workspace.
    let noWorkspace: Bool
    let branchName: String?
    let repositoryName: String?
    let git: AidenWorkspaceGitSummary?
    let createdAt: Date
    let updatedAt: Date
    let revision: String

    private enum CodingKeys: String, CodingKey {
        case id, name, permission, memoryEnabled, hasFolder, isManagedWorktree, noWorkspace
        case branchName, repositoryName, git, createdAt, updatedAt, revision
    }

    init(
        id: String,
        name: String,
        permission: AidenWorkspacePermission,
        memoryEnabled: Bool = true,
        hasFolder: Bool,
        isManagedWorktree: Bool,
        noWorkspace: Bool = false,
        branchName: String?,
        repositoryName: String?,
        git: AidenWorkspaceGitSummary?,
        createdAt: Date,
        updatedAt: Date,
        revision: String
    ) {
        self.id = id
        self.name = name
        self.permission = permission
        self.memoryEnabled = memoryEnabled
        self.hasFolder = hasFolder
        self.isManagedWorktree = isManagedWorktree
        self.noWorkspace = noWorkspace
        self.branchName = branchName
        self.repositoryName = repositoryName
        self.git = git
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.revision = revision
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        name = try values.decode(String.self, forKey: .name)
        permission = try values.decode(AidenWorkspacePermission.self, forKey: .permission)
        memoryEnabled = try values.decodeIfPresent(Bool.self, forKey: .memoryEnabled) ?? true
        hasFolder = try values.decode(Bool.self, forKey: .hasFolder)
        isManagedWorktree = try values.decode(Bool.self, forKey: .isManagedWorktree)
        noWorkspace = try values.decodeIfPresent(Bool.self, forKey: .noWorkspace) ?? false
        branchName = try values.decodeIfPresent(String.self, forKey: .branchName)
        repositoryName = try values.decodeIfPresent(String.self, forKey: .repositoryName)
        git = try values.decodeIfPresent(AidenWorkspaceGitSummary.self, forKey: .git)
        createdAt = try values.decode(Date.self, forKey: .createdAt)
        updatedAt = try values.decode(Date.self, forKey: .updatedAt)
        revision = try values.decode(String.self, forKey: .revision)
    }
}

/// Chats without a workspace (contract revision 51). Each runs on the Mac in a
/// hidden workspace of its own. Phones list them under one Chats group that
/// stands on its home record, and start new ones there; the Mac gives a new
/// chat its own folder when the home already holds one.
enum AidenNoWorkspace {
    static let groupName = "Chats"

    /// The record that stands for the Chats group: the long-lived `default` home, else the oldest.
    static func home(in workspaces: [AidenWorkspace]) -> AidenWorkspace? {
        let hidden = workspaces.filter(\.noWorkspace)
        return hidden.first { $0.id == "default" }
            ?? hidden.min { left, right in
                left.createdAt == right.createdAt ? left.id < right.id : left.createdAt < right.createdAt
            }
    }

    /// Shown when a new chat landed in a hidden folder the phone couldn't list yet (the workspace
    /// re-read failed), so the chat exists on the Mac but can't open until the list refreshes.
    static var startedButUnlistedMessage: String {
        String(
            localized:
                "Your new chat was started on your computer but couldn't open yet. It will appear under Chats once Aiden On The Go reconnects."
        )
    }

    /// Workspaces a person picks, opens or manages: everything but the hidden records, except
    /// `keeping`, a hidden record something already uses (a scheduled task being edited).
    static func choices(_ workspaces: [AidenWorkspace], keeping workspaceID: String? = nil) -> [AidenWorkspace] {
        workspaces.filter { !$0.noWorkspace || $0.id == workspaceID }
    }

    /// Workspaces that are not archived. A hidden record never counts as archived: an older
    /// build could archive one, and with no way to unarchive it its chats would stay hidden.
    static func unarchived(_ workspaces: [AidenWorkspace], archivedIDs: Set<String>) -> [AidenWorkspace] {
        workspaces.filter { $0.noWorkspace || !archivedIDs.contains($0.id) }
    }

    /// Workspaces as the sidebar lists them: the hidden records become one Chats group on the home.
    static func grouped(_ workspaces: [AidenWorkspace]) -> [AidenWorkspace] {
        guard let home = home(in: workspaces) else { return workspaces }
        return workspaces.compactMap { workspace in
            guard workspace.noWorkspace else { return workspace }
            guard workspace.id == home.id else { return nil }
            var group = workspace
            group.name = groupName
            return group
        }
    }

    /// The name a chat's workspace is shown and searched by: hidden records read as Chats.
    static func label(for workspace: AidenWorkspace) -> String {
        workspace.noWorkspace ? groupName : workspace.name
    }

    /// The id a chat in `workspaceID` is listed under: chats in a hidden record go to the home.
    static func groupID(for workspaceID: String, in workspaces: [AidenWorkspace]) -> String {
        guard workspaces.contains(where: { $0.id == workspaceID && $0.noWorkspace }),
            let home = home(in: workspaces)
        else { return workspaceID }
        return home.id
    }

    /// Workspace ids that chats name but the phone hasn't listed and hasn't re-read for yet.
    /// Another device's No workspace chat gets a fresh hidden record, and phones hear of it only
    /// by re-reading the workspace list.
    static func unlistedWorkspaceIDs(
        chatWorkspaceIDs: some Sequence<String>,
        in workspaces: [AidenWorkspace],
        alreadyReRead: Set<String>
    ) -> Set<String> {
        Set(chatWorkspaceIDs).subtracting(workspaces.map(\.id)).subtracting(alreadyReRead)
    }
}

enum AidenWorkspaceCreate: Encodable, Equatable, Sendable {
    case folderless(name: String)
    case scratch
    case selectedFolder(selection: String, name: String?)

    private enum CodingKeys: String, CodingKey {
        case mode, name, selection
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .folderless(let name):
            try container.encode("folderless", forKey: .mode)
            try container.encode(name, forKey: .name)
        case .scratch:
            try container.encode("scratch", forKey: .mode)
        case .selectedFolder(let selection, let name):
            try container.encode("selected-folder", forKey: .mode)
            try container.encode(selection, forKey: .selection)
            try container.encodeIfPresent(name, forKey: .name)
        }
    }
}

struct AidenWorkspacePatch: Encodable, Equatable, Sendable {
    let name: String?
    let permission: AidenWorkspacePermission?
    let memoryEnabled: Bool?
    let confirmedForeground = true

    init(name: String? = nil, permission: AidenWorkspacePermission? = nil, memoryEnabled: Bool? = nil) {
        self.name = name
        self.permission = permission
        self.memoryEnabled = memoryEnabled
    }
}

struct AidenProviderCreationModel: Encodable, Equatable, Sendable {
    let id: String
    let vision: Bool
    let reasoning: Bool
    let toolCall: Bool
}

struct AidenProviderCreation: Encodable, Equatable, Sendable {
    let label: String
    let baseUrl: String
    let kind: String
    let deployment: String
    let needsKey: Bool
    let apiKey: String?
    let models: [AidenProviderCreationModel]
    let confirmedForeground = true

    var isValid: Bool { validationMessage == nil }

    var validationMessage: String? {
        func bounded(_ value: String, _ maximum: Int) -> Bool {
            !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && value.utf16.count <= maximum
                && !value.unicodeScalars.contains { $0.value < 32 || $0.value == 127 }
        }
        guard bounded(label, 120) else { return "Enter a name of up to 120 characters without line breaks." }
        guard bounded(baseUrl, 2048),
            let url = URL(string: baseUrl), ["http", "https"].contains(url.scheme?.lowercased() ?? ""),
            url.host != nil, url.user == nil, url.password == nil, url.query == nil, url.fragment == nil
        else {
            return
                "Enter an HTTP or HTTPS base URL without credentials, a query, or a fragment (up to 2,048 characters)."
        }
        guard ["openai", "anthropic"].contains(kind), ["local", "hosted"].contains(deployment) else {
            return "Choose an API format and deployment."
        }
        guard needsKey ? bounded(apiKey ?? "", 4096) : apiKey == nil else {
            return "Enter an API key of up to 4,096 characters without line breaks, or turn off Requires API key."
        }
        guard (1...32).contains(models.count), models.allSatisfy({ bounded($0.id, 128) }),
            Set(models.map { $0.id.trimmingCharacters(in: .whitespacesAndNewlines) }).count == models.count
        else {
            return "Enter 1–32 unique model IDs, each up to 128 characters without line breaks."
        }
        return nil
    }
}

struct AidenProviderCreationReceipt: Decodable, Equatable, Sendable {
    let id: String
    let label: String
    let models: [String]

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        label = try values.decode(String.self, forKey: .label)
        models = try values.decode([String].self, forKey: .models)
        guard id.hasPrefix("custom:remote-"), id.count <= 128, !label.isEmpty, label.count <= 120,
            (1...32).contains(models.count), Set(models).count == models.count,
            models.allSatisfy({ !$0.isEmpty && $0.count <= 128 })
        else {
            throw DecodingError.dataCorrupted(
                .init(codingPath: decoder.codingPath, debugDescription: "Invalid provider creation receipt."))
        }
    }
    private enum CodingKeys: String, CodingKey { case id, label, models }
}

/// Whose spending a request reads: a Workspace chat's total, or a Bot's month.
enum AidenSpendingOwner: Equatable, Hashable, Sendable {
    case chat(String)
    case bot(String)
}

/// Revision 47 (`spending-limits-v1`). Amounts are US dollars.
struct AidenSpending: Codable, Equatable, Sendable {
    enum Period: String, Codable, Sendable { case chat, month }
    enum State: String, Codable, Sendable { case under, nearing, reached }

    let period: Period
    let state: State
    let limitUsd: Double
    let allowedUsd: Double
    let spentUsd: Double
    let allowMoreUsd: Double
    let periodStart: Date?
    let periodEnd: Date?
    let revision: String

    init(
        period: Period,
        state: State,
        limitUsd: Double,
        allowedUsd: Double,
        spentUsd: Double,
        allowMoreUsd: Double,
        periodStart: Date? = nil,
        periodEnd: Date? = nil,
        revision: String
    ) {
        self.period = period
        self.state = state
        self.limitUsd = limitUsd
        self.allowedUsd = allowedUsd
        self.spentUsd = spentUsd
        self.allowMoreUsd = allowMoreUsd
        self.periodStart = periodStart
        self.periodEnd = periodEnd
        self.revision = revision
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        period = try values.decode(Period.self, forKey: .period)
        state = try values.decode(State.self, forKey: .state)
        limitUsd = try values.decode(Double.self, forKey: .limitUsd)
        allowedUsd = try values.decode(Double.self, forKey: .allowedUsd)
        spentUsd = try values.decode(Double.self, forKey: .spentUsd)
        allowMoreUsd = try values.decode(Double.self, forKey: .allowMoreUsd)
        periodStart = try values.decodeIfPresent(Date.self, forKey: .periodStart)
        periodEnd = try values.decodeIfPresent(Date.self, forKey: .periodEnd)
        revision = try values.decode(String.self, forKey: .revision)
        guard limitUsd > 0, allowedUsd >= limitUsd, spentUsd >= 0, allowMoreUsd > 0,
            !revision.isEmpty, revision.unicodeScalars.count <= 128
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .limitUsd, in: values, debugDescription: "Invalid spending amounts.")
        }
    }
}

/// Contract revision 53 (`chat:new-worktree`): the empty chat, now in its
/// new worktree's workspace, and the worktree's branch.
struct AidenChatNewWorktree: Decodable, Equatable, Sendable {
    /// The server's `AIDEN_REMOTE_MAX_NEW_WORKTREE_TEXT`.
    static let maxTextLength = 4_000
    static let maxBranchLength = 200

    let chat: AidenChat
    let branch: String

    private enum CodingKeys: String, CodingKey, CaseIterable { case chat, branch }

    init(chat: AidenChat, branch: String) {
        self.chat = chat
        self.branch = branch
    }

    /// A first message with no words (attachments only) names the branch
    /// `aiden/new-chat`, as on the desktop.
    static let untitledSeed = "New chat"

    /// What the Mac names the branch from: the message without its outer
    /// whitespace, cut to the server's limit in Unicode scalars (the Mac
    /// counts code points), or `untitledSeed` when it has no words. Only its
    /// first words make the name.
    static func branchSeed(from text: String) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return untitledSeed }
        guard trimmed.unicodeScalars.count > maxTextLength else { return trimmed }
        var scalars = String.UnicodeScalarView()
        scalars.append(contentsOf: trimmed.unicodeScalars.prefix(maxTextLength))
        return String(scalars)
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        chat = try values.decode(AidenChat.self, forKey: .chat)
        branch = try values.decode(String.self, forKey: .branch)
        guard chat.messages.isEmpty, chat.botId == nil,
            !branch.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
            branch.count <= Self.maxBranchLength
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .branch, in: values, debugDescription: "Invalid new worktree.")
        }
    }
}

struct AidenSpendingStatus: Codable, Equatable, Sendable {
    /// Nil: no limit applies to this chat or Bot.
    let spending: AidenSpending?

    init(spending: AidenSpending?) {
        self.spending = spending
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        guard values.contains(.spending) else {
            throw DecodingError.keyNotFound(
                CodingKeys.spending, .init(codingPath: decoder.codingPath, debugDescription: "spending is required"))
        }
        spending = try values.decodeIfPresent(AidenSpending.self, forKey: .spending)
    }

    private enum CodingKeys: String, CodingKey { case spending }
}

/// Contract revision 49 (`chat:jobs`): one of a chat's background jobs. It
/// runs on the Mac, so its ports are addresses there, not on the phone.
struct AidenBackgroundJob: Codable, Equatable, Identifiable, Sendable {
    enum State: String, Codable, Sendable { case running, exited, failed, stopped }

    static let maxLabelLength = 200
    static let maxPorts = 5

    let id: String
    let label: String
    let state: State
    let startedAt: Date
    let endedAt: Date?
    let exitCode: Int?
    /// Why a stopped job stopped: `person`, `agent`, `output-limit` and others the Mac may add.
    let endReason: String?
    /// A command the agent ran left these processes running; they have no exit code.
    let fromCommand: Bool
    /// TCP ports it listens on, on the Mac, while it runs.
    let ports: [Int]

    init(
        id: String,
        label: String,
        state: State,
        startedAt: Date,
        endedAt: Date? = nil,
        exitCode: Int? = nil,
        endReason: String? = nil,
        fromCommand: Bool = false,
        ports: [Int] = []
    ) {
        self.id = id
        self.label = label
        self.state = state
        self.startedAt = startedAt
        self.endedAt = endedAt
        self.exitCode = exitCode
        self.endReason = endReason
        self.fromCommand = fromCommand
        self.ports = ports
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        label = try values.decode(String.self, forKey: .label)
        state = try values.decode(State.self, forKey: .state)
        startedAt = try values.decode(Date.self, forKey: .startedAt)
        endedAt = try values.decodeIfPresent(Date.self, forKey: .endedAt)
        exitCode = try values.decodeIfPresent(Int.self, forKey: .exitCode)
        endReason = try values.decodeIfPresent(String.self, forKey: .endReason)
        let fromCommandValue = try values.decodeIfPresent(Bool.self, forKey: .fromCommand)
        fromCommand = fromCommandValue == true
        ports = try values.decode([Int].self, forKey: .ports)
        let running = state == .running
        guard id.range(of: "^job_[0-9a-f]{8}$", options: .regularExpression) != nil,
            !label.isEmpty, label.count <= Self.maxLabelLength,
            running == (endedAt == nil),
            exitCode == nil || state == .exited || state == .failed,
            (endReason != nil) == (state == .stopped),
            fromCommandValue != false,
            !(fromCommand && state == .failed),
            ports.count <= Self.maxPorts,
            ports.allSatisfy({ (1...65_535).contains($0) }),
            running || ports.isEmpty
        else {
            throw DecodingError.dataCorruptedError(forKey: .id, in: values, debugDescription: "Invalid background job.")
        }
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(id, forKey: .id)
        try values.encode(label, forKey: .label)
        try values.encode(state, forKey: .state)
        try values.encode(startedAt, forKey: .startedAt)
        try values.encodeIfPresent(endedAt, forKey: .endedAt)
        try values.encodeIfPresent(exitCode, forKey: .exitCode)
        try values.encodeIfPresent(endReason, forKey: .endReason)
        if fromCommand { try values.encode(true, forKey: .fromCommand) }
        try values.encode(ports, forKey: .ports)
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case id, label, state, startedAt, endedAt, exitCode, endReason, fromCommand, ports
    }
}

/// `GET /chats/{chatId}/jobs` and the stop response: running jobs first, newest first.
struct AidenBackgroundJobs: Codable, Equatable, Sendable {
    static let maxJobs = 40

    let jobs: [AidenBackgroundJob]

    init(jobs: [AidenBackgroundJob]) {
        self.jobs = jobs
    }

    init(from decoder: Decoder) throws {
        try AidenBotWire.requireOnlyKeys(decoder, allowed: ["jobs"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        jobs = try values.decode([AidenBackgroundJob].self, forKey: .jobs)
        guard jobs.count <= Self.maxJobs, Set(jobs.map(\.id)).count == jobs.count else {
            throw DecodingError.dataCorruptedError(
                forKey: .jobs, in: values, debugDescription: "Invalid background job list.")
        }
    }

    private enum CodingKeys: String, CodingKey { case jobs }
}

struct AidenMemorySettings: Codable, Equatable, Sendable {
    let enabled: Bool
    let revision: String
}

private struct AidenMemorySettingsMutation: Encodable {
    let enabled: Bool
    let confirmedForeground = true
}

/// Revision 71: `GET /server/keep-awake`, and the answer to its `PATCH`.
/// The setting has its own revision, separate from the scheduled settings.
struct AidenKeepAwakeStatus: Codable, Equatable, Sendable {
    /// Opaque; sent back as `If-Match` to change the setting.
    let revision: String
    /// Whether this computer can keep itself awake at all.
    let supported: Bool
    /// The person's setting; always `false` where it is unsupported.
    let enabled: Bool
    /// Whether it is holding the computer awake now, when the host can tell.
    let active: Bool?

    init(revision: String, supported: Bool, enabled: Bool, active: Bool? = nil) {
        self.revision = revision
        self.supported = supported
        self.enabled = enabled
        self.active = active
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        revision = try AidenBotWire.requiredString(
            values,
            forKey: .revision,
            maxLength: AidenRemoteProtocol.maxIdentifierLength
        )
        supported = try values.decode(Bool.self, forKey: .supported)
        enabled = try values.decode(Bool.self, forKey: .enabled)
        active = try AidenBotWire.optional(Bool.self, from: values, forKey: .active)
        guard supported || (!enabled && active == nil) else {
            throw DecodingError.dataCorruptedError(
                forKey: .enabled,
                in: values,
                debugDescription: "Keep-awake can't be on where it is unsupported."
            )
        }
    }

    private enum CodingKeys: String, CodingKey { case revision, supported, enabled, active }
}

/// `PATCH /server/keep-awake`: exactly the switch and the foreground confirmation.
private struct AidenKeepAwakeMutation: Encodable {
    let enabled: Bool
    let confirmedForeground = true
}

/// Revision 71: one Bot's spend this spending period, from the Mac's spending
/// ledger. Amounts are US dollars.
struct AidenBotSpendRow: Decodable, Equatable, Identifiable, Sendable {
    let botId: String
    let spentUsd: Double
    let periodStart: Date
    let periodEnd: Date
    /// The Bot's monthly limit, or nil when none applies.
    let limitUsd: Double?

    var id: String { botId }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        botId = try AidenBotWire.identifier(
            values,
            forKey: .botId,
            maxLength: AidenRemoteProtocol.maxBotIdentifierLength
        )
        spentUsd = try values.decode(Double.self, forKey: .spentUsd)
        let start = try values.decode(AidenRemoteTimestamp.self, forKey: .periodStart)
        let end = try values.decode(AidenRemoteTimestamp.self, forKey: .periodEnd)
        periodStart = start.date
        periodEnd = end.date
        // Always sent; `null` means no limit applies.
        guard values.contains(.limitUsd) else {
            throw DecodingError.keyNotFound(
                CodingKeys.limitUsd,
                .init(codingPath: decoder.codingPath, debugDescription: "Bot spending limitUsd is required.")
            )
        }
        limitUsd = try values.decodeNil(forKey: .limitUsd) ? nil : values.decode(Double.self, forKey: .limitUsd)
        guard spentUsd.isFinite, spentUsd > 0, spentUsd <= Self.maxAmount,
            limitUsd.map({ $0.isFinite && $0 >= 0 && $0 <= Self.maxAmount }) ?? true,
            periodEnd > periodStart
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .spentUsd,
                in: values,
                debugDescription: "Invalid Bot spending row."
            )
        }
    }

    private static let maxAmount = 1_000_000_000.0
    private enum CodingKeys: String, CodingKey { case botId, spentUsd, periodStart, periodEnd, limitUsd }
}

/// Revision 71: `GET /spending/bots?period=current`. Bots with no spend this
/// period are left out, whether or not a limit applies to them.
struct AidenBotSpendingList: Decodable, Equatable, Sendable {
    static let maxRows = 500

    /// The current spending period's start; absent only on an empty list.
    let periodStart: Date?
    let bots: [AidenBotSpendRow]

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        periodStart = try AidenBotWire.optional(AidenRemoteTimestamp.self, from: values, forKey: .periodStart)?.date
        bots = try values.decode([AidenBotSpendRow].self, forKey: .bots)
        guard bots.count <= Self.maxRows, Set(bots.map(\.botId)).count == bots.count else {
            throw DecodingError.dataCorruptedError(
                forKey: .bots,
                in: values,
                debugDescription: "Invalid Bot spending list."
            )
        }
    }

    /// One Bot's row, or nil when it spent nothing this period.
    func row(forBot botId: String) -> AidenBotSpendRow? {
        bots.first { $0.botId == botId }
    }

    private enum CodingKeys: String, CodingKey { case periodStart, bots }
}

/// Revision 71: the kind of a saved workspace artifact. Kinds this client
/// doesn't know are kept, so a newer Mac's list still decodes.
struct AidenWorkspaceArtifactKind: RawRepresentable, Codable, Hashable, Sendable {
    static let page = Self(rawValue: "page")

    let rawValue: String
}

/// Revision 71: one saved page in a workspace, by name. Never a path.
struct AidenWorkspaceArtifactSummary: Decodable, Equatable, Identifiable, Sendable {
    static let maxTitleLength = 120

    let id: String
    let title: String
    let kind: AidenWorkspaceArtifactKind
    let updatedAt: Date

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        guard Self.isArtifactID(id) else {
            throw DecodingError.dataCorruptedError(forKey: .id, in: values, debugDescription: "Invalid artifact id.")
        }
        title = try AidenBotWire.requiredString(values, forKey: .title, maxLength: Self.maxTitleLength)
        let rawKind = try values.decode(String.self, forKey: .kind)
        guard !rawKind.isEmpty, rawKind.unicodeScalars.count <= 64 else {
            throw DecodingError.dataCorruptedError(
                forKey: .kind, in: values, debugDescription: "Invalid artifact kind.")
        }
        kind = AidenWorkspaceArtifactKind(rawValue: rawKind)
        updatedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt).date
    }

    /// `^[A-Za-z0-9_-]{1,64}$`, the only ids that go into the document route.
    static func isArtifactID(_ value: String) -> Bool {
        (1...64).contains(value.unicodeScalars.count)
            && value.unicodeScalars.allSatisfy { scalar in
                switch scalar.value {
                case 48...57, 65...90, 97...122, 45, 95: true
                default: false
                }
            }
    }

    private enum CodingKeys: String, CodingKey { case id, title, kind, updatedAt }
}

/// Revision 71: `GET /workspaces/{id}/artifacts`, newest first.
struct AidenWorkspaceArtifactList: Decodable, Equatable, Sendable {
    static let maxArtifacts = 100

    let artifacts: [AidenWorkspaceArtifactSummary]
    /// The workspace holds more pages than the list carries.
    let truncated: Bool

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        artifacts = try values.decode([AidenWorkspaceArtifactSummary].self, forKey: .artifacts)
        truncated = try AidenBotWire.optional(Bool.self, from: values, forKey: .truncated) ?? false
        guard artifacts.count <= Self.maxArtifacts, Set(artifacts.map(\.id)).count == artifacts.count else {
            throw DecodingError.dataCorruptedError(
                forKey: .artifacts,
                in: values,
                debugDescription: "Invalid workspace artifact list."
            )
        }
    }

    private enum CodingKeys: String, CodingKey { case artifacts, truncated }
}

struct AidenBrowserRoot: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let label: String
    let location: String
    let policyRevision: String
}

struct AidenBrowserBreadcrumb: Codable, Equatable, Sendable {
    let label: String
    let location: String
}

struct AidenBrowserEntry: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let location: String
}

struct AidenBrowserPage: Codable, Equatable, Sendable {
    let rootId: String
    let label: String
    let breadcrumbs: [AidenBrowserBreadcrumb]
    let entries: [AidenBrowserEntry]
    let nextCursor: String?
}

struct AidenWorkspaceSelection: Codable, Equatable, Sendable {
    let selection: String
    let displayName: String
    let expiresAt: Date
}

enum AidenRemoteClientError: Error, LocalizedError {
    case invalidEndpoint
    case invalidResponse
    case unexpectedStatus(Int)
    case server(statusCode: Int, body: AidenRemoteErrorEnvelope.Body)
    case missingCredential
    case missingTrustConfiguration
    case installationChanged

    var isCredentialRevoked: Bool {
        guard case .server(_, let body) = self else { return false }
        return body.code.rawValue == "credential_revoked"
    }

    /// A 409 from a triage write whose `ifRevision` was stale.
    var isRevisionConflict: Bool {
        guard case .server(409, let body) = self else { return false }
        return body.code.rawValue == "revision_conflict"
    }

    /// The host's triage revision a conflict reported (`details.currentRevision`),
    /// so a write can be sent once more from it.
    var conflictingRevision: Int? {
        guard isRevisionConflict, case .server(_, let body) = self,
            let text = body.details?.currentRevision, let revision = Int(text), revision >= 0
        else { return nil }
        return revision
    }

    /// A 429 the server marked `retryable`. The request was refused before it
    /// ran, so it can be sent again after `serverRetryAfterSeconds`.
    var isRetryableRateLimit: Bool {
        guard case .server(429, let body) = self else { return false }
        return body.retryable
    }

    /// The server's clamped retry delay for a 429, if it named one.
    var serverRetryAfterSeconds: Int? {
        guard case .server(429, let body) = self else { return nil }
        return body.retryAfterDelaySeconds
    }

    var errorDescription: String? {
        switch self {
        case .invalidEndpoint:
            return "The Aiden Agent address is invalid."
        case .invalidResponse:
            return "Aiden Agent returned an invalid response."
        case .unexpectedStatus(let status):
            return "Aiden Agent returned HTTP status \(status)."
        case .server(_, let body):
            return body.message
        case .missingCredential:
            return "This Aiden installation needs to be paired again."
        case .missingTrustConfiguration:
            return "This Aiden installation must be paired again to establish secure server trust."
        case .installationChanged:
            return "The active Aiden Agent changed. Try again on the selected computer."
        }
    }
}

struct AidenManualPairingResult {
    let payload: AidenRemotePairing.PairingPayload
    let exchange: AidenRemotePairing.PairingExchange
}

enum AidenConditionalResult<Value> {
    case notModified
    case modified(Value, etag: String?)
}

extension AidenConditionalResult: Sendable where Value: Sendable {}
extension AidenConditionalResult: Equatable where Value: Equatable {}

/// Byte-bounded LRU cache for HTTP `ETag` / `If-None-Match` conditional GETs.
/// Shared across interactive and probe clients for a single `(instanceId,
/// deviceId, credentialScope, generation)` lease so cached bytes never cross
/// pairings or revocations.
final class AidenConditionalResponseCache: @unchecked Sendable {
    struct Entry: Equatable, Sendable {
        let etag: String
        let data: Data?
    }

    private struct StoredEntry {
        let etag: String
        let data: Data?
        var lastUsed: UInt64
    }

    static let defaultMaxEntries = 128
    static let defaultMaxTotalBytes = 8 * 1_048_576
    static let defaultMaxEntryBytes = 1_048_576
    static let maxEtagBytes = 256

    private let lock = NSLock()
    private let maxEntries: Int
    private let maxTotalBytes: Int
    private let maxEntryBytes: Int
    private var entries: [String: StoredEntry] = [:]
    private var totalBytes = 0
    private var accessClock: UInt64 = 0

    init(
        maxEntries: Int = AidenConditionalResponseCache.defaultMaxEntries,
        maxTotalBytes: Int = AidenConditionalResponseCache.defaultMaxTotalBytes,
        maxEntryBytes: Int = AidenConditionalResponseCache.defaultMaxEntryBytes
    ) {
        self.maxEntries = max(1, maxEntries)
        self.maxTotalBytes = max(1, maxTotalBytes)
        self.maxEntryBytes = max(1, maxEntryBytes)
    }

    var count: Int { lock.withLock { entries.count } }
    var byteCount: Int { lock.withLock { totalBytes } }

    func entry(_ key: String) -> Entry? {
        lock.withLock {
            guard var stored = entries[key] else { return nil }
            accessClock &+= 1
            stored.lastUsed = accessClock
            entries[key] = stored
            return Entry(etag: stored.etag, data: stored.data)
        }
    }

    /// Seeds a persisted disk snapshot's `ETag` so even a cold-launch
    /// conditional request can send `If-None-Match` and short-circuit `304`.
    /// Never overwrites an entry that already holds cached bytes.
    func seedETag(_ key: String, etag: String?) {
        guard let etag, !etag.isEmpty, etag.utf8.count <= Self.maxEtagBytes else { return }
        lock.withLock {
            if entries[key] != nil { return }
            evictIfNeeded(addingBytes: 0)
            accessClock &+= 1
            entries[key] = StoredEntry(etag: etag, data: nil, lastUsed: accessClock)
        }
    }

    func store(_ key: String, etag: String?, data: Data) {
        lock.withLock {
            if let existing = entries.removeValue(forKey: key) {
                totalBytes -= existing.data?.count ?? 0
            }
            guard let etag, !etag.isEmpty,
                etag.utf8.count <= Self.maxEtagBytes,
                data.count <= maxEntryBytes,
                data.count <= maxTotalBytes
            else { return }
            evictIfNeeded(addingBytes: data.count)
            accessClock &+= 1
            entries[key] = StoredEntry(etag: etag, data: data, lastUsed: accessClock)
            totalBytes += data.count
        }
    }

    func removeAll() {
        lock.withLock {
            entries.removeAll()
            totalBytes = 0
        }
    }

    private func evictIfNeeded(addingBytes: Int) {
        while entries.count >= maxEntries || (totalBytes + addingBytes > maxTotalBytes && !entries.isEmpty) {
            guard let lruKey = entries.min(by: { $0.value.lastUsed < $1.value.lastUsed })?.key,
                let removed = entries.removeValue(forKey: lruKey)
            else { break }
            totalBytes -= removed.data?.count ?? 0
        }
    }
}

final class AidenRemoteClient: @unchecked Sendable {
    // A client belongs to one credential scope; cached bytes never cross pairings.
    private let conditionalResponsesLock = NSLock()
    private var _conditionalResponses = AidenConditionalResponseCache()
    private var conditionalResponses: AidenConditionalResponseCache {
        conditionalResponsesLock.withLock { _conditionalResponses }
    }
    private let serverFeatureLock = NSLock()
    private var speechRequestGzipSupported = false
    private var workspaceFileByPathUnsupported = false

    /// Shares a host connection's LRU conditional response cache across its
    /// interactive and probe clients under the same credential lease.
    func attachConditionalResponseCache(_ cache: AidenConditionalResponseCache) {
        conditionalResponsesLock.withLock {
            _conditionalResponses = cache
        }
    }
    private struct EmptyRequest: Encodable {}

    private struct PairingExchangeRequest: Encodable {
        let secret: String
        let deviceName: String
        let deviceType: AidenDeviceType
        let clientVersion: String
        let acceptsDisplayName: Bool?
        let acceptsBotCapabilities: Bool?
        let acceptsProgressCapabilities: Bool?
    }

    private struct DeviceCapabilitiesUpdateRequest: Encodable {
        let accepts: [AidenRemoteCapability]
    }

    private struct DeviceIdentityRequest: Encodable {
        let name: String
    }

    private struct DeviceIdentityResponse: Decodable {
        let name: String
    }

    private struct WorkspaceList: Decodable {
        let workspaces: [AidenWorkspace]
    }

    private struct BrowserRootList: Decodable {
        let roots: [AidenBrowserRoot]
    }

    private struct BrowserSelectionRequest: Encodable {
        let location: String
    }

    private struct ChatCreateRequest: Encodable {
        let workspaceId: String
        let providerId: String?
        let modelId: String?
        /// Revision 51: a chat started under Chats gets a hidden folder of its own. Omitted otherwise.
        let noWorkspace: Bool?
    }

    private struct ChatUpdateRequest: Encodable {
        let title: String
    }

    private struct ChatNewWorktreeRequest: Encodable {
        let text: String
    }

    private struct ChatForkRequest: Encodable {
        struct Summary: Encodable {
            let focus: String?
        }

        let messageId: String
        let position: AidenChatForkPosition
        /// Present only for Fork with summary; `{}` asks for an unfocused summary.
        let summary: Summary?
    }

    /// Revision 64: copy the whole chat into a new chat in another workspace.
    struct ChatContinueInNewChatRequest: Encodable, Equatable {
        struct ContinueIn: Encodable, Equatable {
            let workspaceId: String
        }

        let continueIn: ContinueIn

        init(workspaceId: String) {
            continueIn = ContinueIn(workspaceId: workspaceId)
        }
    }

    private struct ChatForkSummaryCancelResponse: Decodable {
        let cancelled: Bool
    }

    private struct ApprovalRequest: Encodable {
        let decision: AidenApprovalDecision
        /// Omitted (not null) when absent so pre-revision-17 hosts accept it.
        let scope: AidenApprovalScope?

        func encode(to encoder: Encoder) throws {
            var container = encoder.container(keyedBy: CodingKeys.self)
            try container.encode(decision, forKey: .decision)
            try container.encodeIfPresent(scope, forKey: .scope)
        }

        private enum CodingKeys: String, CodingKey { case decision, scope }
    }

    private struct ScheduledTaskList: Decodable { let tasks: [AidenScheduledTask] }
    private struct ScheduledRunList: Decodable { let runs: [AidenScheduledRun] }
    private struct ScheduledRunNotificationList: Decodable {
        let notifications: [AidenScheduledRunNotification]
        let now: Int64
    }
    private struct ScheduledScriptList: Decodable { let scripts: [AidenScheduledScript] }
    private struct ScheduledMcpServerList: Decodable { let servers: [AidenScheduledMcpServer] }
    private struct ScheduledPreviewRequest: Encodable {
        let cron: String
        let timezone: String
        let count: Int
    }

    private let endpoint: URL
    private let credential: String?
    /// Request/response calls, bounded by `SessionPolicy.interactive`.
    private let session: URLSession
    /// Long-lived SSE streams, bounded by `SessionPolicy.stream`.
    private let streamSession: URLSession
    /// Sessions this client created. They hold their delegates strongly until
    /// invalidated, so the client invalidates them when it is released.
    private let ownedSessions: [URLSession]
    /// Pinned trust for the simulator viewer's own stream session. Nil for
    /// clients built around an injected session.
    private let simulatorTransportTrust: AidenSimulatorTransportTrust?

    init(
        installation: AidenInstallation,
        credential: String,
        waitsForConnectivity: Bool = true,
        requestTimeout: TimeInterval = SessionPolicy.idleTimeout
    ) throws {
        guard let pairingTrust = installation.pairingTrust else {
            throw AidenRemoteClientError.missingTrustConfiguration
        }
        endpoint = installation.endpoint
        self.credential = credential
        let trustPolicy = try AidenServerTrustPolicy(pairingTrust: pairingTrust)
        session = Self.makePinnedSession(
            endpoint: installation.endpoint,
            fingerprint: installation.serverSpkiSha256,
            trustPolicy: trustPolicy,
            policy: .interactive,
            waitsForConnectivity: waitsForConnectivity,
            requestTimeout: requestTimeout
        )
        streamSession = Self.makePinnedSession(
            endpoint: installation.endpoint,
            fingerprint: installation.serverSpkiSha256,
            trustPolicy: trustPolicy,
            policy: .stream,
            waitsForConnectivity: waitsForConnectivity,
            requestTimeout: requestTimeout
        )
        ownedSessions = [session, streamSession]
        simulatorTransportTrust = AidenSimulatorTransportTrust(
            host: installation.endpoint.host ?? "",
            port: installation.endpoint.port,
            fingerprint: installation.serverSpkiSha256,
            policy: trustPolicy
        )
    }

    init(endpoint: URL, credential: String?, session: URLSession, streamSession: URLSession? = nil) {
        self.endpoint = endpoint
        self.credential = credential
        self.session = session
        self.streamSession = streamSession ?? session
        ownedSessions = []
        simulatorTransportTrust = nil
    }

    private init(endpoint: URL, ownedSession: URLSession) {
        self.endpoint = endpoint
        credential = nil
        session = ownedSession
        streamSession = ownedSession
        ownedSessions = [ownedSession]
        simulatorTransportTrust = nil
    }

    /// How this client's request/response calls behave on a bad network.
    var requestPolicy: (waitsForConnectivity: Bool, requestTimeout: TimeInterval) {
        (session.configuration.waitsForConnectivity, session.configuration.timeoutIntervalForRequest)
    }

    deinit {
        // Let in-flight work finish, then release the sessions and their
        // delegates. Without this every replaced client leaks both.
        ownedSessions.forEach { $0.finishTasksAndInvalidate() }
    }

    /// Timeouts per call type. The idle timeout doubles as stream liveness:
    /// the server sends an SSE heartbeat comment every 15 s on both transcript
    /// and progress streams, so a stream with no bytes for two heartbeats is
    /// treated as dead and reconnects through the normal recovery path.
    enum SessionPolicy: Equatable {
        case interactive
        case stream

        static let idleTimeout: TimeInterval = 30

        /// Total time one task may take, including waiting for connectivity.
        var resourceTimeout: TimeInterval {
            switch self {
            case .interactive: 5 * 60
            case .stream: 60 * 60
            }
        }

        func configuration(
            waitsForConnectivity: Bool,
            requestTimeout: TimeInterval = SessionPolicy.idleTimeout
        ) -> URLSessionConfiguration {
            let configuration = URLSessionConfiguration.ephemeral
            configuration.waitsForConnectivity = waitsForConnectivity
            configuration.timeoutIntervalForRequest = requestTimeout
            configuration.timeoutIntervalForResource = max(requestTimeout, resourceTimeout)
            configuration.httpCookieAcceptPolicy = .never
            configuration.httpShouldSetCookies = false
            return configuration
        }
    }

    static func pair(
        payload: AidenRemotePairing.PairingPayload,
        deviceName: String,
        deviceType: AidenDeviceType,
        clientVersion: String,
        acceptsBotCapabilities: Bool = AppConfig.botFirstMobileEnabled,
        acceptsProgressCapabilities: Bool = true,
        session injectedSession: URLSession? = nil,
        now: Date = Date()
    ) async throws -> AidenRemotePairing.PairingExchange {
        let payload = try payload.validated(at: now)
        let bootstrap = payload.bootstrap
        let client: AidenRemoteClient
        if let injectedSession {
            client = AidenRemoteClient(endpoint: bootstrap.endpoint, credential: nil, session: injectedSession)
        } else {
            client = AidenRemoteClient(
                endpoint: bootstrap.endpoint,
                ownedSession: makePinnedSession(
                    endpoint: bootstrap.endpoint,
                    fingerprint: bootstrap.serverSpkiSha256,
                    trustPolicy: try AidenServerTrustPolicy(pairingTrust: payload.trust),
                    policy: .interactive
                )
            )
        }
        let request = PairingExchangeRequest(
            secret: bootstrap.secret,
            deviceName: deviceName,
            deviceType: deviceType,
            clientVersion: clientVersion,
            acceptsDisplayName: true,
            acceptsBotCapabilities: acceptsBotCapabilities,
            acceptsProgressCapabilities: acceptsProgressCapabilities
        )
        let exchange: AidenRemotePairing.PairingExchange
        do {
            exchange = try await client.send(
                method: "POST",
                path: ["pairing", "exchange"],
                body: request,
                authenticated: false,
                acceptedStatus: [200]
            )
        } catch let AidenRemoteClientError.server(statusCode, body)
            where statusCode == 400 && body.code.rawValue == "invalid_request"
        {
            // Strict early-v1 desktops reject additive request keys before consuming
            // the one-time secret. Retry once with the frozen four-field shape.
            exchange = try await client.send(
                method: "POST",
                path: ["pairing", "exchange"],
                body: PairingExchangeRequest(
                    secret: bootstrap.secret,
                    deviceName: deviceName,
                    deviceType: deviceType,
                    clientVersion: clientVersion,
                    acceptsDisplayName: nil,
                    acceptsBotCapabilities: nil,
                    acceptsProgressCapabilities: nil
                ),
                authenticated: false,
                acceptedStatus: [200]
            )
        }
        return try exchange.validated(against: bootstrap)
    }

    static func pair(
        manualCode: String,
        endpoint: URL,
        deviceName: String,
        deviceType: AidenDeviceType,
        clientVersion: String,
        acceptsBotCapabilities: Bool = AppConfig.botFirstMobileEnabled,
        acceptsProgressCapabilities: Bool = true,
        bootstrapSession injectedBootstrapSession: URLSession? = nil,
        pairingSession injectedPairingSession: URLSession? = nil,
        now: Date = Date()
    ) async throws -> AidenManualPairingResult {
        let payload = try await manualPairingPayload(
            code: manualCode,
            endpoint: endpoint,
            session: injectedBootstrapSession,
            now: now
        )
        let exchange = try await pair(
            payload: payload,
            deviceName: deviceName,
            deviceType: deviceType,
            clientVersion: clientVersion,
            acceptsBotCapabilities: acceptsBotCapabilities,
            acceptsProgressCapabilities: acceptsProgressCapabilities,
            session: injectedPairingSession,
            now: now
        )
        return AidenManualPairingResult(payload: payload, exchange: exchange)
    }

    static func manualPairingPayload(
        code: String,
        endpoint: URL,
        session injectedSession: URLSession? = nil,
        now: Date = Date()
    ) async throws -> AidenRemotePairing.PairingPayload {
        let normalizedCode = try normalizeManualPairingCode(code)
        guard isCanonicalAidenEndpoint(endpoint) else {
            throw AidenRemoteClientError.invalidEndpoint
        }
        let client =
            injectedSession.map {
                AidenRemoteClient(endpoint: endpoint, credential: nil, session: $0)
            } ?? AidenRemoteClient(endpoint: endpoint, ownedSession: makeSealedBootstrapSession(endpoint: endpoint))
        let sealed: AidenRemotePairing.ManualPairingBootstrap = try await client.send(
            method: "POST",
            path: ["pairing", "manual-bootstrap"],
            body: EmptyRequest(),
            authenticated: false,
            acceptedStatus: [200],
            maximumResponseBytes: AidenRemoteProtocol.maxPairingPayloadBytes * 2
        )
        _ = try sealed.validated(at: now)

        let inputKey = SymmetricKey(data: Data(normalizedCode.utf8))
        let key = HKDF<SHA256>.deriveKey(
            inputKeyMaterial: inputKey,
            salt: sealed.salt,
            info: sealed.keyDerivationInfo,
            outputByteCount: 32
        )
        let nonce: AES.GCM.Nonce
        let sealedBox: AES.GCM.SealedBox
        do {
            nonce = try AES.GCM.Nonce(data: sealed.nonce)
            sealedBox = try AES.GCM.SealedBox(
                nonce: nonce,
                ciphertext: sealed.ciphertext,
                tag: sealed.tag
            )
        } catch {
            throw AidenManualPairingError.invalidBootstrap
        }
        let plaintext: Data
        do {
            plaintext = try AES.GCM.open(
                sealedBox,
                using: key,
                authenticating: sealed.additionalAuthenticatedData
            )
        } catch {
            throw AidenManualPairingError.decryptionFailed
        }
        guard plaintext.count <= AidenRemoteProtocol.maxPairingPayloadBytes else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        let payload = try AidenRemoteJSONDecoder.decodePairingPayload(from: plaintext)
        _ = try payload.validated(at: now)
        guard hostCaseFolded(payload.bootstrap.endpoint) == hostCaseFolded(endpoint),
            payload.bootstrap.expiresAt == sealed.expiresAt
        else {
            throw AidenManualPairingError.endpointMismatch
        }
        return payload
    }

    /// Host names are case-insensitive. Nearby discovery reports the Mac's
    /// Bonjour name with its case ("Office-Mac.local"), while the desktop's
    /// payload carries it lowercased.
    private static func hostCaseFolded(_ url: URL) -> String {
        guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
            return url.absoluteString
        }
        components.host = components.host?.lowercased()
        return components.string ?? url.absoluteString
    }

    static let manualPairingCodeAlphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
    private static let manualPairingCodeAlphabetBytes = Set(manualPairingCodeAlphabet.utf8)

    static func isManualPairingCodeInput(_ value: String) -> Bool {
        value.unicodeScalars.allSatisfy { scalar in
            scalar.isASCII
                && (scalar.value == 32 || scalar.value == 45
                    || (48...57).contains(scalar.value)
                    || (65...90).contains(scalar.value)
                    || (97...122).contains(scalar.value))
        }
    }

    static func normalizeManualPairingCode(_ value: String) throws -> String {
        guard isManualPairingCodeInput(value) else {
            throw AidenManualPairingError.invalidCode
        }
        let normalized =
            value
            .replacingOccurrences(of: "-", with: "")
            .replacingOccurrences(of: " ", with: "")
            .uppercased()
        guard normalized.utf8.count == 20,
            normalized.unicodeScalars.allSatisfy({ $0.isASCII }),
            normalized.utf8.allSatisfy(manualPairingCodeAlphabetBytes.contains)
        else {
            throw AidenManualPairingError.invalidCode
        }
        return normalized
    }

    func server() async throws -> AidenServer {
        let value: AidenServer = try await send(method: "GET", path: ["server"])
        guard value.protocolVersion == AidenRemoteProtocol.version else {
            throw AidenRemoteContractError.invalidProtocolVersion
        }
        serverFeatureLock.withLock {
            speechRequestGzipSupported = value.features.contains(AidenServer.speechRequestGzipFeature)
        }
        return value
    }

    /// Advertises the progress capabilities this client can consume. The
    /// endpoint accepts only the additive progress vocabulary; the response
    /// is the complete device grant list and is validated before persistence.
    func updateDeviceCapabilities(
        accepts: [AidenRemoteCapability]
    ) async throws -> [AidenRemoteCapability] {
        let allowed = AidenRemoteCapability.negotiable
        guard !accepts.isEmpty,
            Set(accepts).count == accepts.count,
            Set(accepts).isSubset(of: allowed)
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        let response: AidenRemoteDeviceCapabilitiesUpdateResponse = try await send(
            method: "POST",
            path: ["device", "capabilities"],
            body: DeviceCapabilitiesUpdateRequest(accepts: accepts)
        )
        return response.capabilities
    }

    func appControls(chatId: String, panelId: String) async throws -> AidenAppControlSnapshot {
        let value: AidenAppControlSnapshot = try await send(
            method: "GET", path: ["chats", chatId, "controls", panelId])
        guard value.isWireSafe else { throw AidenRemoteClientError.invalidResponse }
        return value
    }
    func applyAppControl(chatId: String, panelId: String, operation: AidenAppControlOperation) async throws
        -> AidenAppControlReceipt
    {
        guard operation.isWireSafe else { throw AidenRemoteClientError.invalidResponse }
        let value: AidenAppControlReceipt = try await send(
            method: "POST", path: ["chats", chatId, "controls", panelId], body: operation)
        guard value.isWireSafe, value.operationId == operation.operationId, value.control == operation.control,
            value.value == operation.value
        else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    func appProposal(chatId: String, proposalId: String) async throws -> AidenAppProposalView {
        guard chatId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil,
            proposalId.wholeMatch(of: /^[A-Za-z0-9_-]{1,128}$/) != nil
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenAppProposalView = try await send(
            method: "GET", path: ["chats", chatId, "proposals", proposalId])
        guard value.isWireSafe, value.id == proposalId, value.chatId == chatId else {
            throw AidenRemoteClientError.invalidResponse
        }
        return value
    }

    func respondAppProposal(chatId: String, proposalId: String, decision: AidenAppProposalDecision) async throws
        -> AidenAppProposalView
    {
        guard chatId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil,
            proposalId.wholeMatch(of: /^[A-Za-z0-9_-]{1,128}$/) != nil,
            decision.isWireSafe
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenAppProposalView = try await send(
            method: "POST", path: ["chats", chatId, "proposals", proposalId], body: decision)
        guard value.isWireSafe, value.id == proposalId, value.chatId == chatId else {
            throw AidenRemoteClientError.invalidResponse
        }
        return value
    }

    func taskProgress(chatId: String) async throws -> AidenRemoteChatTaskProgress {
        let value: AidenRemoteChatTaskProgress = try await send(
            method: "GET",
            path: ["chats", chatId, "tasks"]
        )
        guard value.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    func agentRoster(
        chatId: String,
        turnId: String? = nil
    ) async throws -> AidenRemoteChatAgentRoster {
        var query: [URLQueryItem] = []
        if let turnId {
            guard turnId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil else {
                throw AidenRemoteClientError.invalidResponse
            }
            query = [URLQueryItem(name: "turnId", value: turnId)]
        }
        let value: AidenRemoteChatAgentRoster = try await send(
            method: "GET",
            path: ["chats", chatId, "agents"],
            query: query
        )
        guard value.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        if let turnId, value.turnId != turnId {
            throw AidenRemoteClientError.invalidResponse
        }
        return value
    }

    /// Stops one running delegated agent in the chat's current turn and returns
    /// the refreshed current-turn roster. Stopping an agent that already
    /// finished is an idempotent no-op on the Mac, so no idempotency key is sent.
    func interruptAgent(
        chatId: String,
        agentId: String
    ) async throws -> AidenRemoteChatAgentRoster {
        guard agentId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenRemoteChatAgentRoster = try await send(
            method: "POST",
            path: ["chats", chatId, "agents", agentId, "interrupt"]
        )
        guard value.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    private struct AgentSteerRequest: Encodable {
        let instruction: String
    }

    private struct AgentDiscardWorktreeRequest: Encodable {
        let confirmed: Bool
    }

    /// Revision 73 (`agents:control-v1`): deliver steering guidance to an active delegated agent.
    func steerAgent(
        chatId: String,
        agentId: String,
        instruction: String
    ) async throws -> AidenRemoteChatAgentRoster {
        guard agentId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil,
            !instruction.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
            instruction.count <= 8_000,
            !instruction.contains("\u{0}")
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenRemoteChatAgentRoster = try await send(
            method: "POST",
            path: ["chats", chatId, "agents", agentId, "steer"],
            body: AgentSteerRequest(instruction: instruction)
        )
        guard value.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    /// Revision 73 (`agents:control-v1`): re-run a finished delegated agent with freshly resolved authority.
    func retryAgent(
        chatId: String,
        agentId: String
    ) async throws -> AidenRemoteChatAgentRoster {
        guard agentId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenRemoteChatAgentRoster = try await send(
            method: "POST",
            path: ["chats", chatId, "agents", agentId, "retry"]
        )
        guard value.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    /// Revision 73 (`agents:control-v1`): detach an eligible active foreground agent into the background.
    func detachAgent(
        chatId: String,
        agentId: String
    ) async throws -> AidenRemoteChatAgentRoster {
        guard agentId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenRemoteChatAgentRoster = try await send(
            method: "POST",
            path: ["chats", chatId, "agents", agentId, "detach"]
        )
        guard value.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    /// Revision 73 (`agents:control-v1`): discard a terminal agent's retained managed worktree after confirmation.
    func discardAgentWorktree(
        chatId: String,
        agentId: String,
        confirmed: Bool
    ) async throws -> AidenRemoteChatAgentRoster {
        guard confirmed,
            agentId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenRemoteChatAgentRoster = try await send(
            method: "POST",
            path: ["chats", chatId, "agents", agentId, "discard-worktree"],
            body: AgentDiscardWorktreeRequest(confirmed: true)
        )
        guard value.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    private struct AgentQuestionAnswerRequest: Encodable {
        let reply: String
    }

    /// Revision 74 (`agents:questions-v1`): answer one pending blocking question from a delegated agent.
    func answerAgentQuestion(
        chatId: String,
        agentId: String,
        questionId: String,
        reply: String
    ) async throws -> AidenRemoteChatAgentRoster {
        guard agentId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil,
            questionId.wholeMatch(of: /^[A-Za-z0-9._:-]{1,128}$/) != nil,
            !reply.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
            reply.count <= 8_000,
            !reply.contains("\u{0}")
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenRemoteChatAgentRoster = try await send(
            method: "POST",
            path: ["chats", chatId, "agents", agentId, "questions", questionId, "answer"],
            body: AgentQuestionAnswerRequest(reply: reply)
        )
        guard value.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    /// Bounded invocable-skill catalog for one chat. Bot chats are narrowed to
    /// the Bot's currently admitted skills; the catalog is presentation input
    /// only — the Mac re-validates every lease redemption at turn admission.
    func chatSkills(chatId: String) async throws -> AidenRemoteSkillCatalog {
        try await send(method: "GET", path: ["chats", chatId, "skills"])
    }

    func updateDeviceIdentity(name: String) async throws {
        let response: DeviceIdentityResponse = try await send(
            method: "PATCH",
            path: ["device", "identity"],
            body: DeviceIdentityRequest(name: name)
        )
        guard response.name == name else {
            throw AidenRemoteClientError.invalidResponse
        }
    }

    func workspaces() async throws -> [AidenWorkspace] {
        let value: WorkspaceList = try await send(method: "GET", path: ["workspaces"])
        return value.workspaces
    }

    func workspace(id: String) async throws -> AidenWorkspace {
        try await send(method: "GET", path: ["workspaces", id])
    }

    func createWorkspace(
        _ create: AidenWorkspaceCreate,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenWorkspace {
        try await send(
            method: "POST",
            path: ["workspaces"],
            body: create,
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()],
            acceptedStatus: [201]
        )
    }

    func updateWorkspace(
        id: String,
        revision: String,
        patch: AidenWorkspacePatch
    ) async throws -> AidenWorkspace {
        guard patch.name != nil || patch.permission != nil || patch.memoryEnabled != nil else {
            throw AidenRemoteClientError.invalidResponse
        }
        return try await send(
            method: "PATCH",
            path: ["workspaces", id],
            body: patch,
            headers: ["If-Match": revision]
        )
    }

    func createProvider(_ input: AidenProviderCreation, idempotencyKey: UUID) async throws
        -> AidenProviderCreationReceipt
    {
        try await send(
            method: "POST", path: ["providers"], body: input,
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()], acceptedStatus: [201])
    }

    /// Revision 47: the chat's or Bot's spending limit, or `spending: nil` without one.
    func spending(owner: AidenSpendingOwner) async throws -> AidenSpendingStatus {
        try await send(method: "GET", path: try spendingPath(owner))
    }

    /// Adds the limit once more. The revision makes a repeated tap a
    /// `revision_conflict` instead of a second allowance.
    func allowMoreSpending(owner: AidenSpendingOwner, revision: String) async throws -> AidenSpendingStatus {
        try validateRevision(revision)
        return try await send(
            method: "POST",
            path: try spendingPath(owner) + ["allow-more"],
            body: AidenBotSessionActionRequest(),
            headers: ["If-Match": revision]
        )
    }

    private func spendingPath(_ owner: AidenSpendingOwner) throws -> [String] {
        switch owner {
        case .chat(let chatId):
            try validateRemoteIdentifier(chatId)
            return ["chats", chatId, "spending"]
        case .bot(let botId):
            try validateBotIdentifier(botId)
            return ["bots", botId, "spending"]
        }
    }

    /// Revision 49 (`chat:jobs`): what the agent left running for the chat on the Mac.
    func backgroundJobs(chatId: String) async throws -> AidenBackgroundJobs {
        try validateRemoteIdentifier(chatId)
        return try await send(method: "GET", path: ["chats", chatId, "jobs"])
    }

    /// Stops a job and everything it started, and returns the chat's list once
    /// it has ended. A job that already ended comes back as it is.
    func stopBackgroundJob(chatId: String, jobId: String) async throws -> AidenBackgroundJobs {
        try validateRemoteIdentifier(chatId)
        guard jobId.range(of: "^job_[0-9a-f]{8}$", options: .regularExpression) != nil else {
            throw AidenRemoteClientError.invalidResponse
        }
        return try await send(
            method: "POST",
            path: ["chats", chatId, "jobs", jobId, "stop"],
            body: AidenBotSessionActionRequest()
        )
    }

    func memorySettings() async throws -> AidenMemorySettings {
        try await send(method: "GET", path: ["memory", "settings"])
    }

    func updateMemorySettings(revision: String, enabled: Bool) async throws -> AidenMemorySettings {
        try await send(
            method: "PATCH",
            path: ["memory", "settings"],
            body: AidenMemorySettingsMutation(enabled: enabled),
            headers: ["If-Match": revision]
        )
    }

    /// Revision 71: whether this computer keeps itself awake while Aiden works.
    func keepAwake() async throws -> AidenKeepAwakeStatus {
        try await send(method: "GET", path: ["server", "keep-awake"])
    }

    /// Revision 71: turns keep-awake on or off. Send only from a foreground
    /// switch the person turned; a stale revision is a `revision_conflict`.
    func updateKeepAwake(revision: String, enabled: Bool) async throws -> AidenKeepAwakeStatus {
        try validateRevision(revision)
        return try await send(
            method: "PATCH",
            path: ["server", "keep-awake"],
            body: AidenKeepAwakeMutation(enabled: enabled),
            headers: ["If-Match": revision]
        )
    }

    /// Revision 71: this spending period's spend for each Bot that spent
    /// anything, read from the Mac's spending ledger.
    func botSpending() async throws -> AidenBotSpendingList {
        try await send(
            method: "GET",
            path: ["spending", "bots"],
            query: [URLQueryItem(name: "period", value: "current")]
        )
    }

    /// Revision 71: the pages a workspace keeps, newest first.
    func workspaceArtifacts(workspaceId: String) async throws -> AidenWorkspaceArtifactList {
        try validateRemoteIdentifier(workspaceId)
        return try await send(method: "GET", path: ["workspaces", workspaceId, "artifacts"])
    }

    /// Revision 71: one workspace page as a read-only, self-contained HTML
    /// snapshot, drawn in the same sandboxed viewer as chat visuals.
    func workspaceArtifactDocument(
        workspaceId: String,
        artifactId: String,
        scheme: String,
        theme: String
    ) async throws -> String {
        try validateRemoteIdentifier(workspaceId)
        guard AidenWorkspaceArtifactSummary.isArtifactID(artifactId) else {
            throw AidenRemoteClientError.invalidResponse
        }
        return try await sandboxedHTMLDocument(
            path: ["workspaces", workspaceId, "artifacts", artifactId, "document"],
            scheme: scheme,
            theme: theme
        )
    }

    func removeWorkspace(id: String, revision: String) async throws {
        try await sendWithoutResponse(
            method: "DELETE",
            path: ["workspaces", id],
            headers: ["If-Match": revision],
            acceptedStatus: [204]
        )
    }

    func browserRoots() async throws -> [AidenBrowserRoot] {
        let value: BrowserRootList = try await send(
            method: "GET",
            path: ["workspace-browser", "roots"]
        )
        return value.roots
    }

    func browserChildren(location: String, cursor: String? = nil) async throws -> AidenBrowserPage {
        var query = [URLQueryItem(name: "location", value: location)]
        if let cursor { query.append(URLQueryItem(name: "cursor", value: cursor)) }
        return try await send(
            method: "GET",
            path: ["workspace-browser", "children"],
            query: query
        )
    }

    func createWorkspaceSelection(location: String) async throws -> AidenWorkspaceSelection {
        try await send(
            method: "POST",
            path: ["workspace-browser", "selections"],
            body: BrowserSelectionRequest(location: location),
            acceptedStatus: [201]
        )
    }

    func chats(workspaceId: String? = nil) async throws -> [AidenChat] {
        let query = workspaceId.map { [URLQueryItem(name: "workspaceId", value: $0)] } ?? []
        let value: AidenChatListResponse = try await send(method: "GET", path: ["chats"], query: query)
        return value.chats
    }

    func chatSummaries(
        limit: Int = AidenChatSummaryPage.defaultLimit,
        cursor: String? = nil
    ) async throws -> AidenChatSummaryPage {
        guard (1...AidenChatSummaryPage.maximumLimit).contains(limit),
            cursor.map(AidenChatSummaryPage.isValidCursor) ?? true
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        var query = [URLQueryItem(name: "limit", value: String(limit))]
        if let cursor { query.append(URLQueryItem(name: "cursor", value: cursor)) }
        return try await send(
            method: "GET",
            path: ["chat-summaries"],
            query: query
        )
    }

    func chatSummariesConditional(
        limit: Int = AidenChatSummaryPage.defaultLimit,
        cursor: String? = nil,
        ifNoneMatch: String? = nil
    ) async throws -> AidenConditionalResult<AidenChatSummaryPage> {
        guard (1...AidenChatSummaryPage.maximumLimit).contains(limit),
            cursor.map(AidenChatSummaryPage.isValidCursor) ?? true
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        var query = [URLQueryItem(name: "limit", value: String(limit))]
        if let cursor { query.append(URLQueryItem(name: "cursor", value: cursor)) }
        return try await sendConditional(
            method: "GET",
            path: ["chat-summaries"],
            query: query,
            ifNoneMatch: ifNoneMatch
        )
    }

    func preferredChatSummaries(
        advertised: Bool,
        limit: Int = AidenChatSummaryPage.defaultLimit,
        cursor: String? = nil
    ) async throws -> AidenChatSummaryPage {
        guard advertised else {
            guard cursor == nil else { throw AidenRemoteClientError.invalidResponse }
            return AidenChatSummaryPage(legacyChats: try await chats())
        }
        return try await chatSummaries(limit: limit, cursor: cursor)
    }

    func preferredChatSummariesConditional(
        advertised: Bool,
        limit: Int = AidenChatSummaryPage.defaultLimit,
        cursor: String? = nil,
        ifNoneMatch: String? = nil
    ) async throws -> AidenConditionalResult<AidenChatSummaryPage> {
        guard advertised else {
            guard cursor == nil else { throw AidenRemoteClientError.invalidResponse }
            let result: AidenConditionalResult<AidenChatListResponse> = try await sendConditional(
                method: "GET",
                path: ["chats"],
                ifNoneMatch: ifNoneMatch
            )
            switch result {
            case .notModified: return .notModified
            case .modified(let value, let etag):
                return .modified(AidenChatSummaryPage(legacyChats: value.chats), etag: etag)
            }
        }
        return try await chatSummariesConditional(limit: limit, cursor: cursor, ifNoneMatch: ifNoneMatch)
    }

    func usage(range: String = "30d") async throws -> AidenUsageSummary {
        // Revision 71 adds `month`, the host-local calendar month so far.
        guard ["7d", "30d", "90d", "1y", "all", "month"].contains(range) else {
            throw AidenRemoteClientError.invalidResponse
        }
        return try await send(
            method: "GET",
            path: ["usage"],
            query: [URLQueryItem(name: "range", value: range)]
        )
    }

    func chat(id: String) async throws -> AidenChat {
        let value: AidenChat = try await send(method: "GET", path: ["chats", id])
        guard value.id == id else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    /// One page of a chat's visible messages, oldest first. Without `before`
    /// the page ends at the newest message; otherwise it ends just before that
    /// message. A `before` the Mac no longer has is `409 revision_conflict`.
    func messagesWindow(
        chatId: String,
        before: String? = nil,
        limit: Int = AidenChatMessagesWindow.defaultLimit
    ) async throws -> AidenChatMessagesWindow {
        guard (1...AidenChatMessagesWindow.maximumLimit).contains(limit) else {
            throw AidenRemoteClientError.invalidResponse
        }
        var query = [URLQueryItem(name: "limit", value: String(limit))]
        if let before { query.append(URLQueryItem(name: "before", value: before)) }
        let value: AidenChatMessagesWindow = try await send(
            method: "GET",
            path: ["chats", chatId, "messages"],
            query: query
        )
        guard value.chatId == chatId,
            value.messages.count <= limit,
            before.map({ cursor in !value.messages.contains { $0.id == cursor } }) ?? true
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        return value
    }

    func createChat(
        workspaceId: String,
        providerId: String? = nil,
        modelId: String? = nil,
        noWorkspace: Bool = false,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenChat {
        try await send(
            method: "POST",
            path: ["chats"],
            body: ChatCreateRequest(
                workspaceId: workspaceId,
                providerId: providerId,
                modelId: modelId,
                noWorkspace: noWorkspace ? true : nil
            ),
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()],
            acceptedStatus: [201]
        )
    }

    func updateChat(id: String, revision: String, title: String) async throws -> AidenChat {
        try await send(
            method: "PATCH",
            path: ["chats", id],
            body: ChatUpdateRequest(title: title),
            headers: ["If-Match": revision]
        )
    }

    func removeChat(id: String, revision: String) async throws {
        try await sendWithoutResponse(
            method: "DELETE",
            path: ["chats", id],
            headers: ["If-Match": revision],
            acceptedStatus: [204]
        )
    }

    /// Fork a chat at a settled message (contract revision 21). `after` keeps
    /// the chosen reply; `before` cuts just before the chosen prompt and
    /// returns it as `prefill` to edit and resend. A summary focus is sent
    /// only for Fork with summary; pass an empty string for an unfocused
    /// summary and nil for a plain fork.
    func forkChat(
        chatId: String,
        revision: String,
        messageId: String,
        position: AidenChatForkPosition,
        summaryFocus: String? = nil,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenChatForkResult {
        try validateRemoteIdentifier(chatId)
        try validateRemoteIdentifier(messageId)
        try validateRevision(revision)
        let summary = summaryFocus.map { raw -> ChatForkRequest.Summary in
            let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            return ChatForkRequest.Summary(focus: trimmed.isEmpty ? nil : trimmed)
        }
        // The Mac measures in UTF-16 code units, so match it exactly.
        if let focus = summary?.focus,
            focus.utf16.count > AidenChatForkSummary.maximumFocusLength
        {
            throw AidenRemoteClientError.invalidResponse
        }
        let result: AidenChatForkResult = try await send(
            method: "POST",
            path: ["chats", chatId, "fork"],
            body: ChatForkRequest(messageId: messageId, position: position, summary: summary),
            headers: [
                "If-Match": revision,
                "Idempotency-Key": idempotencyKey.uuidString.lowercased(),
            ],
            acceptedStatus: [201]
        )
        // The fork is a new chat that records this source and cut point.
        guard result.chat.id != chatId,
            let lineage = result.chat.forkedFrom,
            lineage.chatId == chatId,
            lineage.messageId == messageId,
            lineage.position == position,
            position == .before || result.prefill == nil
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        return result
    }

    /// Continue a chat whose workspace folder is gone in a new chat in
    /// another workspace (revision 64). The Mac copies the whole transcript,
    /// leaves the original as it is and returns the new chat with no prefill.
    func continueChatInNewChat(
        chatId: String,
        revision: String,
        workspaceId: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenChatForkResult {
        try validateRemoteIdentifier(chatId)
        try validateRemoteIdentifier(workspaceId)
        try validateRevision(revision)
        let result: AidenChatForkResult = try await send(
            method: "POST",
            path: ["chats", chatId, "fork"],
            body: ChatContinueInNewChatRequest(workspaceId: workspaceId),
            headers: [
                "If-Match": revision,
                "Idempotency-Key": idempotencyKey.uuidString.lowercased(),
            ],
            acceptedStatus: [201]
        )
        // A new chat in the chosen workspace that records this chat as its source.
        guard result.chat.id != chatId,
            result.chat.workspaceId == workspaceId,
            result.chat.forkedFrom?.chatId == chatId,
            result.prefill == nil
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        return result
    }

    /// Ask the Mac to try a failed fork summary again.
    func retryForkSummary(chatId: String) async throws -> AidenChat {
        try await forkSummaryAction(chatId: chatId, action: "retry")
    }

    /// Continue the fork without its summary; queued messages then send.
    func skipForkSummary(chatId: String) async throws -> AidenChat {
        try await forkSummaryAction(chatId: chatId, action: "skip")
    }

    /// Stop a pending fork summary. Returns false when none was running.
    func cancelForkSummary(chatId: String) async throws -> Bool {
        try validateRemoteIdentifier(chatId)
        let response: ChatForkSummaryCancelResponse = try await send(
            method: "POST",
            path: ["chats", chatId, "fork-summary", "cancel"]
        )
        return response.cancelled
    }

    private func forkSummaryAction(chatId: String, action: String) async throws -> AidenChat {
        try validateRemoteIdentifier(chatId)
        let chat: AidenChat = try await send(
            method: "POST",
            path: ["chats", chatId, "fork-summary", action]
        )
        guard chat.id == chatId else { throw AidenRemoteClientError.invalidResponse }
        return chat
    }

    /// Report that the user viewed a chat, clearing its unread marker on every
    /// surface. With a message id the marker lands exactly on what was shown.
    func markInboxRead(through row: AidenChatSummary, supportsMessagesWindow: Bool) async throws {
        if let id = row.inbox.lastAssistantMessageId {
            try await markChatRead(id: row.id, throughMessageId: id)
            return
        }
        let tail: String
        let transcriptRevision: String
        if supportsMessagesWindow {
            let window = try await messagesWindow(chatId: row.id, limit: 1)
            guard let id = window.messages.last?.id else { throw AidenRemoteClientError.invalidResponse }
            tail = id
            transcriptRevision = window.revision
        } else {
            let detail = try await chat(id: row.id)
            guard let id = detail.messages.last?.id else { throw AidenRemoteClientError.invalidResponse }
            tail = id
            transcriptRevision = detail.revision
        }
        // A window carries the full-chat revision, distinct from a summary revision.
        if supportsMessagesWindow || transcriptRevision != row.revision {
            var cursor: String?
            var seen = Set<String>()
            while true {
                let page = try await chatSummaries(cursor: cursor)
                if let current = page.summaries.first(where: { $0.id == row.id }) {
                    guard current.revision == row.revision else { throw AidenRemoteClientError.invalidResponse }
                    break
                }
                guard seen.count < 99, let next = page.nextCursor, seen.insert(next).inserted else {
                    throw AidenRemoteClientError.invalidResponse
                }
                cursor = next
            }
        }
        try await markChatRead(id: row.id, throughMessageId: tail)
    }

    func markChatRead(id: String, throughMessageId: String? = nil) async throws {
        try await sendWithoutResponse(
            method: "POST",
            path: ["chats", id, "read"],
            body: try JSONEncoder().encode(ChatReadRequest(throughMessageId: throughMessageId)),
            headers: [:],
            acceptedStatus: [204]
        )
    }

    /// Pin, mark done or snooze a chat for every surface paired to the Mac.
    /// `ifRevision` is the triage revision the row last showed (0 for none);
    /// a stale one is a 409 `revision_conflict` and nothing changes.
    func setChatTriage(
        chatId: String,
        change: AidenChatTriageChange,
        ifRevision: Int?,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenChatTriageResult {
        try validateRemoteIdentifier(chatId)
        let result: AidenChatTriageResult = try await send(
            method: "POST",
            path: ["chats", chatId, "triage"],
            body: ChatTriageRequest(change: change, ifRevision: ifRevision),
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()]
        )
        guard result.chatId == chatId else { throw AidenRemoteClientError.invalidResponse }
        return result
    }

    func uploadAttachment(
        chatId: String,
        upload: AidenAttachmentUpload
    ) async throws -> AidenAttachmentReference {
        try await uploadAttachment(chatId: chatId, upload: upload, rawImages: false, progress: nil)
    }

    /// Stages one upload for the chat's next turn. With `rawImages` (the device
    /// holds `attachments:raw`, revision 50) a PNG or JPEG picture goes as its
    /// own bytes. `progress` hears the share of the request body sent, 0 to 1.
    func uploadAttachment(
        chatId: String,
        upload: AidenAttachmentUpload,
        rawImages: Bool,
        progress: (@Sendable (Double) -> Void)?
    ) async throws -> AidenAttachmentReference {
        try await stageUpload(
            path: ["chats", chatId, "attachments"],
            upload: upload,
            rawImages: rawImages,
            progress: progress
        )
    }

    func removeAttachment(chatId: String, attachmentId: String) async throws {
        try await sendWithoutResponse(
            method: "DELETE",
            path: ["chats", chatId, "attachments", attachmentId],
            headers: [:],
            acceptedStatus: [204]
        )
    }

    func attachmentContent(chatId: String, attachmentId: String) async throws -> AidenAttachmentContent {
        var request = try makeRequest(
            method: "GET",
            path: ["chats", chatId, "attachments", attachmentId, "content"],
            query: [],
            body: nil,
            headers: [:],
            authenticated: true
        )
        request.setValue("image/jpeg, image/png", forHTTPHeaderField: "Accept")
        let (data, response) = try await boundedData(
            for: request,
            maximumBytes: AidenAttachmentImageValidation.maximumBytes
        )
        try validate(response: response, data: data, acceptedStatus: [200])
        guard let response = response as? HTTPURLResponse,
            let rawContentType = response.value(forHTTPHeaderField: "Content-Type"),
            let contentType = rawContentType.split(separator: ";", maxSplits: 1).first?
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .lowercased(),
            contentType == "image/jpeg" || contentType == "image/png"
        else { try rejectContractResponse() }
        return AidenAttachmentContent(data: data, mimeType: contentType)
    }

    /// Revision 35 (`chat-visual-viewer-v1`): the self-contained HTML page
    /// that draws one visual interactively. `scheme` is `light` or `dark`;
    /// `theme` is a preset id from `protocol/aiden-appearance-v1.json`.
    func visualDocument(
        chatId: String,
        visualId: String,
        scheme: String,
        theme: String
    ) async throws -> String {
        try validateRemoteIdentifier(chatId)
        try validateSafeIdentifier(visualId, maximumScalars: AidenRemoteProtocol.maxVisualIdentifierLength)
        return try await sandboxedHTMLDocument(
            path: ["chats", chatId, "visuals", visualId, "document"],
            scheme: scheme,
            theme: theme
        )
    }

    /// The viewer document a visual or a workspace page draws in: HTML only,
    /// bounded after transparent gzip decoding.
    private func sandboxedHTMLDocument(path: [String], scheme: String, theme: String) async throws -> String {
        guard scheme == "light" || scheme == "dark",
            AidenRemoteProtocol.isVisualThemeIdentifier(theme)
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        var request = try makeRequest(
            method: "GET",
            path: path,
            query: [
                URLQueryItem(name: "scheme", value: scheme),
                URLQueryItem(name: "theme", value: theme),
            ],
            body: nil,
            headers: [:],
            authenticated: true
        )
        // URLSession offers and transparently decodes gzip; the bound below
        // applies to the decoded document.
        request.setValue("text/html", forHTTPHeaderField: "Accept")
        let (data, response) = try await boundedData(
            for: request,
            maximumBytes: AidenRemoteProtocol.maxVisualDocumentBytes
        )
        try validate(response: response, data: data, acceptedStatus: [200])
        guard let response = response as? HTTPURLResponse,
            let rawContentType = response.value(forHTTPHeaderField: "Content-Type"),
            rawContentType.split(separator: ";", maxSplits: 1).first?
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .lowercased() == "text/html",
            !data.isEmpty,
            let html = String(data: data, encoding: .utf8)
        else { try rejectContractResponse() }
        return html
    }

    /// Revision 46 (`chat-browser-recordings-v1`): the video a completed
    /// `browser_recording_stop` step in this chat saved. Only MP4 or WebM, at
    /// most the recorder's 128 MiB limit, with the no-store and nosniff
    /// headers, is accepted.
    func browserRecording(chatId: String, recordingId: String) async throws -> AidenBrowserRecordingContent {
        try validateRemoteIdentifier(chatId)
        guard AidenBrowserRecordingRecap.isRecordingID(recordingId) else {
            throw AidenRemoteClientError.invalidResponse
        }
        var request = try makeRequest(
            method: "GET",
            path: ["chats", chatId, "recordings", recordingId],
            query: [],
            body: nil,
            headers: [:],
            authenticated: true
        )
        request.setValue("video/mp4, video/webm", forHTTPHeaderField: "Accept")
        let (data, response) = try await boundedData(
            for: request,
            maximumBytes: AidenBrowserRecordingRecap.maxSizeBytes
        )
        try validate(response: response, data: data, acceptedStatus: [200])
        guard let httpResponse = response as? HTTPURLResponse,
            let contentType = httpResponse.value(forHTTPHeaderField: "Content-Type")?
                .split(separator: ";", maxSplits: 1).first?
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .lowercased(),
            let mimeType = AidenBrowserRecordingRecap.MimeType(rawValue: contentType),
            httpResponse.value(forHTTPHeaderField: "Cache-Control")?.lowercased() == "no-store",
            httpResponse.value(forHTTPHeaderField: "X-Content-Type-Options")?.lowercased() == "nosniff",
            !data.isEmpty
        else {
            try rejectContractResponse()
        }
        return AidenBrowserRecordingContent(data: data, mimeType: mimeType)
    }

    /// Revision 53 (`chat:new-worktree`, with `git:write`): the Mac makes a
    /// worktree named from `text`, the chat's first message, and moves the
    /// still-empty chat into it. It sends nothing; the turn follows as usual.
    /// A long message sends only its first 4,000 characters for the name.
    func moveChatToNewWorktree(
        id: String,
        revision: String,
        text: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenChatNewWorktree {
        let seed = AidenChatNewWorktree.branchSeed(from: text)
        let moved: AidenChatNewWorktree = try await send(
            method: "POST",
            path: ["chats", id, "worktree"],
            body: ChatNewWorktreeRequest(text: seed),
            headers: [
                "If-Match": revision,
                "Idempotency-Key": idempotencyKey.uuidString.lowercased(),
            ],
            // Fetching the base branch and checking it out can take a while.
            timeoutInterval: 120
        )
        guard moved.chat.id == id, moved.chat.messages.isEmpty else {
            throw AidenRemoteClientError.invalidResponse
        }
        return moved
    }

    func modelCatalog() async throws -> AidenModelCatalog {
        try await send(method: "GET", path: ["models"])
    }

    func modelCatalogConditional(ifNoneMatch: String? = nil) async throws -> AidenConditionalResult<AidenModelCatalog> {
        try await sendConditional(method: "GET", path: ["models"], ifNoneMatch: ifNoneMatch)
    }

    // MARK: - Bots

    func setBotMessaging(enabled: Bool) async throws -> AidenBotMessagingSettings {
        try await send(method: "PUT", path: ["bots", "messaging"], body: AidenBotMessagingSettings(enabled: enabled))
    }

    func bots() async throws -> AidenBotList {
        try await send(method: "GET", path: ["bots"])
    }

    func botsConditional(ifNoneMatch: String? = nil) async throws -> AidenConditionalResult<AidenBotList> {
        try await sendConditional(method: "GET", path: ["bots"], ifNoneMatch: ifNoneMatch)
    }

    func bot(id: String) async throws -> AidenBotDetail {
        try validateBotIdentifier(id)
        let detail: AidenBotDetail = try await send(method: "GET", path: ["bots", id])
        return try validatedBotDetail(detail, expectedID: id)
    }

    func createBot(
        _ create: AidenBotCreateRequest,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenBotDetail {
        try await send(
            method: "POST",
            path: ["bots"],
            body: create,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [201]
        )
    }

    func updateBotIdentity(
        id: String,
        revision: String,
        patch: AidenBotIdentityPatch
    ) async throws -> AidenBotDetail {
        try validateBotIdentifier(id)
        try validateRevision(revision)
        let detail: AidenBotDetail = try await send(
            method: "PATCH",
            path: ["bots", id],
            body: patch,
            headers: ["If-Match": revision]
        )
        return try validatedBotDetail(detail, expectedID: id)
    }

    /// Permanently erases a Bot (`bot-delete-v1`). A 404 means the Bot is
    /// already gone, which is the outcome the caller asked for.
    func deleteBot(id: String, revision: String) async throws {
        try validateBotIdentifier(id)
        try validateRevision(revision)
        try await sendWithoutResponse(
            method: "DELETE",
            path: ["bots", id],
            headers: ["If-Match": revision],
            acceptedStatus: [204, 404]
        )
    }

    func botConversations(
        query: AidenBotConversationQuery
    ) async throws -> AidenBotConversationPage {
        var queryItems: [URLQueryItem] = []
        if let cursor = query.cursor {
            queryItems.append(URLQueryItem(name: "cursor", value: cursor))
        }
        if let search = query.query {
            queryItems.append(URLQueryItem(name: "query", value: search))
        }
        if let botId = query.botId {
            queryItems.append(URLQueryItem(name: "botId", value: botId))
        }
        if let limit = query.limit {
            queryItems.append(URLQueryItem(name: "limit", value: String(limit)))
        }
        let page: AidenBotConversationPage = try await send(
            method: "GET",
            path: ["bot-conversations"],
            query: queryItems
        )
        if let botId = query.botId,
            !page.conversations.allSatisfy({ $0.botId == botId })
        {
            throw AidenRemoteClientError.invalidResponse
        }
        return page
    }

    func botConversations() async throws -> AidenBotConversationPage {
        try await botConversations(query: AidenBotConversationQuery())
    }

    func createBotChat(
        botId: String,
        request: AidenBotChatCreateRequest,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenChat {
        try validateBotIdentifier(botId)
        let response: AidenBotChatCreateResponse = try await send(
            method: "POST",
            path: ["bots", botId, "chats"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [201]
        )
        guard response.chat.botId == botId else {
            throw AidenRemoteClientError.invalidResponse
        }
        return response.chat
    }

    func botCapabilityCatalog(botId: String? = nil) async throws -> AidenBotCapabilityCatalog {
        if let botId { try validateBotIdentifier(botId) }
        return try await send(
            method: "GET",
            path: ["bot-capabilities"],
            query: botId.map { [URLQueryItem(name: "botId", value: $0)] } ?? []
        )
    }

    func updateBotAccess(
        botId: String,
        revision: String,
        update: AidenBotAccessUpdate
    ) async throws -> AidenBotAccessView {
        try validateBotIdentifier(botId)
        try validateRevision(revision)
        let response: AidenBotAccessView = try await send(
            method: "PATCH",
            path: ["bots", botId, "capabilities"],
            body: update,
            headers: ["If-Match": revision]
        )
        guard response.botId == botId else {
            throw AidenRemoteClientError.invalidResponse
        }
        return response
    }

    // MARK: Contract revision 25: durable Bot sessions

    func botSession(botId: String) async throws -> AidenBotSession {
        try validateBotIdentifier(botId)
        let session: AidenBotSession = try await send(method: "GET", path: ["bots", botId, "session"])
        guard session.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return session
    }

    /// The Bot's live session stream. Without `lastEventId`, the first frame is
    /// always a snapshot; every frame must name this Bot.
    func botSessionEvents(botId: String) -> AsyncThrowingStream<AidenBotSessionEvent, Error> {
        botSessionEvents(botId: botId, lastEventId: nil)
    }

    /// Revision 73: opens `/bots/{botId}/session/events` with an optional
    /// `Last-Event-ID: <epoch>:<seq>` header for ring-journal resume. Never
    /// appends a `?after=` query parameter so revision <= 72 Macs accept the
    /// request unchanged.
    func botSessionEvents(botId: String, lastEventId: String?) -> AsyncThrowingStream<AidenBotSessionEvent, Error> {
        do {
            try validateBotIdentifier(botId)
        } catch {
            return AsyncThrowingStream { $0.finish(throwing: error) }
        }
        var headers: [String: String] = [:]
        if let lastEventId, !lastEventId.isEmpty {
            headers["Last-Event-ID"] = lastEventId
        }
        return sseStream(
            path: ["bots", botId, "session", "events"],
            after: 0,
            parser: AidenBotSessionSSEParser(),
            headers: headers
        ) { event in
            guard event.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        }
    }

    func sendBotMessage(
        botId: String,
        request: AidenBotMessageRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotMessageReceipt {
        try validateBotIdentifier(botId)
        return try await send(
            method: "POST",
            path: ["bots", botId, "messages"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200, 201, 202]
        )
    }

    /// Revision 33 (`bot-attachments-v1`): stages one image or text file for
    /// this device's next message to the Bot. The reference is single-use.
    func uploadBotAttachment(botId: String, upload: AidenAttachmentUpload) async throws -> AidenAttachmentReference {
        try await uploadBotAttachment(botId: botId, upload: upload, rawImages: false, progress: nil)
    }

    /// Revision 50: as above, with a picture sent as its own bytes while the
    /// device holds `attachments:raw`, and the upload's progress.
    func uploadBotAttachment(
        botId: String,
        upload: AidenAttachmentUpload,
        rawImages: Bool,
        progress: (@Sendable (Double) -> Void)?
    ) async throws -> AidenAttachmentReference {
        try validateBotIdentifier(botId)
        return try await stageUpload(
            path: ["bots", botId, "attachments"],
            upload: upload,
            rawImages: rawImages,
            progress: progress
        )
    }

    /// One `POST …/attachments`: a picture as raw bytes when allowed (revision
    /// 50), otherwise the JSON envelope every Mac takes. The reply is the same.
    private func stageUpload(
        path: [String],
        upload: AidenAttachmentUpload,
        rawImages: Bool,
        progress: (@Sendable (Double) -> Void)?
    ) async throws -> AidenAttachmentReference {
        let body: Data
        var headers: [String: String] = [:]
        if rawImages, let raw = AidenRawAttachmentUpload(upload) {
            body = raw.data
            headers["Content-Type"] = raw.mimeType
            headers[AidenRawAttachmentUpload.nameHeader] = raw.encodedName
        } else {
            body = try JSONEncoder().encode(upload)
        }
        let request = try makeRequest(
            method: "POST",
            path: path,
            query: [],
            body: body,
            headers: headers,
            authenticated: true
        )
        let delegate = progress.map(AidenUploadProgressDelegate.init(onProgress:))
        let (data, response) = try await boundedData(
            for: request,
            maximumBytes: AidenRemoteProtocol.maxJSONBodyBytes,
            delegate: delegate
        )
        try validate(response: response, data: data, acceptedStatus: [201])
        do {
            return try AidenRemoteJSONDecoder.decode(
                AidenAttachmentReference.self,
                from: data,
                maximumBytes: AidenRemoteProtocol.maxJSONBodyBytes
            )
        } catch {
            AidenDiagnostics.record(.contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
            throw AidenRemoteClientError.invalidResponse
        }
    }

    /// Drops a staged upload the person removed before sending.
    func removeBotAttachment(botId: String, attachmentId: String) async throws {
        try validateBotIdentifier(botId)
        try await sendWithoutResponse(
            method: "DELETE",
            path: ["bots", botId, "attachments", attachmentId],
            headers: [:],
            acceptedStatus: [204]
        )
    }

    func resumeBotSession(botId: String, idempotencyKey: UUID) async throws -> AidenBotSessionStateView {
        try await botSessionAction("resume", botId: botId, idempotencyKey: idempotencyKey)
    }

    func dismissBotSession(botId: String, idempotencyKey: UUID) async throws -> AidenBotSessionStateView {
        try await botSessionAction("dismiss", botId: botId, idempotencyKey: idempotencyKey)
    }

    func stopBotSession(botId: String, idempotencyKey: UUID) async throws -> AidenBotSessionStateView {
        try await botSessionAction("stop", botId: botId, idempotencyKey: idempotencyKey)
    }

    private func botReceipt<Receipt: Decodable, Body: Encodable>(
        botId: String,
        id: String,
        validateID: ((String) throws -> Void)? = nil,
        pathSuffix: [String],
        body: Body,
        idempotencyKey: UUID? = nil,
        matches: (Receipt) -> Bool
    ) async throws -> Receipt {
        try validateBotIdentifier(botId)
        try validateID?(id)
        let receipt: Receipt = try await send(
            method: "POST",
            path: ["bots", botId] + pathSuffix,
            body: body,
            headers: idempotencyKey.map(idempotencyHeaders) ?? [:],
            acceptedStatus: [200]
        )
        guard matches(receipt) else { throw AidenRemoteClientError.invalidResponse }
        return receipt
    }

    /// Answers the Bot's waiting A–E question. The request UUID is the idempotency key,
    /// so a retried answer replays the same receipt.
    func answerBotQuestion(
        botId: String,
        waitId: String,
        request: AidenQuestionRespondRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotQuestionAnswerReceipt {
        try await botReceipt(
            botId: botId, id: waitId,
            pathSuffix: ["questions", waitId, "answer"],
            body: request, idempotencyKey: idempotencyKey
        ) { $0.waitId == waitId }
    }

    // MARK: Contract revision 61: Bot UX on phones

    /// `bot:settings-changes`: Apply or Dismiss a held change, or Undo a receipt.
    /// No Idempotency-Key: the Mac serializes and compare-and-swaps each change.
    func respondBotSettingsChange(botId: String, changeId: String, decision: AidenBotSettingsChangeDecision)
        async throws -> AidenBotSettingsChangeReceipt
    {
        try await botReceipt(
            botId: botId, id: changeId, validateID: { try self.validateSafeIdentifier($0, maximumScalars: 160) },
            pathSuffix: ["settings-changes", changeId, "respond"],
            body: AidenBotUXDecisionRequest(decision: decision),
            matches: { $0.changeId == changeId }
        )
    }

    /// `bot:suggestions`: Add or Not now on a suggested skill.
    func respondBotSkillProposal(botId: String, proposalId: String, decision: AidenBotSkillProposalDecision)
        async throws -> AidenBotSkillProposalReceipt
    {
        try await botReceipt(
            botId: botId, id: proposalId, validateID: { try self.validateSafeIdentifier($0, maximumScalars: 160) },
            pathSuffix: ["skill-proposals", proposalId, "respond"],
            body: AidenBotUXDecisionRequest(decision: decision),
            matches: { $0.proposalId == proposalId }
        )
    }

    /// `bot:suggestions`: Keep or Not now on a proposed lesson.
    func respondBotLesson(botId: String, lessonId: String, decision: AidenBotLessonDecision) async throws
        -> AidenBotLessonReceipt
    {
        try await botReceipt(
            botId: botId, id: lessonId, validateID: { try self.validateSafeIdentifier($0, maximumScalars: 160) },
            pathSuffix: ["lessons", lessonId, "respond"],
            body: AidenBotUXDecisionRequest(decision: decision),
            matches: { $0.lessonId == lessonId }
        )
    }

    /// `bot:suggestions`: Undo on a Learned line.
    func removeBotLesson(botId: String, lessonId: String) async throws -> AidenBotLessonReceipt {
        try await botReceipt(
            botId: botId, id: lessonId, validateID: { try self.validateSafeIdentifier($0, maximumScalars: 160) },
            pathSuffix: ["lessons", lessonId, "remove"],
            body: AidenEmptyObject(),
            matches: { $0.lessonId == lessonId }
        )
    }

    /// `bot:suggestions`: Undo on a Tidied memory line.
    func undoBotLearning(botId: String, changeId: String) async throws -> AidenBotLearningUndoReceipt {
        try await botReceipt(
            botId: botId, id: changeId, validateID: { try self.validateSafeIdentifier($0, maximumScalars: 160) },
            pathSuffix: ["learning", changeId, "undo"],
            body: AidenEmptyObject(),
            matches: { $0.changeId == changeId && $0.undone }
        )
    }

    /// `approvals:settings`: the Mac's approval mode.
    func approvalMode() async throws -> AidenApprovalModeView {
        try await send(method: "GET", path: ["approvals", "mode"])
    }

    func setApprovalMode(_ mode: AidenApprovalMode) async throws -> AidenApprovalModeView {
        try await send(
            method: "PUT", path: ["approvals", "mode"], body: AidenApprovalModeRequest(mode: mode),
            acceptedStatus: [200])
    }

    /// `approvals:settings`: the Mac's rules page.
    func approvalRules() async throws -> AidenApprovalRulesView {
        try await send(method: "GET", path: ["approvals", "rules"])
    }

    func approvalRulePicker() async throws -> AidenApprovalRulePicker {
        try await send(method: "GET", path: ["approvals", "rules", "picker"])
    }

    func addApprovalRule(_ request: AidenApprovalRuleAddRequest) async throws -> AidenApprovalRulesView {
        try await send(method: "POST", path: ["approvals", "rules"], body: request, acceptedStatus: [200])
    }

    func changeApprovalRule(_ request: AidenApprovalRuleChangeRequest) async throws -> AidenApprovalRulesView {
        try await send(method: "POST", path: ["approvals", "rules", "change"], body: request, acceptedStatus: [200])
    }

    func removeApprovalRule(_ request: AidenApprovalRuleRemoveRequest) async throws -> AidenApprovalRulesView {
        try await send(method: "POST", path: ["approvals", "rules", "remove"], body: request, acceptedStatus: [200])
    }

    // MARK: Contract revision 37: Bot hand-offs and pause (`bot:handoffs`)

    /// Revision 56. A receipt acknowledges the operation; only the session feed settles its card.
    func respondBotPlan(botId: String, planId: String, request: AidenBotPlanRespondRequest, idempotencyKey: UUID)
        async throws -> AidenBotPlanRespondReceipt
    {
        try await botReceipt(
            botId: botId, id: planId, validateID: AidenBotHandoffWire.validateWaitID,
            pathSuffix: ["plans", planId, "respond"],
            body: request, idempotencyKey: idempotencyKey
        ) { $0.planId == planId }
    }

    /// Answers an offered access choice. Only the opaque wait ID and choice leave the phone.
    func answerBotAccessRequest(
        botId: String, waitId: String, request: AidenBotAccessAnswerRequest, idempotencyKey: UUID
    ) async throws -> AidenBotAccessAnswerReceipt {
        try validateBotIdentifier(botId)
        try validateBotWaitIdentifier(waitId)
        return try await send(
            method: "POST", path: ["bots", botId, "access-requests", waitId, "answer"],
            body: request, headers: idempotencyHeaders(idempotencyKey), acceptedStatus: [200])
    }

    /// Answers the hand-off the Bot waits on: Done or Skip, with an optional
    /// note. The request UUID is the idempotency key, so a retried answer
    /// replays the same receipt. `409 handoff_expired` means nothing waits.
    func answerBotHandoff(
        botId: String,
        waitId: String,
        request: AidenBotHandoffAnswerRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotHandoffAnswerReceipt {
        try await botReceipt(
            botId: botId, id: waitId, validateID: validateBotWaitIdentifier,
            pathSuffix: ["handoffs", waitId, "answer"],
            body: request, idempotencyKey: idempotencyKey
        ) { $0.waitId == waitId }
    }

    /// Asks the Mac to bring a hand-off (a sign-in) forward. It leaves the
    /// wait open; `opened` is false when no Aiden window could show it.
    func openBotHandoffOnMac(
        botId: String,
        waitId: String,
        idempotencyKey: UUID
    ) async throws -> AidenBotHandoffOpenOnMacReceipt {
        try await botReceipt(
            botId: botId, id: waitId, validateID: validateBotWaitIdentifier,
            pathSuffix: ["handoffs", waitId, "open-on-mac"],
            body: AidenBotSessionActionRequest(), idempotencyKey: idempotencyKey
        ) { $0.waitId == waitId }
    }

    /// Contract revision 42 (`bot:issues`): carries out one action a card
    /// offers. The request UUID is the idempotency key, so a retried action
    /// replays its receipt instead of running the host action twice.
    func actOnBotIssue(
        botId: String,
        issueId: String,
        request: AidenBotIssueActRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotIssueActReceipt {
        try validateBotIdentifier(botId)
        try AidenRemoteIssueWire.validateID(issueId, field: "issueId")
        return try await send(
            method: "POST",
            path: ["bots", botId, "issues", issueId, "act"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200]
        )
    }

    /// Pauses the Bot: a running reply stops, and nothing runs until it is resumed.
    func pauseBot(botId: String, idempotencyKey: UUID) async throws -> AidenBotSessionStateView {
        try await botSessionAction("pause", botId: botId, idempotencyKey: idempotencyKey)
    }

    /// Resumes a paused Bot (`DELETE /bots/{botId}/pause`, no body). A reply
    /// the pause cut short comes back interrupted.
    func unpauseBot(botId: String, idempotencyKey: UUID) async throws -> AidenBotSessionStateView {
        try validateBotIdentifier(botId)
        return try await send(
            method: "DELETE",
            path: ["bots", botId, "pause"],
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200]
        )
    }

    private func botSessionAction(
        _ action: String,
        botId: String,
        idempotencyKey: UUID
    ) async throws -> AidenBotSessionStateView {
        try validateBotIdentifier(botId)
        return try await send(
            method: "POST",
            path: ["bots", botId, action],
            body: AidenBotSessionActionRequest(),
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200, 202]
        )
    }

    // MARK: Approved Bot pairs (`bot:peers`)
    func botPeerSettings(botId: String) async throws -> AidenPeerSettings {
        try AidenPeerWire.id(botId)
        let value: AidenPeerSettings = try await send(
            method: "GET", path: ["bots", botId, "peers"], maximumResponseBytes: 900 * 1024)
        guard value.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }
    func botPeerCatalog(botId: String) async throws -> AidenPeerCatalog {
        try AidenPeerWire.id(botId)
        let value: AidenPeerCatalog = try await send(
            method: "GET", path: ["bots", botId, "peers", "catalog"], maximumResponseBytes: 900 * 1024)
        guard value.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }
    func mutateBotPeers(_ request: AidenPeerMutation) async throws -> AidenPeerMutationResult {
        try request.validate()
        let body = try JSONEncoder().encode(request)
        guard body.count <= 16 * 1024 else { throw AidenRemoteContractError.payloadTooLarge }
        let value: AidenPeerMutationResult = try await send(
            method: "POST", path: ["bots", request.botId, "peers"], encodedBody: body, maximumResponseBytes: 900 * 1024)
        if let snapshot = value.snapshot {
            guard snapshot.botId == request.botId else { throw AidenRemoteClientError.invalidResponse }
        }
        if case .accepted(_, let nonce, _) = value {
            guard nonce == request.mutationId else { throw AidenRemoteClientError.invalidResponse }
        }
        return value
    }
    func botPeerExchanges(botId: String) async throws -> AidenPeerExchangeList {
        try AidenPeerWire.id(botId)
        let value: AidenPeerExchangeList = try await send(
            method: "GET", path: ["bots", botId, "peer-exchanges"], maximumResponseBytes: 900 * 1024)
        guard value.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return value
    }
    func botPeerExchange(botId: String, exchangeId: String) async throws -> AidenPeerExchangeDetail {
        try AidenPeerWire.id(botId)
        try AidenPeerWire.id(exchangeId)
        let value: AidenPeerExchangeDetail = try await send(
            method: "GET", path: ["bots", botId, "peer-exchanges", exchangeId], maximumResponseBytes: 900 * 1024)
        guard value.id == exchangeId, AidenPeerWire.owns(value.summary, botID: botId) else {
            throw AidenRemoteClientError.invalidResponse
        }
        return value
    }
    func stopBotPeerExchange(_ request: AidenPeerStopMutation) async throws -> AidenPeerStopResult {
        try request.validate()
        let body = try JSONEncoder().encode(request)
        guard body.count <= 16 * 1024 else { throw AidenRemoteContractError.payloadTooLarge }
        let value: AidenPeerStopResult = try await send(
            method: "POST", path: ["bots", request.botId, "peer-exchanges", request.exchangeId, "stop"],
            encodedBody: body, maximumResponseBytes: 900 * 1024)
        if let exchange = value.exchange {
            guard exchange.id == request.exchangeId, AidenPeerWire.owns(exchange.summary, botID: request.botId) else {
                throw AidenRemoteClientError.invalidResponse
            }
        }
        if case .accepted(_, let nonce, _) = value {
            guard nonce == request.mutationId else { throw AidenRemoteClientError.invalidResponse }
        }
        return value
    }
    func botPeerEvidence(botId: String, exchangeId: String, kind: AidenOpenWorkEvidenceKind) async throws
        -> AidenPeerEvidence
    {
        try AidenPeerWire.id(botId)
        try AidenPeerWire.id(exchangeId)
        let value: AidenPeerEvidence = try await send(
            method: "GET", path: ["bots", botId, "peer-exchanges", exchangeId, "evidence", kind.rawValue],
            maximumResponseBytes: 256 * 1024)
        guard value.exchangeId == exchangeId, value.kind == kind else { throw AidenRemoteClientError.invalidResponse }
        return value
    }

    // MARK: Routine-only model choices (`bot:routine-models`)

    func routineModelDirectory(botId: String) async throws -> AidenRoutineModelDirectory {
        try AidenRoutineModelWire.id(botId)
        let directory: AidenRoutineModelDirectory = try await send(
            method: "GET", path: ["bots", botId, "routine-models"], maximumResponseBytes: 900 * 1024)
        guard directory.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return directory
    }

    func routineModelSettings(botId: String, routineId: String) async throws -> AidenRoutineModelSettings {
        try AidenRoutineModelWire.id(botId)
        try AidenRoutineModelWire.id(routineId)
        let settings: AidenRoutineModelSettings = try await send(
            method: "GET", path: ["bots", botId, "routine-models", routineId], maximumResponseBytes: 900 * 1024)
        guard settings.botId == botId, settings.routineId == routineId else {
            throw AidenRemoteClientError.invalidResponse
        }
        return settings
    }
    func routineModelCatalog(botId: String, routineId: String) async throws -> AidenRoutineModelCatalog {
        try AidenRoutineModelWire.id(botId)
        try AidenRoutineModelWire.id(routineId)
        return try await send(
            method: "GET", path: ["bots", botId, "routine-models", routineId, "catalog"],
            maximumResponseBytes: 900 * 1024)
    }
    func routineModelRuns(botId: String, routineId: String) async throws -> [AidenRoutineModelRun] {
        try AidenRoutineModelWire.id(botId)
        try AidenRoutineModelWire.id(routineId)
        let runs: [AidenRoutineModelRun] = try await send(
            method: "GET", path: ["bots", botId, "routine-models", routineId, "runs"], maximumResponseBytes: 900 * 1024)
        guard runs.count <= 64, Set(runs.map(\.runId)).count == runs.count else {
            throw AidenRemoteClientError.invalidResponse
        }
        return runs
    }
    func saveRoutineModel(_ request: AidenRoutineModelSave) async throws -> AidenRoutineModelResult {
        try request.validate()
        guard try JSONEncoder().encode(request).count <= 16 * 1024 else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        let result: AidenRoutineModelResult = try await send(
            method: "POST", path: ["bots", request.botId, "routine-models", request.routineId], body: request,
            maximumResponseBytes: 900 * 1024)
        if let settings = result.settings {
            guard settings.botId == request.botId, settings.routineId == request.routineId else {
                throw AidenRemoteClientError.invalidResponse
            }
        }
        if case .accepted(_, let nonce, _) = result, nonce != request.mutationId {
            throw AidenRemoteClientError.invalidResponse
        }
        return result
    }
    func botRoutineResumeStatus(botId: String) async throws -> AidenBotResumeStatus {
        try AidenRoutineModelWire.id(botId)
        return try await send(
            method: "GET", path: ["bots", botId, "routine-resume-status"], maximumResponseBytes: 1024)
    }
    func resumeBotSession(
        botId: String, idempotencyKey: UUID, acknowledgeUnknownCost: Bool, expectedSubmissionId: String? = nil,
        expectedCostReceiptId: String? = nil
    ) async throws -> AidenBotSessionStateView {
        try validateBotIdentifier(botId)
        return try await send(
            method: "POST", path: ["bots", botId, "resume"],
            body: AidenBotResumeRequest(
                acknowledgeUnknownCost: acknowledgeUnknownCost, expectedSubmissionId: expectedSubmissionId,
                expectedCostReceiptId: expectedCostReceiptId), headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200, 202])
    }

    // MARK: Open work (`bot:open-work`)

    func botOpenWork(botId: String) async throws -> AidenOpenWorkSnapshot {
        try AidenOpenWorkWire.id(botId)
        let snapshot: AidenOpenWorkSnapshot = try await send(
            method: "GET", path: ["bots", botId, "open-work"],
            maximumResponseBytes: 900 * 1024)
        guard snapshot.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return snapshot
    }

    func mutateBotOpenWork(botId: String, mutation: AidenOpenWorkMutation) async throws -> AidenOpenWorkResult {
        try AidenOpenWorkWire.id(botId)
        try mutation.validate()
        let data = try JSONEncoder().encode(mutation)
        guard data.count <= 16 * 1024 else { throw AidenRemoteContractError.payloadTooLarge }
        let result: AidenOpenWorkResult = try await send(
            method: "POST", path: ["bots", botId, "open-work"], encodedBody: data,
            maximumResponseBytes: 900 * 1024)
        guard result.snapshot == nil || result.snapshot?.botId == botId else {
            throw AidenRemoteClientError.invalidResponse
        }
        if case .accepted(let receipt) = result {
            guard receipt.mutationId == mutation.mutationId,
                receipt.itemId == nil || mutation.id == nil || receipt.itemId == mutation.id,
                receipt.stop == nil || mutation.action.isStop
            else { throw AidenRemoteClientError.invalidResponse }
        }
        return result
    }

    func botOpenWorkEvidence(botId: String, itemId: String, kind: AidenOpenWorkEvidenceKind) async throws
        -> AidenOpenWorkEvidence
    {
        try AidenOpenWorkWire.id(botId)
        try AidenOpenWorkWire.id(itemId)
        let evidence: AidenOpenWorkEvidence = try await send(
            method: "GET",
            path: ["bots", botId, "open-work", itemId, "evidence", kind.rawValue], maximumResponseBytes: 256 * 1024)
        guard evidence.itemId == itemId, evidence.kind == kind else { throw AidenRemoteClientError.invalidResponse }
        return evidence
    }

    // MARK: Connector watches (`bot:watches`)

    func botWatches(botId: String) async throws -> AidenBotWatchList {
        try validateBotIdentifier(botId)
        let list: AidenBotWatchList = try await send(method: "GET", path: ["bots", botId, "watches"])
        guard list.watches.allSatisfy({ $0.botId == botId }) else { throw AidenRemoteClientError.invalidResponse }
        return list
    }

    /// Foreground only: loading the list never discovers connector resources.
    func discoverBotWatchSources(botId: String) async throws -> AidenBotWatchSources {
        try validateBotIdentifier(botId)
        return try await send(method: "POST", path: ["bots", botId, "watches", "sources"], body: [String: String]())
    }

    func saveBotWatch(botId: String, id: String?, request: AidenBotWatchSaveRequest) async throws -> AidenBotWatch {
        try validateBotIdentifier(botId)
        try request.validate(isCreate: id == nil)
        if let id { try AidenBotWatchWire.uuid(id) }
        let path = ["bots", botId, "watches"] + (id.map { [$0] } ?? [])
        let watch: AidenBotWatch = try await send(
            method: id == nil ? "POST" : "PATCH", path: path,
            body: request, acceptedStatus: [200, 201])
        guard watch.botId == botId,
            UUID(uuidString: watch.id) == (id.flatMap(UUID.init(uuidString:)) ?? request.mutationId)
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        return watch
    }

    func setBotWatchEnabled(botId: String, id: String, request: AidenBotWatchActionRequest) async throws
        -> AidenBotWatch
    {
        try validateBotWatchAction(botId: botId, id: id, request: request)
        guard request.enabled != nil else { throw AidenRemoteClientError.invalidResponse }
        let watch: AidenBotWatch = try await send(
            method: "POST", path: ["bots", botId, "watches", id, "enabled"], body: request)
        guard watch.botId == botId, watch.id == id else { throw AidenRemoteClientError.invalidResponse }
        return watch
    }

    func removeBotWatch(botId: String, id: String, request: AidenBotWatchActionRequest) async throws
        -> AidenBotWatchRemoval
    {
        try validateBotWatchAction(botId: botId, id: id, request: request)
        guard request.enabled == nil else { throw AidenRemoteClientError.invalidResponse }
        let result: AidenBotWatchRemoval = try await send(
            method: "DELETE", path: ["bots", botId, "watches", id], body: request)
        guard result.id == id else { throw AidenRemoteClientError.invalidResponse }
        return result
    }

    func testBotWatch(botId: String, request: AidenBotWatchTestRequest) async throws -> AidenBotWatchTestResult {
        try validateBotIdentifier(botId)
        return try await send(method: "POST", path: ["bots", botId, "watches", "test"], body: request)
    }

    func runBotWatch(botId: String, id: String, request: AidenBotWatchActionRequest) async throws
        -> AidenBotWatchRunResult
    {
        try validateBotWatchAction(botId: botId, id: id, request: request)
        guard request.enabled == nil else { throw AidenRemoteClientError.invalidResponse }
        let result: AidenBotWatchRunResult = try await send(
            method: "POST", path: ["bots", botId, "watches", id, "run"], body: request)
        guard result.id == id else { throw AidenRemoteClientError.invalidResponse }
        return result
    }

    private func validateBotWatchAction(botId: String, id: String, request: AidenBotWatchActionRequest) throws {
        try validateBotIdentifier(botId)
        try AidenBotWatchWire.uuid(id)
        try AidenBotWatchWire.revision(request.expectedRevision)
    }

    // MARK: Routines (`bot-routines-v1`)

    func botRoutines(botId: String) async throws -> [AidenBotRoutine] {
        try validateBotIdentifier(botId)
        let list: AidenBotRoutineList = try await send(method: "GET", path: ["bots", botId, "routines"])
        guard list.routines.allSatisfy({ $0.botId == botId }) else { throw AidenRemoteClientError.invalidResponse }
        return list.routines
    }

    func createBotRoutine(
        botId: String,
        request: AidenBotRoutineCreateRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotRoutine {
        try validateBotIdentifier(botId)
        let routine: AidenBotRoutine = try await send(
            method: "POST",
            path: ["bots", botId, "routines"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200, 201]
        )
        guard routine.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return routine
    }

    func updateBotRoutine(
        botId: String,
        routineId: String,
        revision: String,
        request: AidenBotRoutineUpdateRequest
    ) async throws -> AidenBotRoutine {
        try validateBotIdentifier(botId)
        try validateSafeIdentifier(routineId, maximumScalars: 160)
        try validateRevision(revision)
        let routine: AidenBotRoutine = try await send(
            method: "PATCH",
            path: ["bots", botId, "routines", routineId],
            body: request,
            headers: ["If-Match": revision]
        )
        guard routine.botId == botId, routine.id == routineId else { throw AidenRemoteClientError.invalidResponse }
        return routine
    }

    func deleteBotRoutine(botId: String, routineId: String, revision: String) async throws {
        try validateBotIdentifier(botId)
        try validateSafeIdentifier(routineId, maximumScalars: 160)
        try validateRevision(revision)
        try await sendWithoutResponse(
            method: "DELETE",
            path: ["bots", botId, "routines", routineId],
            headers: ["If-Match": revision],
            acceptedStatus: [204]
        )
    }

    // MARK: Connection requests and presets

    func requestBotConnection(
        botId: String,
        request: AidenBotConnectionRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotConnectionRequestReceipt {
        try validateBotIdentifier(botId)
        let receipt: AidenBotConnectionRequestReceipt = try await send(
            method: "POST",
            path: ["bots", botId, "connection-requests"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200, 202]
        )
        guard receipt.pluginId == request.pluginId else { throw AidenRemoteClientError.invalidResponse }
        return receipt
    }

    // MARK: Memory (`bot-memory-v1`) and proactivity (`bot-proactive-v1`)

    func botAllowed(botId: String, cursor: String? = nil) async throws -> AidenBotAllowedList {
        try validateBotIdentifier(botId)
        if let cursor, !AidenBotAllowedList.validCursor(cursor) { throw AidenRemoteClientError.invalidResponse }
        let view: AidenBotAllowedList = try await send(
            method: "GET", path: ["bots", botId, "allowed"],
            query: cursor.map { [URLQueryItem(name: "cursor", value: $0)] } ?? [])
        guard view.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return view
    }
    func removeBotAllowed(botId: String, entryId: String) async throws -> AidenBotAllowedList {
        try validateBotIdentifier(botId)
        guard AidenBotAllowedEntry.validID(entryId) else { throw AidenRemoteClientError.invalidResponse }
        let view: AidenBotAllowedList = try await send(
            method: "POST", path: ["bots", botId, "allowed", entryId, "remove"], body: [String: String]())
        guard view.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return view
    }

    func botMemory(botId: String) async throws -> AidenBotMemory {
        try validateBotIdentifier(botId)
        let view: AidenBotMemory = try await send(method: "GET", path: ["bots", botId, "memory"])
        guard view.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return view
    }

    /// One person edit. The error bodies carry no view, so a failed edit is
    /// followed by a fresh `botMemory` read.
    func editBotMemory(
        botId: String,
        request: AidenBotMemoryEditRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotMemory {
        try validateBotIdentifier(botId)
        let response: AidenBotMemoryEditResponse = try await send(
            method: "POST",
            path: ["bots", botId, "memory", "edits"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200]
        )
        guard response.view.botId == botId else { throw AidenRemoteClientError.invalidResponse }
        return response.view
    }

    func respondToBotRoutineProposal(
        botId: String,
        proposalId: String,
        request: AidenBotRoutineProposalRespondRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotRoutineProposalRespondResult {
        try validateBotIdentifier(botId)
        try AidenBotProactiveWire.validateProposalID(proposalId)
        return try await send(
            method: "POST",
            path: ["bots", botId, "routine-proposals", proposalId, "respond"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200]
        )
    }

    func botRoutineSuggestions(botId: String) async throws -> [AidenBotRoutineSuggestion] {
        try validateBotIdentifier(botId)
        let list: AidenBotRoutineSuggestionList = try await send(
            method: "GET",
            path: ["bots", botId, "routine-suggestions"]
        )
        return list.suggestions
    }

    /// Finished Bot routine runs since `since` (the previous feed's `now`).
    func botRoutineNotifications(since: String?) async throws -> AidenBotRoutineNotificationFeed {
        if let since {
            // The cursor is a timestamp the Mac sent earlier; never forward
            // anything else in the query.
            guard (1...64).contains(since.unicodeScalars.count),
                since.unicodeScalars.allSatisfy({ scalar in
                    switch scalar.value {
                    case 48...58, 65...90, 97...122, 43, 45, 46: true
                    default: false
                    }
                })
            else {
                throw AidenRemoteClientError.invalidResponse
            }
        }
        return try await send(
            method: "GET",
            path: ["bots", "routine-notifications"],
            query: since.map { [URLQueryItem(name: "since", value: $0)] } ?? []
        )
    }

    func botPresets() async throws -> [AidenBotPreset] {
        let list: AidenBotPresetList = try await send(method: "GET", path: ["bot-presets"])
        return list.presets
    }

    func createBotFromPreset(
        _ request: AidenBotPresetCreateRequest,
        idempotencyKey: UUID
    ) async throws -> AidenBotPresetCreateResult {
        try await send(
            method: "POST",
            path: ["bots", "from-preset"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [200, 201]
        )
    }

    func botConversationFiles(chatId: String) async throws -> AidenWorkspaceFileIndex {
        try validateRemoteIdentifier(chatId)
        let value: AidenWorkspaceFileIndex = try await send(
            method: "GET",
            path: ["bot-conversations", chatId, "files"],
            maximumResponseBytes: AidenRemoteProtocol.maxFileJSONBodyBytes
        )
        return try AidenWorkspaceEnvironmentValidation.validated(value)
    }

    func botConversationFile(
        chatId: String,
        fileId: String
    ) async throws -> AidenWorkspaceFileDocument {
        try validateRemoteIdentifier(chatId)
        try validateOpaqueFileIdentifier(fileId)
        let value: AidenWorkspaceFileDocument = try await send(
            method: "GET",
            path: ["bot-conversations", chatId, "files", fileId],
            maximumResponseBytes: AidenRemoteProtocol.maxFileJSONBodyBytes
        )
        return try AidenWorkspaceEnvironmentValidation.validated(value, expectedID: fileId)
    }

    func writeBotConversationFile(
        chatId: String,
        fileId: String,
        content: String,
        expectedVersion: String
    ) async throws -> AidenWorkspaceFileDocument {
        try validateRemoteIdentifier(chatId)
        try validateOpaqueFileIdentifier(fileId)
        try validateRevision(expectedVersion)
        let value: AidenWorkspaceFileDocument = try await send(
            method: "PUT",
            path: ["bot-conversations", chatId, "files", fileId],
            body: AidenWorkspaceFileWriteRequest(content: content, expectedVersion: expectedVersion),
            maximumResponseBytes: AidenRemoteProtocol.maxFileJSONBodyBytes
        )
        return try AidenWorkspaceEnvironmentValidation.validated(value, expectedID: fileId)
    }

    func putBotAvatar(
        botId: String,
        revision: String,
        upload: AidenBotAvatarUpload,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenBotAvatarAsset {
        try validateBotIdentifier(botId)
        try validateRevision(revision)
        return try await send(
            method: "PUT",
            path: ["bots", botId, "avatar"],
            body: upload,
            headers: [
                "If-Match": revision,
                "Idempotency-Key": idempotencyKey.uuidString.lowercased(),
            ],
            maximumResponseBytes: AidenRemoteProtocol.maxJSONBodyBytes
        )
    }

    func deleteBotAvatar(botId: String, revision: String) async throws -> AidenBotDetail {
        try validateBotIdentifier(botId)
        try validateRevision(revision)
        let detail: AidenBotDetail = try await send(
            method: "DELETE",
            path: ["bots", botId, "avatar"],
            headers: ["If-Match": revision]
        )
        return try validatedBotDetail(detail, expectedID: botId)
    }

    func botAvatar(
        botId: String,
        assetRevision: String
    ) async throws -> AidenBotAvatarContent {
        try validateBotIdentifier(botId)
        try validateAvatarRevision(assetRevision)
        var request = try makeRequest(
            method: "GET",
            path: ["bots", botId, "avatar", assetRevision],
            query: [],
            body: nil,
            headers: [:],
            authenticated: true
        )
        request.setValue("image/png", forHTTPHeaderField: "Accept")
        let (data, response) = try await boundedData(
            for: request,
            maximumBytes: 4 * 1_048_576
        )
        try validate(response: response, data: data, acceptedStatus: [200])
        guard let httpResponse = response as? HTTPURLResponse,
            httpResponse.value(forHTTPHeaderField: "Content-Type")?
                .split(separator: ";", maxSplits: 1).first?
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .lowercased() == "image/png",
            httpResponse.value(forHTTPHeaderField: "Cache-Control")?.lowercased() == "no-store",
            httpResponse.value(forHTTPHeaderField: "X-Content-Type-Options")?.lowercased() == "nosniff",
            Self.isCanonicalBotPNG(data)
        else {
            try rejectContractResponse()
        }
        return AidenBotAvatarContent(data: data, assetRevision: assetRevision)
    }

    /// Revision 45 (`bot:images`): the bytes of an image the Bot shared, read
    /// while it is in the Bot's current conversation. Only PNG and JPEG, at
    /// most the Mac's inline image limit, are accepted.
    func botSessionImage(botId: String, entryId: String) async throws -> Data {
        try validateBotIdentifier(botId)
        try validateRemoteIdentifier(entryId)
        var request = try makeRequest(
            method: "GET",
            path: ["bots", botId, "session", "images", entryId],
            query: [],
            body: nil,
            headers: [:],
            authenticated: true
        )
        request.setValue("image/png, image/jpeg", forHTTPHeaderField: "Accept")
        let (data, response) = try await boundedData(
            for: request,
            maximumBytes: AidenBotSessionWire.maxSharedImageBytes
        )
        try validate(response: response, data: data, acceptedStatus: [200])
        guard let httpResponse = response as? HTTPURLResponse,
            let contentType = httpResponse.value(forHTTPHeaderField: "Content-Type")?
                .split(separator: ";", maxSplits: 1).first?
                .trimmingCharacters(in: .whitespacesAndNewlines)
                .lowercased(),
            AidenBotSessionWire.sharedImageMIMETypes.contains(contentType),
            httpResponse.value(forHTTPHeaderField: "Cache-Control")?.lowercased() == "no-store",
            httpResponse.value(forHTTPHeaderField: "X-Content-Type-Options")?.lowercased() == "nosniff",
            !data.isEmpty
        else {
            try rejectContractResponse()
        }
        return data
    }

    func scheduledTasks() async throws -> [AidenScheduledTask] {
        let value: ScheduledTaskList = try await send(method: "GET", path: ["scheduled-tasks"])
        return try AidenScheduledTaskValidation.tasks(value.tasks)
    }

    func scheduledTask(id: String) async throws -> AidenScheduledTask {
        let value: AidenScheduledTask = try await send(method: "GET", path: ["scheduled-tasks", id])
        return try AidenScheduledTaskValidation.tasks([value])[0]
    }

    func createScheduledTask(
        _ mutation: AidenScheduledTaskMutation,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenScheduledTask {
        try await send(
            method: "POST", path: ["scheduled-tasks"], body: mutation,
            headers: idempotencyHeaders(idempotencyKey), acceptedStatus: [201]
        )
    }

    func updateScheduledTask(
        id: String,
        revision: String,
        mutation: AidenScheduledTaskMutation
    ) async throws -> AidenScheduledTask {
        try await send(
            method: "PATCH", path: ["scheduled-tasks", id], body: mutation,
            headers: ["If-Match": revision]
        )
    }

    func removeScheduledTask(id: String, revision: String) async throws {
        try await sendWithoutResponse(
            method: "DELETE", path: ["scheduled-tasks", id],
            headers: ["If-Match": revision], acceptedStatus: [204]
        )
    }

    func pauseScheduledTask(
        id: String,
        revision: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenScheduledTask {
        try await send(
            method: "POST", path: ["scheduled-tasks", id, "pause"],
            headers: ["If-Match": revision, "Idempotency-Key": idempotencyKey.uuidString.lowercased()],
            acceptedStatus: [202]
        )
    }

    func resumeScheduledTask(
        id: String,
        revision: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenScheduledTask {
        try await send(
            method: "POST", path: ["scheduled-tasks", id, "resume"],
            headers: ["If-Match": revision, "Idempotency-Key": idempotencyKey.uuidString.lowercased()],
            acceptedStatus: [202]
        )
    }

    func runScheduledTask(
        id: String,
        revision: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenScheduledRunAccepted {
        try await send(
            method: "POST", path: ["scheduled-tasks", id, "run"],
            headers: ["If-Match": revision, "Idempotency-Key": idempotencyKey.uuidString.lowercased()],
            acceptedStatus: [202]
        )
    }

    func scheduledRuns(taskId: String) async throws -> [AidenScheduledRun] {
        let value: ScheduledRunList = try await send(method: "GET", path: ["scheduled-tasks", taskId, "runs"])
        return try AidenScheduledTaskValidation.runs(value.runs, taskId: taskId)
    }

    /// Completed runs across all tasks since `since` (epoch-ms cursor) — the polling feed behind schedule notifications.
    func scheduledRunNotifications(since: Date? = nil) async throws -> AidenScheduledRunNotificationFeed {
        let query =
            since.map {
                [URLQueryItem(name: "since", value: String(Int64($0.timeIntervalSince1970 * 1000)))]
            } ?? []
        let value: ScheduledRunNotificationList = try await send(
            method: "GET", path: ["scheduled-tasks", "notifications"], query: query
        )
        guard value.now >= 0 else { throw AidenRemoteClientError.invalidResponse }
        return AidenScheduledRunNotificationFeed(
            notifications: try AidenScheduledTaskValidation.notifications(value.notifications),
            serverNow: Date(timeIntervalSince1970: TimeInterval(value.now) / 1_000)
        )
    }

    func previewSchedule(cron: String, timezone: String, count: Int = 3) async throws -> [Date] {
        let value: AidenScheduledPreview = try await send(
            method: "POST", path: ["scheduled-tasks", "preview"],
            body: ScheduledPreviewRequest(cron: cron, timezone: timezone, count: min(max(count, 1), 20))
        )
        guard value.dates.count <= 20 else { throw AidenRemoteClientError.invalidResponse }
        return value.dates
    }

    func scheduledScripts(workspaceId: String?) async throws -> [AidenScheduledScript] {
        let query = workspaceId.map { [URLQueryItem(name: "workspaceId", value: $0)] } ?? []
        let value: ScheduledScriptList = try await send(
            method: "GET", path: ["scheduled-tasks", "scripts"], query: query
        )
        guard value.scripts.count <= 4_000,
            value.scripts.allSatisfy({ $0.id.hasPrefix("script_") && $0.id.count == 50 && !$0.name.isEmpty })
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        return value.scripts
    }

    func scheduledMcpServers() async throws -> [AidenScheduledMcpServer] {
        let value: ScheduledMcpServerList = try await send(
            method: "GET", path: ["scheduled-tasks", "mcp-servers"]
        )
        guard value.servers.count <= 4_000,
            value.servers.allSatisfy({
                !$0.id.isEmpty && $0.id.count <= 256 && !$0.name.isEmpty && $0.name.count <= 256
            }),
            Set(value.servers.map(\.id)).count == value.servers.count
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        return value.servers
    }

    func scheduledSettings() async throws -> AidenScheduledSettings {
        try await send(method: "GET", path: ["scheduled-tasks", "settings"])
    }

    func updateScheduledSettings(
        revision: String,
        mutation: AidenScheduledSettingsMutation
    ) async throws -> AidenScheduledSettings {
        try await send(
            method: "PATCH", path: ["scheduled-tasks", "settings"], body: mutation,
            headers: ["If-Match": revision]
        )
    }

    func speechStatus() async throws -> AidenSpeechStatus {
        try await send(method: "GET", path: ["speech"])
    }

    func selectSpeechModel(_ modelId: String) async throws -> AidenSpeechStatus {
        try await send(
            method: "PATCH",
            path: ["speech"],
            body: AidenSpeechSelectionRequest(modelId: modelId)
        )
    }

    func downloadSpeechModel(_ modelId: String) async throws -> AidenSpeechStatus {
        try await send(
            method: "POST",
            path: ["speech", "models", modelId, "download"],
            acceptedStatus: [202]
        )
    }

    func cancelSpeechModelDownload(_ modelId: String) async throws -> AidenSpeechStatus {
        try await send(method: "DELETE", path: ["speech", "models", modelId, "download"])
    }

    func transcribeSpeech(pcm16: Data, modelId: String) async throws -> AidenSpeechTranscription {
        let body = try JSONEncoder().encode(
            AidenSpeechTranscriptionRequest(
                pcmBase64: pcm16.base64EncodedString(),
                modelId: modelId
            ))
        let canCompress = serverFeatureLock.withLock { speechRequestGzipSupported }
        let compressed = canCompress ? try AidenSpeechRequestGzip.compress(body) : nil
        let useGzip = compressed.map { $0.count < body.count } ?? false
        return try await send(
            method: "POST",
            path: ["speech", "transcriptions"],
            encodedBody: useGzip ? compressed! : body,
            headers: useGzip ? ["Content-Encoding": "gzip"] : [:],
            timeoutInterval: 120,
            maximumResponseBytes: 64 * 1_024
        )
    }

    func workspaceFiles(workspaceId: String) async throws -> AidenWorkspaceFileIndex {
        let value: AidenWorkspaceFileIndex = try await send(
            method: "GET",
            path: ["workspaces", workspaceId, "files"]
        )
        return try AidenWorkspaceEnvironmentValidation.validated(value)
    }

    func workspaceLinkedFile(workspaceId: String, reference: String) async throws -> AidenWorkspaceFileDocument {
        guard let path = AidenWorkspaceFileLink.path(reference) else { throw AidenRemoteClientError.invalidResponse }
        if !serverFeatureLock.withLock({ workspaceFileByPathUnsupported }) {
            do {
                let value: AidenWorkspaceFileDocument = try await send(
                    method: "GET",
                    path: ["workspaces", workspaceId, "files", "by-path"],
                    query: [URLQueryItem(name: "path", value: path)],
                    maximumResponseBytes: AidenRemoteProtocol.maxFileJSONBodyBytes
                )
                return try AidenWorkspaceEnvironmentValidation.validatedSave(value, expectedDisplayPath: path)
            } catch let AidenRemoteClientError.server(statusCode: 404, body: body)
                where body.code.rawValue == "not_found"
            {
                serverFeatureLock.withLock {
                    workspaceFileByPathUnsupported = true
                }
            }
        }
        return try await workspaceLinkedFileLegacyWalk(workspaceId: workspaceId, path: path)
    }

    private func workspaceLinkedFileLegacyWalk(workspaceId: String, path: String) async throws
        -> AidenWorkspaceFileDocument
    {
        let parts = path.split(separator: "/")
        var directory: String?
        var requests = 0
        for index in parts.indices {
            let target = parts.prefix(index + 1).joined(separator: "/")
            var cursor: String?
            var found: AidenWorkspaceFileEntry?
            repeat {
                requests += 1
                guard requests <= 40 else { throw AidenRemoteClientError.invalidResponse }
                let page = try await workspaceFilePage(workspaceId: workspaceId, directoryId: directory, cursor: cursor)
                found = page.entries.first { $0.displayPath == target }
                cursor = page.nextCursor
            } while found == nil && cursor != nil
            guard let entry = found else { throw AidenRemoteClientError.invalidResponse }
            if index == parts.count - 1 {
                guard entry.kind == .file else { throw AidenRemoteClientError.invalidResponse }
                return try await workspaceFile(workspaceId: workspaceId, fileId: entry.id)
            }
            guard entry.kind == .directory else { throw AidenRemoteClientError.invalidResponse }
            directory = entry.id
        }
        throw AidenRemoteClientError.invalidResponse
    }

    func workspaceFilePage(workspaceId: String, directoryId: String? = nil, cursor: String? = nil) async throws
        -> AidenWorkspaceFileIndex
    {
        var query = [URLQueryItem(name: "tree", value: "1")]
        if let directoryId { query.append(URLQueryItem(name: "directory", value: directoryId)) }
        if let cursor { query.append(URLQueryItem(name: "cursor", value: cursor)) }
        let value: AidenWorkspaceFileIndex = try await send(
            method: "GET", path: ["workspaces", workspaceId, "files"], query: query,
            maximumResponseBytes: 2 * 1_024 * 1_024
        )
        return try AidenWorkspaceEnvironmentValidation.validatedPage(value)
    }

    func workspaceFile(workspaceId: String, fileId: String) async throws -> AidenWorkspaceFileDocument {
        guard AidenWorkspaceEnvironmentValidation.opaqueFileID(fileId) else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenWorkspaceFileDocument = try await send(
            method: "GET",
            path: ["workspaces", workspaceId, "files", fileId],
            maximumResponseBytes: AidenRemoteProtocol.maxFileJSONBodyBytes
        )
        return try AidenWorkspaceEnvironmentValidation.validated(value, expectedID: fileId)
    }

    func writeWorkspaceFile(
        workspaceId: String,
        fileId: String,
        displayPath: String,
        content: String,
        expectedVersion: String
    ) async throws -> AidenWorkspaceFileDocument {
        guard AidenWorkspaceEnvironmentValidation.opaqueFileID(fileId), !expectedVersion.isEmpty else {
            throw AidenRemoteClientError.invalidResponse
        }
        let value: AidenWorkspaceFileDocument = try await send(
            method: "PUT",
            path: ["workspaces", workspaceId, "files", fileId],
            body: AidenWorkspaceFileWriteRequest(content: content, expectedVersion: expectedVersion),
            maximumResponseBytes: AidenRemoteProtocol.maxFileJSONBodyBytes
        )
        return try AidenWorkspaceEnvironmentValidation.validatedSave(value, expectedDisplayPath: displayPath)
    }

    func gitReview(workspaceId: String) async throws -> AidenGitResult {
        try validatedGit(await send(method: "GET", path: ["workspaces", workspaceId, "git", "review"]))
    }

    func gitDiff(workspaceId: String, snapshotId: String, fileId: String) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "POST",
                path: ["workspaces", workspaceId, "git", "diff"],
                body: AidenGitDiffRequest(snapshotId: snapshotId, fileId: fileId)
            ))
    }

    func gitBranches(workspaceId: String) async throws -> AidenGitResult {
        try validatedGit(await send(method: "GET", path: ["workspaces", workspaceId, "git", "branches"]))
    }

    func createGitBranch(
        workspaceId: String,
        name: String,
        startPoint: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "POST",
                path: ["workspaces", workspaceId, "git", "branches"],
                body: AidenGitCreateBranchRequest(name: name, startPoint: startPoint),
                headers: idempotencyHeaders(idempotencyKey),
                acceptedStatus: [202]
            ))
    }

    func checkoutGitBranch(
        workspaceId: String,
        branch: String,
        snapshotId: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "POST",
                path: ["workspaces", workspaceId, "git", "checkout"],
                body: AidenGitCheckoutRequest(branch: branch, snapshotId: snapshotId),
                headers: idempotencyHeaders(idempotencyKey),
                acceptedStatus: [202]
            ))
    }

    func commitGit(
        workspaceId: String,
        snapshotId: String,
        message: String,
        stagedOnly: Bool,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "POST",
                path: ["workspaces", workspaceId, "git", "commit"],
                body: AidenGitCommitRequest(
                    snapshotId: snapshotId,
                    message: message,
                    scope: stagedOnly ? "staged-reviewed" : "all-reviewed"
                ),
                headers: idempotencyHeaders(idempotencyKey),
                acceptedStatus: [202]
            ))
    }

    func gitPushCapability(workspaceId: String) async throws -> AidenGitResult {
        try validatedGit(await send(method: "GET", path: ["workspaces", workspaceId, "git", "push-capability"]))
    }

    func pushGit(
        workspaceId: String,
        snapshotId: String,
        remote: String,
        branch: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "POST",
                path: ["workspaces", workspaceId, "git", "push"],
                body: AidenGitPushRequest(snapshotId: snapshotId, remote: remote, branch: branch),
                headers: idempotencyHeaders(idempotencyKey),
                acceptedStatus: [202]
            ))
    }

    func compareGit(workspaceId: String, baseRef: String) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "POST",
                path: ["workspaces", workspaceId, "git", "compare"],
                body: AidenGitCompareRequest(baseRef: baseRef)
            ))
    }

    func gitComparisonDiff(workspaceId: String, comparisonId: String, fileId: String) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "POST",
                path: ["workspaces", workspaceId, "git", "comparison-diff"],
                body: AidenGitComparisonDiffRequest(comparisonId: comparisonId, fileId: fileId)
            ))
    }

    func gitWorktrees(workspaceId: String) async throws -> AidenGitResult {
        try validatedGit(await send(method: "GET", path: ["workspaces", workspaceId, "git", "worktrees"]))
    }

    func createGitWorktree(
        workspaceId: String,
        branch: String,
        name: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "POST",
                path: ["workspaces", workspaceId, "git", "worktrees"],
                body: AidenGitCreateWorktreeRequest(branch: branch, name: name),
                headers: idempotencyHeaders(idempotencyKey),
                acceptedStatus: [202]
            ))
    }

    func deleteManagedGitWorktree(
        workspaceId: String,
        revision: String,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenGitResult {
        try validatedGit(
            await send(
                method: "DELETE",
                path: ["workspaces", workspaceId, "git", "managed-worktree"],
                body: AidenForegroundConfirmation(),
                headers: [
                    "If-Match": revision,
                    "Idempotency-Key": idempotencyKey.uuidString.lowercased(),
                ],
                acceptedStatus: [202]
            ))
    }

    func startTurn(
        chatId: String,
        request: AidenTurnStart,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenTurnStartResponse {
        try await send(
            method: "POST",
            path: ["chats", chatId, "turns"],
            body: request,
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()],
            acceptedStatus: [202]
        )
    }

    func streamStatus(id: String) async throws -> AidenStreamStatus {
        try await send(method: "GET", path: ["streams", id])
    }

    func streamApproval(id: String) async throws -> AidenStreamApprovalSnapshot {
        try await send(method: "GET", path: ["streams", id, "approval"])
    }

    func cancelStream(id: String, idempotencyKey: UUID = UUID()) async throws -> AidenStreamStatus {
        try await send(
            method: "POST",
            path: ["streams", id, "cancel"],
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()],
            acceptedStatus: [202]
        )
    }

    /// Remote Slice 2: submits mid-flight input bound to the displayed stream.
    /// The Mac persists the user message before Pi queue admission; callers
    /// must pass a stable request UUID so retries replay the original outcome.
    func submitStreamInput(
        id: String,
        input: AidenStreamInputRequest,
        idempotencyKey: UUID
    ) async throws -> AidenStreamInputResult {
        try await send(
            method: "POST",
            path: ["streams", id, "inputs"],
            body: input,
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()]
        )
    }

    func respondToApproval(
        id: String,
        decision: AidenApprovalDecision,
        scope: AidenApprovalScope? = nil,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenApprovalResponse {
        try await send(
            method: "POST",
            path: ["approvals", id, "respond"],
            body: ApprovalRequest(
                decision: decision,
                scope: decision == .allow && scope != .once ? scope : nil
            ),
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()]
        )
    }

    /// Aiden On The Go pending-question snapshot. The stream-level route is
    /// additive; a `nil` question means the prompt resolved or expired.
    func streamQuestion(id: String) async throws -> AidenStreamQuestionSnapshot {
        try await send(method: "GET", path: ["streams", id, "question"])
    }

    /// Resolves one pending prompt owned by this device. Callers must pass a
    /// stable request UUID so a transport retry replays the original outcome.
    func respondToQuestion(
        id: String,
        request: AidenQuestionRespondRequest,
        idempotencyKey: UUID
    ) async throws -> AidenQuestionRespondResponse {
        try await send(
            method: "POST",
            path: ["questions", id, "respond"],
            body: request,
            headers: ["Idempotency-Key": idempotencyKey.uuidString.lowercased()]
        )
    }

    func streamEvents(
        id: String,
        after sequence: Int
    ) -> AsyncThrowingStream<AidenRemoteStreamEvent, Error> {
        eventStream(
            path: ["streams", id, "events"],
            expectedStreamId: id,
            progressOnly: false,
            after: sequence
        )
    }

    /// Opens the chat-scoped progress channel. Progress events use the chat ID
    /// as their stream identity and carry direct task/agent snapshots.
    func progressEvents(
        chatId: String,
        after sequence: Int,
        epoch: String? = nil,
        onOpen: @escaping @Sendable (Bool) async -> Void = { _ in }
    ) -> AsyncThrowingStream<AidenRemoteStreamEvent, Error> {
        eventStream(
            path: ["chats", chatId, "progress", "events"],
            expectedStreamId: chatId,
            progressOnly: true,
            after: sequence,
            headers: epoch.map { ["Aiden-Progress-Epoch": $0] } ?? [:],
            onOpen: onOpen
        )
    }

    // MARK: Contract revision 24: phone run observation and control

    /// Attaches to the chat's newest run, wherever it started. Every frame
    /// must name the same run as the first.
    func currentRunEvents(chatId: String) -> AsyncThrowingStream<AidenRemoteRunEvent, Error> {
        let identity = AidenRunStreamIdentity()
        return sseStream(
            path: ["chats", chatId, "runs", "current", "events"],
            after: 0,
            parser: AidenRunSSEParser(),
            headers: ["Aiden-Run-Checkpoint": "1"]
        ) { event in
            try identity.check(event)
        }
    }

    /// Contract revision 73 (`runs:prompt-snapshot`): direct pending approval
    /// and question snapshot for a chat's current run without opening an SSE
    /// stream.
    func currentRunPendingPrompt(chatId: String) async throws -> AidenCurrentRunPendingPrompt {
        let result: AidenCurrentRunPendingPrompt = try await send(
            method: "GET",
            path: ["chats", chatId, "runs", "current", "prompt"]
        )
        guard result.chatId == chatId else {
            throw AidenRemoteClientError.invalidResponse
        }
        return result
    }

    /// Contract revision 73 (`inbox:events`): phone-only lightweight
    /// invalidation hint stream (`GET /inbox/events`).
    func inboxEvents() -> AsyncThrowingStream<AidenInboxHintEvent, Error> {
        sseStream(
            path: ["inbox", "events"],
            after: 0,
            parser: AidenInboxHintSSEParser()
        ) { _ in }
    }

    /// Resumes one run after `sequence` (the last fully delivered event).
    func runEvents(runId: String, after sequence: Int) -> AsyncThrowingStream<AidenRemoteRunEvent, Error> {
        let identity = AidenRunStreamIdentity(runId: runId)
        return sseStream(
            path: ["runs", runId, "events"],
            after: sequence,
            parser: AidenRunSSEParser(),
            headers: ["Aiden-Run-Checkpoint": "1"]
        ) { event in
            try identity.check(event)
        }
    }

    func cancelRun(id: String, idempotencyKey: UUID = UUID()) async throws -> AidenRemoteRunCancelResult {
        let result: AidenRemoteRunCancelResult = try await send(
            method: "POST",
            path: ["runs", id, "cancel"],
            body: AidenEmptyObject(),
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [202]
        )
        guard result.runId == id else { throw AidenRemoteClientError.invalidResponse }
        return result
    }

    /// A phone may always deny; allowing an approval the Mac marked
    /// `canAllow: false` is refused with `capability_denied`. A loser receives
    /// `409 approval_resolved` carrying the winning decision and `resolvedAt`.
    func respondToRunApproval(
        runId: String,
        approvalId: String,
        decision: AidenApprovalDecision,
        scope: AidenApprovalScope? = nil,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenRemoteRunApprovalResult {
        let result: AidenRemoteRunApprovalResult = try await send(
            method: "POST",
            path: ["runs", runId, "approvals", approvalId, "respond"],
            body: ApprovalRequest(decision: decision, scope: decision == .allow ? scope : nil),
            headers: idempotencyHeaders(idempotencyKey)
        )
        guard result.runId == runId, result.approvalId == approvalId else {
            throw AidenRemoteClientError.invalidResponse
        }
        return result
    }

    func respondToRunQuestion(
        runId: String,
        promptId: String,
        request: AidenQuestionRespondRequest,
        idempotencyKey: UUID
    ) async throws -> AidenRemoteRunQuestionResult {
        let result: AidenRemoteRunQuestionResult = try await send(
            method: "POST",
            path: ["runs", runId, "questions", promptId, "respond"],
            body: request,
            headers: idempotencyHeaders(idempotencyKey)
        )
        guard result.runId == runId, result.promptId == promptId else {
            throw AidenRemoteClientError.invalidResponse
        }
        return result
    }

    // MARK: Revision 75 (push:alerts)

    func registerPush(
        _ registration: AidenRemotePushRegistration,
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenRemotePushRegistrationResponse {
        try await send(
            method: "PUT",
            path: ["device", "push"],
            body: registration,
            headers: idempotencyHeaders(idempotencyKey)
        )
    }

    func unregisterPush(
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenRemotePushDisableResponse {
        try await send(
            method: "DELETE",
            path: ["device", "push"],
            headers: idempotencyHeaders(idempotencyKey)
        )
    }

    func sendTestPush(
        idempotencyKey: UUID = UUID()
    ) async throws -> AidenRemotePushTestResponse {
        try await send(
            method: "POST",
            path: ["device", "push", "test"],
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [202]
        )
    }

    func registerLiveActivityPushToken(
        runId: String,
        token: String,
        idempotencyKey: UUID = UUID()
    ) async throws {
        try validateSafeIdentifier(runId, maximumScalars: AidenRemoteProtocol.maxIdentifierLength)
        let encoded = try JSONEncoder().encode(AidenRemoteLiveActivityTokenRequest(token: token))
        try await sendWithoutResponse(
            method: "PUT",
            path: ["device", "push", "live-activities", runId],
            body: encoded,
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [204]
        )
    }

    func removeLiveActivityPushToken(
        runId: String,
        idempotencyKey: UUID = UUID()
    ) async throws {
        try validateSafeIdentifier(runId, maximumScalars: AidenRemoteProtocol.maxIdentifierLength)
        try await sendWithoutResponse(
            method: "DELETE",
            path: ["device", "push", "live-activities", runId],
            headers: idempotencyHeaders(idempotencyKey),
            acceptedStatus: [204]
        )
    }

    private func eventStream(
        path: [String],
        expectedStreamId: String?,
        progressOnly: Bool,
        after sequence: Int,
        headers: [String: String] = [:],
        onOpen: @escaping @Sendable (Bool) async -> Void = { _ in }
    ) -> AsyncThrowingStream<AidenRemoteStreamEvent, Error> {
        sseStream(path: path, after: sequence, parser: AidenSSEParser(), headers: headers, onOpen: onOpen) { event in
            if let expectedStreamId, event.streamId != expectedStreamId {
                throw AidenRemoteClientError.invalidResponse
            }
            if progressOnly,
                event.type != .taskUpdate,
                event.type != .agentsUpdate,
                event.type != .appControlsChanged
            {
                // The progress channel uses SSE comments for keep-alive.
                // A protocol heartbeat belongs to the transcript channel.
                throw AidenRemoteClientError.invalidResponse
            }
            if !progressOnly,
                event.type == .taskUpdate || event.type == .agentsUpdate || event.type == .appControlsChanged
            {
                // Progress snapshots are a separate chat-scoped channel;
                // never let one enter the parent turn cursor.
                throw AidenRemoteClientError.invalidResponse
            }
        }
    }

    private func sseStream<Parser: AidenSSEEventParsing>(
        path: [String],
        after sequence: Int,
        parser initialParser: Parser,
        headers: [String: String] = [:],
        onOpen: @escaping @Sendable (Bool) async -> Void = { _ in },
        validate validateEvent: @escaping @Sendable (Parser.Event) throws -> Void
    ) -> AsyncThrowingStream<Parser.Event, Error> {
        AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    let query =
                        sequence > 0
                        ? [URLQueryItem(name: "after", value: String(sequence))]
                        : []
                    var request = try makeRequest(
                        method: "GET",
                        path: path,
                        query: query,
                        body: nil,
                        headers: headers.merging(sequence > 0 ? ["Last-Event-ID": String(sequence)] : [:]) { _, new in
                            new
                        },
                        authenticated: true
                    )
                    request.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                    let (bytes, response) = try await streamSession.bytes(for: request)
                    guard let httpResponse = response as? HTTPURLResponse else {
                        throw AidenRemoteClientError.invalidResponse
                    }
                    guard httpResponse.statusCode == 200 else {
                        var body = Data()
                        for try await byte in bytes {
                            guard body.count < AidenRemoteProtocol.maxJSONBodyBytes else {
                                throw AidenRemoteContractError.payloadTooLarge
                            }
                            body.append(byte)
                        }
                        try validate(response: response, data: body, acceptedStatus: [200])
                        throw AidenRemoteClientError.unexpectedStatus(httpResponse.statusCode)
                    }

                    await onOpen(httpResponse.value(forHTTPHeaderField: "Aiden-Progress-Resumed") == "true")

                    func yield(_ event: Parser.Event) throws {
                        try validateEvent(event)
                        continuation.yield(event)
                    }

                    var parser = initialParser
                    try await AidenSSELineDecoder.forEachLine(in: bytes) { line in
                        if let event = try parser.consume(line: line) {
                            try yield(event)
                        }
                    }
                    // EOF is not an SSE frame delimiter. Discard the pending
                    // line and frame, including any partial UTF-8 scalar, so
                    // reconnect resumes after the last fully delivered event.
                    continuation.finish()
                } catch is CancellationError {
                    continuation.finish()
                } catch let clientError as AidenRemoteClientError {
                    switch clientError {
                    case .missingCredential, .server, .unexpectedStatus:
                        // The request/HTTP boundary already emitted the single auth or network category.
                        break
                    case .invalidEndpoint, .missingTrustConfiguration, .installationChanged:
                        AidenDiagnostics.record(
                            .connection, event: .streamInterrupted, outcome: .failed, code: .network)
                    case .invalidResponse:
                        AidenDiagnostics.record(
                            .stream, event: .streamInterrupted, outcome: .failed, code: .invalidResponse)
                    }
                    continuation.finish(throwing: clientError)
                } catch let contractError as AidenRemoteContractError {
                    AidenDiagnostics.record(
                        .stream, event: .streamInterrupted, outcome: .failed, code: .invalidResponse)
                    continuation.finish(throwing: contractError)
                } catch let parserError as AidenSSEParserError {
                    AidenDiagnostics.record(
                        .stream, event: .streamInterrupted, outcome: .failed, code: .invalidResponse)
                    continuation.finish(throwing: parserError)
                } catch {
                    AidenDiagnostics.record(.connection, event: .streamInterrupted, outcome: .failed, code: .network)
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { @Sendable _ in task.cancel() }
        }
    }

    private static func makePinnedSession(
        endpoint: URL,
        fingerprint: String,
        trustPolicy: AidenServerTrustPolicy,
        policy: SessionPolicy,
        waitsForConnectivity: Bool = true,
        requestTimeout: TimeInterval = SessionPolicy.idleTimeout
    ) -> URLSession {
        let delegate = AidenPinnedServerSessionDelegate(
            expectedHost: endpoint.host ?? "",
            expectedPort: endpoint.port,
            expectedFingerprint: fingerprint,
            trustPolicy: trustPolicy
        )
        let configuration = policy.configuration(
            waitsForConnectivity: waitsForConnectivity,
            requestTimeout: requestTimeout
        )
        return URLSession(configuration: configuration, delegate: delegate, delegateQueue: nil)
    }

    private static func makeSealedBootstrapSession(endpoint: URL) -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.waitsForConnectivity = true
        configuration.timeoutIntervalForRequest = 30
        configuration.timeoutIntervalForResource = 30
        configuration.httpCookieAcceptPolicy = .never
        configuration.httpShouldSetCookies = false
        return URLSession(
            configuration: configuration,
            delegate: AidenSealedBootstrapSessionDelegate(endpoint: endpoint),
            delegateQueue: nil
        )
    }

    private func send<Response: Decodable>(
        method: String,
        path: [String],
        query: [URLQueryItem] = [],
        headers: [String: String] = [:],
        authenticated: Bool = true,
        acceptedStatus: Set<Int> = [200],
        maximumResponseBytes: Int = AidenRemoteProtocol.maxJSONBodyBytes
    ) async throws -> Response {
        var request = try makeRequest(
            method: method,
            path: path,
            query: query,
            body: nil,
            headers: headers,
            authenticated: authenticated
        )
        let cache = conditionalResponses
        let cacheKey = request.url!.absoluteString
        let cached = method == "GET" && authenticated ? cache.entry(cacheKey) : nil
        // Non-conditional `send` needs cached response bytes to decode on 304.
        if let cached, cached.data != nil {
            request.setValue(cached.etag, forHTTPHeaderField: "If-None-Match")
        }
        let (receivedData, response) = try await boundedData(
            for: request,
            maximumBytes: maximumResponseBytes
        )
        let unchanged = (response as? HTTPURLResponse)?.statusCode == 304 && cached?.data != nil
        let data = unchanged ? cached!.data! : receivedData
        try validate(
            response: response, data: receivedData,
            acceptedStatus: unchanged ? acceptedStatus.union([304]) : acceptedStatus)
        do {
            let decoded = try AidenRemoteJSONDecoder.decode(
                Response.self, from: data, maximumBytes: maximumResponseBytes)
            if method == "GET", authenticated, !unchanged {
                cache.store(
                    cacheKey, etag: (response as? HTTPURLResponse)?.value(forHTTPHeaderField: "ETag"), data: data)
            }
            return decoded
        } catch {
            AidenDiagnostics.record(.contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
            throw AidenRemoteClientError.invalidResponse
        }
    }

    /// Conditional GET that short-circuits HTTP `304 Not Modified` before
    /// `JSONDecoder` when the caller explicitly passes the `ifNoneMatch` ETag
    /// of the representation it already applied. When `ifNoneMatch == nil`,
    /// the shared cache's ETag is still sent if cached bytes are available so
    /// the wire stays `304`, and the validated cached bytes are decoded into
    /// `.modified` so callers never leave stale UI.
    private func sendConditional<Response: Decodable>(
        method: String,
        path: [String],
        query: [URLQueryItem] = [],
        headers: [String: String] = [:],
        authenticated: Bool = true,
        acceptedStatus: Set<Int> = [200],
        ifNoneMatch: String? = nil,
        maximumResponseBytes: Int = AidenRemoteProtocol.maxJSONBodyBytes
    ) async throws -> AidenConditionalResult<Response> {
        var request = try makeRequest(
            method: method,
            path: path,
            query: query,
            body: nil,
            headers: headers,
            authenticated: authenticated
        )
        let cache = conditionalResponses
        let cacheKey = request.url!.absoluteString
        let cached = method == "GET" && authenticated ? cache.entry(cacheKey) : nil
        let explicitETag = ifNoneMatch.flatMap { $0.isEmpty ? nil : $0 }
        let sentETag: String?
        if let explicitETag {
            sentETag = explicitETag
        } else if let cached, cached.data != nil {
            sentETag = cached.etag
        } else {
            sentETag = nil
        }
        if let sentETag, !sentETag.isEmpty {
            request.setValue(sentETag, forHTTPHeaderField: "If-None-Match")
        }
        let (receivedData, response) = try await boundedData(
            for: request,
            maximumBytes: maximumResponseBytes
        )
        let httpResponse = response as? HTTPURLResponse
        let unchanged = httpResponse?.statusCode == 304 && sentETag != nil
        try validate(
            response: response,
            data: receivedData,
            acceptedStatus: unchanged ? acceptedStatus.union([304]) : acceptedStatus
        )
        if unchanged {
            if let explicitETag {
                if cached == nil {
                    cache.seedETag(cacheKey, etag: explicitETag)
                }
                return .notModified
            }
            guard let cachedData = cached?.data else {
                AidenDiagnostics.record(.contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
                throw AidenRemoteClientError.invalidResponse
            }
            do {
                let decoded = try AidenRemoteJSONDecoder.decode(
                    Response.self,
                    from: cachedData,
                    maximumBytes: maximumResponseBytes
                )
                let responseETag = httpResponse?.value(forHTTPHeaderField: "ETag").flatMap { $0.isEmpty ? nil : $0 }
                return .modified(decoded, etag: responseETag ?? sentETag)
            } catch {
                AidenDiagnostics.record(.contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
                throw AidenRemoteClientError.invalidResponse
            }
        }
        do {
            let decoded = try AidenRemoteJSONDecoder.decode(
                Response.self, from: receivedData, maximumBytes: maximumResponseBytes)
            let responseETag = httpResponse?.value(forHTTPHeaderField: "ETag")
            if method == "GET", authenticated {
                cache.store(cacheKey, etag: responseETag, data: receivedData)
            }
            return .modified(decoded, etag: responseETag)
        } catch {
            AidenDiagnostics.record(.contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
            throw AidenRemoteClientError.invalidResponse
        }
    }

    private func send<Response: Decodable, Body: Encodable>(
        method: String,
        path: [String],
        query: [URLQueryItem] = [],
        body: Body,
        headers: [String: String] = [:],
        authenticated: Bool = true,
        acceptedStatus: Set<Int> = [200],
        timeoutInterval: TimeInterval? = nil,
        maximumResponseBytes: Int = AidenRemoteProtocol.maxJSONBodyBytes
    ) async throws -> Response {
        let encodedBody = try JSONEncoder().encode(body)
        return try await send(
            method: method, path: path, query: query,
            encodedBody: encodedBody, headers: headers, authenticated: authenticated,
            acceptedStatus: acceptedStatus, timeoutInterval: timeoutInterval,
            maximumResponseBytes: maximumResponseBytes)
    }

    private func send<Response: Decodable>(
        method: String,
        path: [String],
        query: [URLQueryItem] = [],
        encodedBody: Data,
        headers: [String: String] = [:],
        authenticated: Bool = true,
        acceptedStatus: Set<Int> = [200],
        timeoutInterval: TimeInterval? = nil,
        maximumResponseBytes: Int = AidenRemoteProtocol.maxJSONBodyBytes
    ) async throws -> Response {
        var request = try makeRequest(
            method: method,
            path: path,
            query: query,
            body: encodedBody,
            headers: headers,
            authenticated: authenticated
        )
        if let timeoutInterval { request.timeoutInterval = timeoutInterval }
        let (data, response) = try await boundedData(
            for: request,
            maximumBytes: maximumResponseBytes
        )
        try validate(response: response, data: data, acceptedStatus: acceptedStatus)
        do {
            return try AidenRemoteJSONDecoder.decode(Response.self, from: data, maximumBytes: maximumResponseBytes)
        } catch {
            AidenDiagnostics.record(.contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
            throw AidenRemoteClientError.invalidResponse
        }
    }

    private func sendWithoutResponse(
        method: String,
        path: [String],
        body: Data? = nil,
        headers: [String: String],
        acceptedStatus: Set<Int>
    ) async throws {
        let request = try makeRequest(
            method: method,
            path: path,
            query: [],
            body: body,
            headers: headers,
            authenticated: true
        )
        let (data, response) = try await boundedData(
            for: request,
            maximumBytes: AidenRemoteProtocol.maxJSONBodyBytes
        )
        try validate(response: response, data: data, acceptedStatus: acceptedStatus)
    }

    private func makeRequest(
        method: String,
        path: [String],
        query: [URLQueryItem],
        body: Data?,
        headers: [String: String],
        authenticated: Bool
    ) throws -> URLRequest {
        var url = endpoint
        for component in path {
            url.append(path: component)
        }
        if !query.isEmpty {
            guard var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
                throw AidenRemoteClientError.invalidEndpoint
            }
            components.percentEncodedQuery = AidenHostQuery.encode(query)
            guard let queryURL = components.url else { throw AidenRemoteClientError.invalidEndpoint }
            url = queryURL
        }

        var request = URLRequest(url: url)
        request.httpMethod = method
        request.httpBody = body
        request.setValue(String(AidenRemoteProtocol.version), forHTTPHeaderField: "Aiden-Protocol-Version")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if body != nil {
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        if authenticated {
            guard let credential, !credential.isEmpty else {
                AidenDiagnostics.record(.authentication, event: .requestFailed, outcome: .failed, code: .unauthorized)
                throw AidenRemoteClientError.missingCredential
            }
            request.setValue("Bearer \(credential)", forHTTPHeaderField: "Authorization")
        }
        for (name, value) in headers {
            request.setValue(value, forHTTPHeaderField: name)
        }
        return request
    }

    private func boundedData(
        for request: URLRequest,
        maximumBytes: Int,
        delegate: (any URLSessionTaskDelegate)? = nil
    ) async throws -> (Data, URLResponse) {
        let bytes: URLSession.AsyncBytes
        let response: URLResponse
        do {
            (bytes, response) = try await session.bytes(for: request, delegate: delegate)
        } catch is CancellationError {
            AidenDiagnostics.record(.connection, event: .requestFailed, outcome: .cancelled, code: .network)
            throw CancellationError()
        } catch {
            AidenDiagnostics.record(.connection, event: .requestFailed, outcome: .failed, code: .network)
            throw error
        }
        if response.expectedContentLength > Int64(maximumBytes) {
            AidenDiagnostics.record(.contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
            throw AidenRemoteContractError.payloadTooLarge
        }
        var data = Data()
        if response.expectedContentLength > 0 {
            data.reserveCapacity(min(Int(response.expectedContentLength), maximumBytes))
        }
        do {
            for try await byte in bytes {
                guard data.count < maximumBytes else {
                    AidenDiagnostics.record(
                        .contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
                    throw AidenRemoteContractError.payloadTooLarge
                }
                data.append(byte)
            }
        } catch is CancellationError {
            AidenDiagnostics.record(.connection, event: .requestFailed, outcome: .cancelled, code: .network)
            throw CancellationError()
        } catch let contractError as AidenRemoteContractError {
            throw contractError
        } catch {
            AidenDiagnostics.record(.connection, event: .requestFailed, outcome: .failed, code: .network)
            throw error
        }
        return (data, response)
    }

    private func rejectContractResponse() throws -> Never {
        AidenDiagnostics.record(.contract, event: .contractRejected, outcome: .failed, code: .invalidResponse)
        throw AidenRemoteClientError.invalidResponse
    }

    private func idempotencyHeaders(_ key: UUID) -> [String: String] {
        ["Idempotency-Key": key.uuidString.lowercased()]
    }

    private func validateBotIdentifier(_ value: String) throws {
        try validateSafeIdentifier(value, maximumScalars: AidenRemoteProtocol.maxBotIdentifierLength)
    }

    /// A Bot wait id (`^[A-Za-z0-9-]{1,64}$`) before it goes into a route.
    private func validateBotWaitIdentifier(_ value: String) throws {
        guard (try? AidenBotHandoffWire.validateWaitID(value)) != nil else {
            throw AidenRemoteClientError.invalidResponse
        }
    }

    private func validateRemoteIdentifier(_ value: String) throws {
        try validateSafeIdentifier(value, maximumScalars: AidenRemoteProtocol.maxIdentifierLength)
    }

    private func validateRevision(_ value: String) throws {
        guard !value.isEmpty,
            value.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength,
            value.unicodeScalars.allSatisfy({ $0.value >= 0x21 && $0.value <= 0x7e })
        else {
            throw AidenRemoteClientError.invalidResponse
        }
    }

    private func validateSafeIdentifier(_ value: String, maximumScalars: Int) throws {
        guard !value.isEmpty,
            value.unicodeScalars.count <= maximumScalars,
            value.unicodeScalars.allSatisfy(AidenRemoteProtocol.isSafeIdentifierScalar)
        else {
            throw AidenRemoteClientError.invalidResponse
        }
    }

    private func validateOpaqueFileIdentifier(_ value: String) throws {
        let suffix = value.dropFirst(5)
        guard value.hasPrefix("file_"), suffix.count == 43,
            suffix.unicodeScalars.allSatisfy({ scalar in
                switch scalar.value {
                case 48...57, 65...90, 97...122, 45, 95:
                    return true
                default:
                    return false
                }
            })
        else {
            throw AidenRemoteClientError.invalidResponse
        }
    }

    private func validateAvatarRevision(_ value: String) throws {
        let suffix = value.dropFirst("avatar_revision_".count)
        guard value.hasPrefix("avatar_revision_"), suffix.count == 32,
            suffix.unicodeScalars.allSatisfy({ scalar in
                (48...57).contains(scalar.value) || (97...102).contains(scalar.value)
            })
        else {
            throw AidenRemoteClientError.invalidResponse
        }
    }

    private func validatedBotDetail(
        _ detail: AidenBotDetail,
        expectedID: String
    ) throws -> AidenBotDetail {
        guard detail.id == expectedID else {
            throw AidenRemoteClientError.invalidResponse
        }
        return detail
    }

    private static func isCanonicalBotPNG(_ data: Data) -> Bool {
        guard data.count >= 24,
            data.prefix(8).elementsEqual([137, 80, 78, 71, 13, 10, 26, 10]),
            data[12..<16].elementsEqual([73, 72, 68, 82]),
            [UInt8](data.suffix(12)) == [0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130],
            let source = CGImageSourceCreateWithData(
                data as CFData,
                [kCGImageSourceShouldCache: false] as CFDictionary
            ),
            CGImageSourceGetType(source) as String? == "public.png",
            CGImageSourceGetStatus(source) == .statusComplete,
            CGImageSourceGetCount(source) == 1,
            CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete,
            let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil)
                as? [CFString: Any],
            let width = properties[kCGImagePropertyPixelWidth] as? NSNumber,
            let height = properties[kCGImagePropertyPixelHeight] as? NSNumber,
            width.intValue == 512,
            height.intValue == 512,
            let pngProperties = properties[kCGImagePropertyPNGDictionary]
                as? [CFString: Any],
            pngProperties[kCGImagePropertyAPNGLoopCount] == nil,
            pngProperties[kCGImagePropertyAPNGDelayTime] == nil,
            pngProperties[kCGImagePropertyAPNGUnclampedDelayTime] == nil,
            let image = CGImageSourceCreateImageAtIndex(
                source,
                0,
                [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
            ),
            image.width == 512,
            image.height == 512
        else {
            return false
        }
        return true
    }

    private func validatedGit(_ result: AidenGitResult) throws -> AidenGitResult {
        try AidenWorkspaceEnvironmentValidation.validated(result)
    }

    private func validate(
        response: URLResponse,
        data: Data,
        acceptedStatus: Set<Int>
    ) throws {
        guard let response = response as? HTTPURLResponse else {
            throw AidenRemoteClientError.invalidResponse
        }
        guard acceptedStatus.contains(response.statusCode) else {
            AidenDiagnostics.record(
                response.statusCode == 401 || response.statusCode == 403 ? .authentication : .connection,
                event: .requestFailed,
                outcome: .failed,
                code: response.statusCode == 401 || response.statusCode == 403 ? .unauthorized : .network
            )
            if let envelope = try? AidenRemoteJSONDecoder.decode(AidenRemoteErrorEnvelope.self, from: data) {
                var body = envelope.error
                body.retryAfterHeaderSeconds = AidenRemoteErrorEnvelope.retryAfterHeaderSeconds(
                    response.value(forHTTPHeaderField: "Retry-After")
                )
                throw AidenRemoteClientError.server(statusCode: response.statusCode, body: body)
            }
            throw AidenRemoteClientError.unexpectedStatus(response.statusCode)
        }
    }
}

// MARK: - Contract revision 26: mobile simulator viewer

extension AidenRemoteClient {
    private struct SimulatorDeviceRequest: Encodable {
        let deviceId: String
    }

    /// Booting a simulator can take tens of seconds.
    static let simulatorOpenTimeout: TimeInterval = 120

    /// `GET /simulators?chatId=` never starts the hub and adds
    /// `chatDeviceIds`. Without a chat it is an explicit user action that may
    /// start an installed hub on the Mac (Retry).
    func simulators(chatId: String? = nil) async throws -> AidenSimulatorListing {
        var query: [URLQueryItem] = []
        if let chatId {
            try validateRemoteIdentifier(chatId)
            query = [URLQueryItem(name: "chatId", value: chatId)]
        }
        return try await send(method: "GET", path: ["simulators"], query: query)
    }

    func openSimulator(deviceId: String) async throws -> AidenSimulatorDevice {
        try validateSimulatorDeviceId(deviceId)
        let response: AidenSimulatorOpenResponse = try await send(
            method: "POST",
            path: ["simulators", "open"],
            body: SimulatorDeviceRequest(deviceId: deviceId),
            timeoutInterval: Self.simulatorOpenTimeout
        )
        guard response.device.id == deviceId else { try rejectContractResponse() }
        return response.device
    }

    /// The caller must have confirmed the shutdown with the user.
    func shutdownSimulator(deviceId: String) async throws {
        try validateSimulatorDeviceId(deviceId)
        let _: AidenSimulatorShutdownResponse = try await send(
            method: "POST",
            path: ["simulators", "shutdown"],
            body: SimulatorDeviceRequest(deviceId: deviceId)
        )
    }

    /// The hub relay's MJPEG stream for one device. Start it before the input
    /// socket: serve-sim accepts input only while screen capture runs.
    func simulatorStreamRequest(deviceId: String) throws -> URLRequest {
        try validateSimulatorDeviceId(deviceId)
        var request = try makeRequest(
            method: "GET",
            path: ["simulators", "hub", "vendor", "serve-sim", "helper", deviceId, "stream.mjpeg"],
            query: [],
            body: nil,
            headers: ["Accept": "multipart/x-mixed-replace, image/jpeg"],
            authenticated: true
        )
        request.timeoutInterval = AidenSimulatorTransport.idleTimeout
        return request
    }

    /// The helper input socket for one device. It carries the bearer and
    /// protocol headers and never an `Origin` (the relay refuses browser origins).
    func simulatorInputRequest(deviceId: String) throws -> URLRequest {
        try validateSimulatorDeviceId(deviceId)
        var request = try makeRequest(
            method: "GET",
            path: ["simulators", "hub", "vendor", "serve-sim", "helper", "ws"],
            query: [URLQueryItem(name: "device", value: deviceId)],
            body: nil,
            headers: [:],
            authenticated: true
        )
        guard let url = request.url,
            var components = URLComponents(url: url, resolvingAgainstBaseURL: false),
            components.scheme?.lowercased() == "https"
        else {
            throw AidenRemoteClientError.invalidEndpoint
        }
        components.scheme = "wss"
        guard let socketURL = components.url else { throw AidenRemoteClientError.invalidEndpoint }
        request.url = socketURL
        request.setValue(nil, forHTTPHeaderField: "Accept")
        request.setValue(nil, forHTTPHeaderField: "Origin")
        request.timeoutInterval = AidenSimulatorTransport.idleTimeout
        return request
    }

    /// A pinned session for one viewer's stream and socket, with the same
    /// trust as this client. The caller closes it when the viewer goes away.
    func makeSimulatorTransport() throws -> AidenSimulatorTransport {
        guard let simulatorTransportTrust else {
            throw AidenRemoteClientError.missingTrustConfiguration
        }
        return AidenSimulatorTransport(trust: simulatorTransportTrust)
    }

    private func validateSimulatorDeviceId(_ value: String) throws {
        guard AidenSimulatorDevice.isValidIdentifier(value) else {
            throw AidenRemoteClientError.invalidResponse
        }
    }
}

// Playback-only contract. TODO: mobile enablement/configuration is a future feature.
struct AidenReadAloudSource: Codable, Sendable {
    let chatId: String
    let messageId: String
    let sourceRevision: String
}
struct AidenReadAloudStart: Encodable, Sendable {
    let requestId: String
    let source: AidenReadAloudSource
    let settingsRevision: String
}
struct AidenReadAloudStop: Encodable, Sendable { let requestId: String }
struct AidenReadAloudAcknowledgement: Decodable { let ok: Bool }
struct AidenReadAloudError: Codable, Sendable { let message: String }
struct AidenReadAloudJob: Codable, Sendable {
    // Server gives each segment 60 seconds; allow 120 seconds without progress.
    static let maximumStalledPolls = 240
    static func nextStalledPollCount(previousReady: Int, currentReady: Int, stalled: Int) -> Int {
        currentReady > previousReady ? 0 : stalled + 1
    }
    let jobId: String
    let chatId: String?
    let phase: String
    let totalSegments: Int
    let readySegments: Int
    let error: AidenReadAloudError?
    var isValid: Bool {
        !jobId.isEmpty && jobId.utf8.count <= 128 && totalSegments > 0 && totalSegments <= 256 && readySegments >= 0
            && readySegments <= totalSegments
            && ["preparing", "generating", "buffering", "paused", "completed", "cancelled", "failed"].contains(phase)
    }
}
struct AidenReadAloudStatus: Codable, Sendable {
    let enabled: Bool
    let ready: Bool
    let settingsRevision: String
    let source: AidenReadAloudSource?
    let job: AidenReadAloudJob?
    static let setupGuidance =
        "Turn on Read Aloud in Aiden Agent on your computer: Settings → Voice & Speech → Text to Speech. Voice and keys stay on your computer, which sends the selected reply text to Google when you press Play. Charges may apply."
}
struct AidenReadAloudAudio: Codable, Sendable {
    let bytesBase64: String
    let mimeType: String
    let sampleRate: Int
    let channels: Int
    let segmentBytes: Int
    let nextOffset: Int
    let complete: Bool
    func validatedBytes(offset: Int, expectedTotal: Int?) throws -> Data {
        guard bytesBase64.utf8.count <= 87_384, let data = Data(base64Encoded: bytesBase64),
            !data.isEmpty, data.count <= 65_536, mimeType == "audio/wav",
            sampleRate == 24_000, channels == 1, segmentBytes > 0, segmentBytes <= 8 * 1_024 * 1_024,
            expectedTotal == nil || expectedTotal == segmentBytes,
            nextOffset == offset + data.count, nextOffset <= segmentBytes,
            complete == (nextOffset == segmentBytes)
        else { throw AidenReadAloudFailure.invalidAudio }
        return data
    }
}
enum AidenReadAloudFailure: LocalizedError {
    case invalidAudio, unavailable
    var errorDescription: String? {
        switch self {
        case .invalidAudio: return "Read Aloud received invalid audio. It will not retry generation automatically."
        case .unavailable: return "This soundbite is unavailable. It will not be generated again automatically."
        }
    }
}
extension AidenRemoteClient {
    func readAloudStatus(chatId: String? = nil) async throws -> AidenReadAloudStatus {
        try await send(method: "GET", path: chatId.map { ["chats", $0, "read-aloud"] } ?? ["read-aloud"])
    }
    func startReadAloud(chatId: String, request: AidenReadAloudStart) async throws -> AidenReadAloudJob {
        try await send(method: "POST", path: ["chats", chatId, "read-aloud"], body: request)
    }
    func stopReadAloud(chatId: String, requestId: String) async throws {
        let _: AidenReadAloudAcknowledgement = try await send(
            method: "POST", path: ["chats", chatId, "read-aloud", "stop"],
            body: AidenReadAloudStop(requestId: requestId))
    }
    func readAloudAudio(chatId: String, jobId: String, segment: Int, offset: Int) async throws -> AidenReadAloudAudio {
        try await send(
            method: "GET", path: ["chats", chatId, "read-aloud", "audio", jobId, String(segment), String(offset)],
            maximumResponseBytes: 100_000)
    }
}

/// Parsers whose frames `AidenRemoteClient` can stream.
protocol AidenSSEEventParsing: Sendable {
    associatedtype Event: Sendable
    mutating func consume(line: String) throws -> Event?
}

private struct AidenEmptyObject: Encodable {}

private enum AidenSpeechRequestGzip {
    enum CompressionError: Error { case failed }

    static func compress(_ input: Data) throws -> Data {
        var stream = z_stream()
        guard
            deflateInit2_(
                &stream, Z_DEFAULT_COMPRESSION, Z_DEFLATED,
                MAX_WBITS + 16, MAX_MEM_LEVEL, Z_DEFAULT_STRATEGY,
                ZLIB_VERSION, Int32(MemoryLayout<z_stream>.size)) == Z_OK
        else {
            throw CompressionError.failed
        }
        defer { deflateEnd(&stream) }

        let capacity = Int(compressBound(uLong(input.count))) + 18
        var output = Data(count: capacity)
        let written = try input.withUnsafeBytes { source in
            try output.withUnsafeMutableBytes { destination in
                stream.next_in = UnsafeMutablePointer<Bytef>(mutating: source.bindMemory(to: Bytef.self).baseAddress)
                stream.avail_in = uInt(input.count)
                stream.next_out = destination.bindMemory(to: Bytef.self).baseAddress
                stream.avail_out = uInt(capacity)
                guard deflate(&stream, Z_FINISH) == Z_STREAM_END else {
                    throw CompressionError.failed
                }
                return Int(stream.total_out)
            }
        }
        output.count = written
        return output
    }
}

/// Pins a run stream to one run: the current-run route adopts the first
/// frame's run, and every later frame must name it.
private final class AidenRunStreamIdentity: @unchecked Sendable {
    private let lock = NSLock()
    private var runId: String?

    init(runId: String? = nil) { self.runId = runId }

    func check(_ event: AidenRemoteRunEvent) throws {
        lock.lock()
        defer { lock.unlock() }
        if let runId, runId != event.runId { throw AidenRemoteClientError.invalidResponse }
        runId = event.runId
    }
}

/// Revision 50 (`attachments:raw`): a PNG or JPEG picture sent to an upload
/// route as its own bytes. The name travels percent-encoded in
/// `Aiden-Attachment-Name`; anything else keeps the JSON envelope.
struct AidenRawAttachmentUpload: Equatable, Sendable {
    static let nameHeader = "Aiden-Attachment-Name"
    static let mimeTypes: Set<String> = ["image/png", "image/jpeg"]
    /// The largest picture a Mac takes (`MAX_IMAGE_BYTES`, 8 MiB).
    static let maxBytes = 8 * 1024 * 1024
    static let maxEncodedNameLength = 2_048
    /// RFC 3986 unreserved characters, the only ones left as they are.
    private static let unreserved = CharacterSet(
        charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~"
    )

    let mimeType: String
    let encodedName: String
    let data: Data

    /// Nil when the upload is not a picture the raw route takes.
    init?(_ upload: AidenAttachmentUpload) {
        guard case .image(let name, let mimeType, let data) = upload,
            Self.mimeTypes.contains(mimeType),
            !data.isEmpty, data.count <= Self.maxBytes,
            let encoded = name.addingPercentEncoding(withAllowedCharacters: Self.unreserved),
            !encoded.isEmpty, encoded.count <= Self.maxEncodedNameLength
        else { return nil }
        self.mimeType = mimeType
        self.encodedName = encoded
        self.data = data
    }
}

/// Hears how much of one request's body has gone, for an upload's progress
/// bar. Everything else, trust included, stays with the session's delegate.
final class AidenUploadProgressDelegate: NSObject, URLSessionTaskDelegate, Sendable {
    let onProgress: @Sendable (Double) -> Void

    init(onProgress: @escaping @Sendable (Double) -> Void) {
        self.onProgress = onProgress
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        didSendBodyData bytesSent: Int64,
        totalBytesSent: Int64,
        totalBytesExpectedToSend: Int64
    ) {
        guard totalBytesExpectedToSend > 0 else { return }
        onProgress(min(1, max(0, Double(totalBytesSent) / Double(totalBytesExpectedToSend))))
    }
}

// MARK: - Contract revision 72: Live voice

extension AidenRemoteClient: AidenLiveVoiceTransport {
    func liveVoiceStatus() async throws -> AidenLiveVoiceStatus {
        try await send(method: "GET", path: ["live"])
    }

    /// Starts a call; only an explicit tap reaches here.
    func startLiveVoice() async throws -> AidenLiveVoiceSession {
        try await send(method: "POST", path: ["live", "sessions"], body: AidenEmptyObject(), acceptedStatus: [201])
    }

    /// Whole 40 ms chunks of 16 kHz mono 16-bit PCM, at most the session's `maxBytesPerPost`.
    func sendLiveVoiceAudio(sessionId: String, pcm16: Data) async throws {
        guard AidenLiveVoiceWire.isSessionId(sessionId), !pcm16.isEmpty, pcm16.count % 2 == 0 else {
            throw AidenRemoteClientError.invalidResponse
        }
        try await sendWithoutResponse(
            method: "POST",
            path: ["live", "sessions", sessionId, "audio"],
            body: pcm16,
            headers: ["Content-Type": "application/octet-stream"],
            acceptedStatus: [204]
        )
    }

    func sendLiveVoiceFrame(sessionId: String, jpeg: Data) async throws {
        guard AidenLiveVoiceWire.isSessionId(sessionId), !jpeg.isEmpty, jpeg.count <= AidenLiveVoiceWire.maxFrameBytes
        else {
            throw AidenRemoteClientError.invalidResponse
        }
        try await sendWithoutResponse(
            method: "POST",
            path: ["live", "sessions", sessionId, "frames"],
            body: jpeg,
            headers: ["Content-Type": "image/jpeg"],
            acceptedStatus: [204]
        )
    }

    func endLiveVoice(sessionId: String) async throws {
        guard AidenLiveVoiceWire.isSessionId(sessionId) else { throw AidenRemoteClientError.invalidResponse }
        try await sendWithoutResponse(
            method: "DELETE",
            path: ["live", "sessions", sessionId],
            headers: [:],
            acceptedStatus: [204]
        )
    }

    func liveVoiceEvents(sessionId: String) -> AsyncThrowingStream<AidenLiveVoiceEvent, Error> {
        guard AidenLiveVoiceWire.isSessionId(sessionId) else {
            return AsyncThrowingStream { $0.finish(throwing: AidenRemoteClientError.invalidResponse) }
        }
        return sseStream(path: ["live", "sessions", sessionId, "events"], after: 0, parser: AidenLiveVoiceSSEParser()) {
            _ in
        }
    }
}
