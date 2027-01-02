import Foundation
import Observation
import ImageIO

func aidenDecodeOptionalNonNull<Value: Decodable, Key: CodingKey>(
    _ type: Value.Type,
    from values: KeyedDecodingContainer<Key>,
    forKey key: Key
) throws -> Value? {
    guard values.contains(key) else { return nil }
    return try values.decode(type, forKey: key)
}

enum AidenChatRole: String, Codable, Sendable {
    case user
    case assistant
}

struct AidenChatMessage: Codable, Identifiable, Equatable, Sendable {
    /// Whether the host counts this as a reply for the Inbox
    /// (`lastAssistantAt`): an assistant message with visible text,
    /// attachments, artifacts, visuals or app panels, or a failed turn.
    var isInboxReply: Bool {
        guard role == .assistant else { return false }
        return !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            || !(attachments ?? []).isEmpty || !(htmlArtifacts ?? []).isEmpty
            || !(visuals ?? []).isEmpty || !(appPanels ?? []).isEmpty
            || !(appProposals ?? []).isEmpty
            || outcome?.status == .failed || timeline?.status == .failed
    }

    var isReadAloudEligible: Bool {
        role == .assistant && outcome == nil && (timeline == nil || timeline?.status == .completed)
            && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
    let id: String
    let role: AidenChatRole
    let text: String
    let reasoning: String?
    let attachments: [AidenMessageAttachment]?
    let htmlArtifacts: [AidenHtmlArtifact]?
    /// Additive in contract revision 28: the inline visuals this reply drew, in
    /// reply order. Entries this client cannot parse are dropped individually.
    let visuals: [AidenChatVisual]?
    let appPanels: [AidenAppControlPanel]?
    /// Additive in contract revision 75: host-owned 1-click App Proposal card refs.
    let appProposals: [AidenAppProposalRef]?
    let outcome: AidenMessageOutcome?
    let timeline: AidenGenerationTimeline?
    /// Additive in contract revision 60: `"voice"` on a user message Aiden Live
    /// sent for the person on the Mac. Any other value, or one on an assistant
    /// message, is ignored.
    let inputSource: String?
    let createdAt: Date

    /// The label drawn under a message Aiden Live sent ("By voice").
    static let voiceInputLabel = "By voice"

    /// Aiden Live sent this message for the person on the Mac.
    var isByVoice: Bool {
        role == .user && inputSource == "voice"
    }

    init(
        id: String,
        role: AidenChatRole,
        text: String,
        reasoning: String? = nil,
        attachments: [AidenMessageAttachment]? = nil,
        htmlArtifacts: [AidenHtmlArtifact]? = nil,
        visuals: [AidenChatVisual]? = nil,
        appPanels: [AidenAppControlPanel]? = nil,
        appProposals: [AidenAppProposalRef]? = nil,
        outcome: AidenMessageOutcome? = nil,
        timeline: AidenGenerationTimeline? = nil,
        inputSource: String? = nil,
        createdAt: Date
    ) {
        self.id = id
        self.role = role
        self.text = text
        self.reasoning = reasoning
        self.attachments = attachments
        self.htmlArtifacts = htmlArtifacts
        self.visuals = visuals
        self.appPanels = appPanels
        self.appProposals = appProposals
        self.outcome = outcome
        self.timeline = timeline
        self.inputSource = role == .user && inputSource == "voice" ? inputSource : nil
        self.createdAt = createdAt
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        role = try values.decode(AidenChatRole.self, forKey: .role)
        text = try values.decode(String.self, forKey: .text)
        reasoning = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .reasoning)
        attachments = try aidenDecodeOptionalNonNull(
            [AidenMessageAttachment].self,
            from: values,
            forKey: .attachments
        )
        htmlArtifacts = try aidenDecodeOptionalNonNull(
            [AidenHtmlArtifact].self,
            from: values,
            forKey: .htmlArtifacts
        )
        // Additive and lenient: a malformed list or entry never rejects the
        // message, so an older or newer Mac's visuals cannot hide the reply.
        visuals = (try? values.decodeIfPresent([AidenLossyChatVisual].self, forKey: .visuals))
            .map(AidenChatVisual.deduplicated)
        let panels = try? values.decode([AidenAppControlPanel].self, forKey: .appPanels)
        appPanels =
            role == .assistant && (panels?.count ?? 0) <= 4 && (panels?.allSatisfy(\.isWireSafe) ?? false)
                && Set(panels?.map(\.id) ?? []).count == panels?.count ? panels : nil
        let proposals = try? values.decode([AidenAppProposalRef].self, forKey: .appProposals)
        appProposals =
            role == .assistant && !(proposals?.isEmpty ?? true) && (proposals?.count ?? 0) <= 8
                && (proposals?.allSatisfy(\.isWireSafe) ?? false)
                && Set(proposals?.map(\.id) ?? []).count == proposals?.count ? proposals : nil
        outcome = try aidenDecodeOptionalNonNull(
            AidenMessageOutcome.self,
            from: values,
            forKey: .outcome
        )
        timeline = try aidenDecodeOptionalNonNull(
            AidenGenerationTimeline.self,
            from: values,
            forKey: .timeline
        )
        // Lenient: only "voice" on a user message is kept; anything else is dropped
        // without rejecting the message.
        let source = try? values.decodeIfPresent(String.self, forKey: .inputSource)
        inputSource = role == .user && source == "voice" ? source : nil
        createdAt = try values.decode(Date.self, forKey: .createdAt)
    }

    var isWireSafe: Bool {
        !id.isEmpty
            && id.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength
            && text.unicodeScalars.count <= AidenRemoteProtocol.maxTextLength
            && (reasoning == nil || (role == .assistant && !reasoning!.isEmpty && reasoning!.utf16.count <= 100_000))
            && (attachments?.count ?? 0) <= 20
            && (attachments?.allSatisfy(\.isWireSafe) ?? true)
            && (htmlArtifacts?.count ?? 0) <= 40
            && (htmlArtifacts?.allSatisfy(\.isWireSafe) ?? true)
            && (visuals?.count ?? 0) <= AidenChatVisual.maximumPerMessage
            && (visuals?.allSatisfy(\.isWireSafe) ?? true)
            && (outcome?.isWireSafe ?? true)
            // Generation timelines originate in JavaScript, where String.length
            // measures UTF-16 code units. Keep that wire offset convention while
            // retaining Unicode-scalar counting for the independent text bound.
            && (timeline?.isRendererSafe(contentLength: text.utf16.count, reasoningLength: reasoning?.utf16.count)
                ?? true)
    }

    private enum CodingKeys: String, CodingKey {
        case id, role, text, reasoning, attachments, htmlArtifacts, visuals, appPanels, appProposals, outcome, timeline,
            inputSource, createdAt
    }
}

/// One inline visual (contract revision 28): a native `render_ui` component or
/// a sandboxed `render_artifact` page drawn on the Mac. Phones never receive
/// its markup; they show the Mac's snapshot image, its text description, or
/// its title, at the timeline tool step that drew it.
struct AidenChatVisual: Codable, Identifiable, Equatable, Sendable {
    static let maximumPerMessage = 40
    static let maximumTitleLength = 120
    static let maximumFallbackTextLength = 4_000
    static let snapshotAttachmentPrefix = "visual-snapshot_"

    enum Kind: String, Codable, Sendable {
        case ui
        case html
        /// A kind a newer Mac introduced; it still shows its snapshot or text.
        case other

        init(from decoder: Decoder) throws {
            let raw = try decoder.singleValueContainer().decode(String.self)
            self = Kind(rawValue: raw) ?? .other
        }
    }

    enum Layout: String, Codable, Sendable {
        case wide
    }

    let id: String
    let kind: Kind
    let title: String
    let toolCallId: String?
    let fallbackText: String?
    let snapshotAttachmentId: String?
    let layout: Layout?

    init(
        id: String,
        kind: Kind,
        title: String,
        toolCallId: String? = nil,
        fallbackText: String? = nil,
        snapshotAttachmentId: String? = nil,
        layout: Layout? = nil
    ) {
        self.id = id
        self.kind = kind
        self.title = title
        self.toolCallId = toolCallId
        self.fallbackText = fallbackText
        self.snapshotAttachmentId = snapshotAttachmentId
        self.layout = layout
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        kind = try values.decode(Kind.self, forKey: .kind)
        title = try values.decode(String.self, forKey: .title)
        toolCallId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .toolCallId)
        fallbackText = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .fallbackText)
        snapshotAttachmentId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .snapshotAttachmentId)
        // Layout is a presentation hint; an unknown value is ignored rather
        // than costing the visual.
        layout = try? values.decodeIfPresent(Layout.self, forKey: .layout)
        guard isWireSafe else {
            throw DecodingError.dataCorruptedError(
                forKey: .id,
                in: values,
                debugDescription: "Chat visual contains an unsafe identity, title, tool call, or description."
            )
        }
    }

    var isWireSafe: Bool {
        Self.isSafeIdentifier(id)
            && !title.isEmpty
            && title.unicodeScalars.count <= Self.maximumTitleLength
            && (toolCallId.map(Self.isToolCallIdentifier) ?? true)
            && (fallbackText.map { !$0.isEmpty && $0.unicodeScalars.count <= Self.maximumFallbackTextLength } ?? true)
            && (snapshotAttachmentId.map(Self.isSafeIdentifier) ?? true)
    }

    /// Keeps the first entry per id, in reply order, so row identities stay unique.
    static func deduplicated(_ entries: [AidenLossyChatVisual]) -> [AidenChatVisual] {
        var seen = Set<String>()
        return entries.compactMap(\.value).filter { seen.insert($0.id).inserted }
    }

    private static func isSafeIdentifier(_ value: String) -> Bool {
        !value.isEmpty && value.unicodeScalars.count <= 256
            && value.unicodeScalars.allSatisfy { scalar in
                switch scalar.value {
                case 48...57, 65...90, 97...122, 45, 46, 58, 95: return true
                default: return false
                }
            }
    }

    /// `call-<n>` with a positive decimal `n`, as the Mac's timeline names tool calls.
    private static func isToolCallIdentifier(_ value: String) -> Bool {
        guard value.hasPrefix("call-") else { return false }
        let digits = value.dropFirst(5)
        return !digits.isEmpty && digits.count <= 16 && digits.first != "0"
            && digits.unicodeScalars.allSatisfy { (48...57).contains($0.value) }
    }

    private enum CodingKeys: String, CodingKey {
        case id, kind, title, toolCallId, fallbackText, snapshotAttachmentId, layout
    }
}

/// Decodes one `visuals` entry without letting a malformed entry fail the list.
struct AidenLossyChatVisual: Decodable {
    let value: AidenChatVisual?

    init(from decoder: Decoder) throws {
        value = try? AidenChatVisual(from: decoder)
    }
}

/// Presentation decisions for inline visuals, kept pure so they can be tested
/// without rendering the transcript.
enum AidenChatVisualPresentation {
    /// Whether an attachment is a visual's snapshot rather than a user-facing
    /// image: either a visual names it, or it carries the reserved id prefix.
    static func isSnapshotAttachment(_ attachment: AidenMessageAttachment, in message: AidenChatMessage) -> Bool {
        attachment.id.hasPrefix(AidenChatVisual.snapshotAttachmentPrefix)
            || (message.visuals?.contains { $0.snapshotAttachmentId == attachment.id } ?? false)
    }

    /// The attachments the ordinary attachment strip shows: everything except
    /// snapshots, which appear once, inline at their visual.
    static func stripAttachments(for message: AidenChatMessage) -> [AidenMessageAttachment] {
        (message.attachments ?? []).filter { !isSnapshotAttachment($0, in: message) }
    }

    /// The image attachment holding a visual's snapshot, when the message
    /// carries one that the image views can display.
    static func snapshotAttachment(
        for visual: AidenChatVisual,
        in message: AidenChatMessage
    ) -> AidenMessageAttachment? {
        guard let id = visual.snapshotAttachmentId, let attachments = message.attachments else { return nil }
        let matches = attachments.filter { $0.id == id }
        guard matches.count == 1, let attachment = matches.first,
            AidenMessageAttachmentPresentation.isDisplayableImage(attachment)
        else { return nil }
        return attachment
    }

    /// The visuals that get an inline row, in reply order. An html visual gets
    /// one when the message carries its usable snapshot, or when the Mac offers
    /// the visual viewer (`viewerAvailable`), whose title card opens it
    /// interactively. Otherwise it gets none: its "Can't view on this device"
    /// card already represents it. Other kinds always get a row, falling back
    /// from snapshot to description to title.
    static func rowVisuals(in message: AidenChatMessage, viewerAvailable: Bool) -> [AidenChatVisual] {
        (message.visuals ?? []).filter { visual in
            visual.kind != .html || replacesHtmlArtifactCard(visual, in: message, viewerAvailable: viewerAvailable)
        }
    }

    /// HTML artifacts that still need the "Can't view on this device" card:
    /// those without a visual this message can show, either by its snapshot or,
    /// when the Mac offers the viewer, interactively.
    static func unviewableHtmlArtifacts(in message: AidenChatMessage, viewerAvailable: Bool) -> [AidenHtmlArtifact] {
        let replaced = Set(
            (message.visuals ?? []).compactMap { visual in
                replacesHtmlArtifactCard(visual, in: message, viewerAvailable: viewerAvailable) ? visual.id : nil
            })
        return (message.htmlArtifacts ?? []).filter { !replaced.contains($0.id) }
    }

    private static func replacesHtmlArtifactCard(
        _ visual: AidenChatVisual,
        in message: AidenChatMessage,
        viewerAvailable: Bool
    ) -> Bool {
        snapshotAttachment(for: visual, in: message) != nil || (viewerAvailable && visual.kind == .html)
    }
}

enum AidenMessageAttachmentPresentation {
    /// An attachment the inline image views decode: a bounded, non-empty PNG or JPEG image.
    static func isDisplayableImage(_ attachment: AidenMessageAttachment) -> Bool {
        attachment.kind == .image
            && (attachment.mimeType == "image/jpeg" || attachment.mimeType == "image/png")
            && attachment.size > 0
            && attachment.size <= AidenAttachmentImageValidation.maximumBytes
    }
}

struct AidenHtmlArtifact: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let title: String

    var isWireSafe: Bool {
        !id.isEmpty
            && id.unicodeScalars.count <= 256
            && !title.isEmpty
            && title.unicodeScalars.count <= 120
    }
}

enum AidenAgentStepStatus: String, Codable, Sendable {
    case pending
    case awaitingApproval = "awaiting_approval"
    case running
    case completed
    case failed
    case blocked
    case cancelled

    var isActive: Bool {
        self == .pending || self == .awaitingApproval || self == .running
    }

    var isIssue: Bool {
        self == .failed || self == .blocked || self == .cancelled
    }
}

enum AidenGenerationTimelineStatus: String, Codable, Sendable {
    case running
    case completed
    case failed
    case cancelled
}

enum AidenGenerationCancellationOrigin: String, Codable, Sendable {
    case userStop = "user_stop"
    case chatDeletion = "chat_deletion"
    case workspaceAuthorityChange = "workspace_authority_change"
    case computerUseDisabled = "computer_use_disabled"
    case scheduledTaskCancel = "scheduled_task_cancel"
    case applicationShutdown = "application_shutdown"
}

struct AidenGenerationClaimCheck: Codable, Equatable, Sendable {
    enum Kind: String, Codable, Sendable {
        case unverifiedSuccess = "unverified_success"
    }

    let kind: Kind
    let stepIds: [String]
}

struct AidenProducedFile: Codable, Equatable, Sendable {
    let relativePath: String
    let operation: String
    let bytes: Int

    func isValid(toolName: String?) -> Bool {
        let expected = toolName == "write_file" ? "written" : toolName == "edit_file" ? "edited" : nil
        return expected != nil && operation == expected
            && !relativePath.isEmpty && relativePath.unicodeScalars.count <= 240
            && !relativePath.hasPrefix("/") && !relativePath.hasPrefix("~")
            && relativePath.range(of: "^[A-Za-z]:/", options: .regularExpression) == nil
            && !relativePath.unicodeScalars.contains { $0.value < 32 || $0.value == 127 || $0 == "\\" }
            && !relativePath.components(separatedBy: "/").contains { $0.isEmpty || $0 == "." || $0 == ".." }
            && (0...1_000_000_000).contains(bytes)
    }
}

extension AidenProducedFile {
    private static let linkPathCharacters = CharacterSet(
        charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~/")

    /// A `./relative` link the chat's workspace link routing opens, or nil
    /// when that routing would refuse this path (a colon, `?`, `#`, too deep
    /// or too long), so the activity line stays plain text.
    var workspaceLink: URL? {
        guard let encoded = relativePath.addingPercentEncoding(withAllowedCharacters: Self.linkPathCharacters) else {
            return nil
        }
        let raw = "./" + encoded
        guard AidenWorkspaceFileLink.path(raw) == relativePath else { return nil }
        return URL(string: raw)
    }
}

struct AidenAgentLineChanges: Codable, Equatable, Sendable {
    let additions: Int
    let deletions: Int
}

/// What the owner chose in a settled `ask_user_question` card, carried on its
/// completed timeline step so the transcript can show the questions and
/// answers in place of the generic activity line. Decoding throws for any
/// recap the desktop would reject; `AidenAgentStep` then drops only the recap.
struct AidenQuestionnaireRecap: Codable, Equatable, Sendable {
    static let toolName = "ask_user_question"
    static let maxItems = 4
    static let maxOptions = 5
    static let maxQuestionLength = 1_000
    static let maxHeaderLength = 16
    static let maxLabelLength = 60
    static let maxCustomLength = 1_000

    enum Outcome: String, Codable, Sendable {
        case answered
        case dismissed
        case expired
    }

    struct Item: Codable, Equatable, Sendable {
        enum Kind: String, Codable, Sendable {
            case option
            case multi
            case custom
            case skipped
        }

        /// How the answer line under a question reads.
        enum Answer: Equatable, Sendable {
            /// One option label, or a multi-select's labels joined with ", ".
            case chosen(String)
            /// The owner's own words, quoted.
            case custom(String)
            /// A question left without an answer.
            case unanswered(String)
        }

        let question: String
        let header: String
        let kind: Kind
        let answers: [String]

        func answer(for outcome: Outcome) -> Answer {
            switch kind {
            case .skipped:
                switch outcome {
                case .answered: return .unanswered("Skipped")
                case .dismissed: return .unanswered("Dismissed")
                case .expired: return .unanswered("No answer")
                }
            case .custom:
                return .custom("\u{201C}\(answers.first ?? "")\u{201D}")
            case .option, .multi:
                return .chosen(answers.joined(separator: ", "))
            }
        }
    }

    let version: Int
    let outcome: Outcome
    let items: [Item]

    init(version: Int = 1, outcome: Outcome, items: [Item]) {
        self.version = version
        self.outcome = outcome
        self.items = items
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        version = try values.decode(Int.self, forKey: .version)
        outcome = try values.decode(Outcome.self, forKey: .outcome)
        items = try values.decode([Item].self, forKey: .items)
        guard isValid else {
            throw DecodingError.dataCorrupted(
                .init(
                    codingPath: decoder.codingPath,
                    debugDescription: "Invalid ask_user_question recap"
                ))
        }
    }

    private enum CodingKeys: String, CodingKey {
        case version, outcome, items
    }

    var isValid: Bool {
        guard version == 1, (1...Self.maxItems).contains(items.count) else { return false }
        return items.allSatisfy { item in
            guard Self.isSafeText(item.question, maximum: Self.maxQuestionLength),
                Self.isSafeText(item.header, maximum: Self.maxHeaderLength)
            else { return false }
            switch item.kind {
            case .skipped:
                return item.answers.isEmpty
            case .option:
                return outcome == .answered && item.answers.count == 1
                    && Self.isSafeText(item.answers[0], maximum: Self.maxLabelLength)
            case .multi:
                return outcome == .answered
                    && (1...Self.maxOptions).contains(item.answers.count)
                    && Set(item.answers).count == item.answers.count
                    && item.answers.allSatisfy { Self.isSafeText($0, maximum: Self.maxLabelLength) }
            case .custom:
                return outcome == .answered && item.answers.count == 1
                    && Self.isSafeText(item.answers[0], maximum: Self.maxCustomLength)
            }
        }
    }

    /// Non-blank, within `maximum` code points, and free of C0 controls other
    /// than tab and newline, and of DEL.
    private static func isSafeText(_ value: String, maximum: Int) -> Bool {
        !value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && value.unicodeScalars.count <= maximum
            && !value.unicodeScalars.contains { scalar in
                (scalar.value < 32 && scalar.value != 9 && scalar.value != 10) || scalar.value == 127
            }
    }
}

/// The values a `web_fetch` extract call read, carried on its completed
/// timeline step so the transcript can show each value with the page line it
/// came from (contract revision 38). Display-only: it never holds the page or
/// the request. Decoding throws for any recap the desktop would reject;
/// `AidenAgentStep` then drops only the recap.
struct AidenWebExtractRecap: Codable, Equatable, Sendable {
    static let toolName = "web_fetch"
    static let maxFields = 16
    static let maxHostLength = 253
    static let maxValueLength = 200
    static let maxSourceLineLength = 200

    /// Why extraction failed; the page text was read instead.
    enum Failure: String, Codable, Sendable {
        case setup
        case auth
        case quota
        case timeout
        case unavailable
        case invalidResponse = "invalid-response"

        /// The same words the desktop card uses.
        var message: String {
            switch self {
            case .setup: return "the extraction model is not set up"
            case .auth: return "the extraction model rejected every saved key"
            case .quota: return "the extraction model is rate-limited or out of quota"
            case .timeout: return "the extraction model did not answer in time"
            case .unavailable: return "the extraction model could not be reached"
            case .invalidResponse: return "the extraction model sent an answer Aiden could not read"
            }
        }
    }

    struct Field: Codable, Equatable, Sendable, Identifiable {
        enum Status: String, Codable, Sendable {
            /// Typed, confident and found on the page.
            case extracted
            /// A guess, never a value read from the page.
            case uncertain
            /// The page has no value.
            case absent = "null"
        }

        let name: String
        let status: Status
        /// Display form of the value or the guess.
        let value: String?
        let confidence: Double?
        let sourceLine: String?
        /// An uncertain value that appears nowhere on the page.
        let notFound: Bool?

        var id: String { name }

        /// A field name as people read it: `pro_monthly` reads `pro monthly`.
        var label: String {
            let words = name.split(separator: "_", omittingEmptySubsequences: true).joined(separator: " ")
            return words.isEmpty ? name : words
        }

        init(
            name: String,
            status: Status,
            value: String? = nil,
            confidence: Double? = nil,
            sourceLine: String? = nil,
            notFound: Bool? = nil
        ) {
            self.name = name
            self.status = status
            self.value = value
            self.confidence = confidence
            self.sourceLine = sourceLine
            self.notFound = notFound
        }

        init(from decoder: Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            name = try values.decode(String.self, forKey: .name)
            status = try values.decode(Status.self, forKey: .status)
            value = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .value)
            confidence = try aidenDecodeOptionalNonNull(Double.self, from: values, forKey: .confidence)
            sourceLine = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .sourceLine)
            notFound = try aidenDecodeOptionalNonNull(Bool.self, from: values, forKey: .notFound)
        }

        private enum CodingKeys: String, CodingKey {
            case name, status, value, confidence, sourceLine, notFound
        }
    }

    let version: Int
    let host: String
    let cut: Bool
    let error: Failure?
    let fields: [Field]

    init(version: Int = 1, host: String, cut: Bool = false, error: Failure? = nil, fields: [Field]) {
        self.version = version
        self.host = host
        self.cut = cut
        self.error = error
        self.fields = fields
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        version = try values.decode(Int.self, forKey: .version)
        host = try values.decode(String.self, forKey: .host)
        cut = try values.decode(Bool.self, forKey: .cut)
        error = try aidenDecodeOptionalNonNull(Failure.self, from: values, forKey: .error)
        fields = try values.decode([Field].self, forKey: .fields)
        guard isValid else {
            throw DecodingError.dataCorrupted(
                .init(
                    codingPath: decoder.codingPath,
                    debugDescription: "Invalid web page extract recap"
                ))
        }
    }

    private enum CodingKeys: String, CodingKey {
        case version, host, cut, error, fields
    }

    var isValid: Bool {
        guard version == 1, Self.isOneLine(host, maximum: Self.maxHostLength) else { return false }
        // A failed page has no fields; a page that worked has one to sixteen.
        if error != nil {
            guard fields.isEmpty else { return false }
        } else {
            guard (1...Self.maxFields).contains(fields.count) else { return false }
        }
        guard Set(fields.map(\.name)).count == fields.count else { return false }
        return fields.allSatisfy { field in
            guard Self.isFieldName(field.name) else { return false }
            if field.status == .absent {
                return field.value == nil && field.confidence == nil
                    && field.sourceLine == nil && field.notFound == nil
            }
            if let value = field.value, !Self.isOneLine(value, maximum: Self.maxValueLength) { return false }
            if let confidence = field.confidence, !(confidence.isFinite && (0.0...1.0).contains(confidence)) {
                return false
            }
            if let sourceLine = field.sourceLine, !Self.isOneLine(sourceLine, maximum: Self.maxSourceLineLength) {
                return false
            }
            if let notFound = field.notFound, !(notFound && field.status == .uncertain) { return false }
            // Extracted means typed, confident and on the page: all three are present.
            if field.status == .extracted {
                return field.value != nil && field.confidence != nil && field.sourceLine != nil
            }
            return true
        }
    }

    /// One to 64 ASCII letters, digits and underscores, not starting with a digit.
    private static func isFieldName(_ name: String) -> Bool {
        let scalars = name.unicodeScalars
        guard (1...64).contains(scalars.count), let first = scalars.first, !(0x30...0x39).contains(first.value) else {
            return false
        }
        return scalars.allSatisfy { scalar in
            switch scalar.value {
            case 0x30...0x39, 0x41...0x5A, 0x5F, 0x61...0x7A: return true
            default: return false
            }
        }
    }

    /// The whitespace JavaScript's `\s` matches, so the phone accepts exactly
    /// the single-line strings the desktop parser accepts.
    private static let lineBreakingSpaces: Set<UInt32> = [
        0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0xA0, 0x1680, 0x2000, 0x2001, 0x2002, 0x2003,
        0x2004, 0x2005, 0x2006, 0x2007, 0x2008, 0x2009, 0x200A, 0x2028, 0x2029,
        0x202F, 0x205F, 0x3000, 0xFEFF,
    ]

    /// Non-empty, within `maximum` code points, free of control characters, and
    /// spaced only by single U+0020 spaces with none at either end.
    private static func isOneLine(_ value: String, maximum: Int) -> Bool {
        let scalars = Array(value.unicodeScalars)
        guard !scalars.isEmpty, scalars.count <= maximum,
            scalars.first?.value != 0x20, scalars.last?.value != 0x20
        else { return false }
        var previousWasSpace = false
        for scalar in scalars {
            if scalar.value < 32 || scalar.value == 127 || lineBreakingSpaces.contains(scalar.value) {
                return false
            }
            let isSpace = scalar.value == 0x20
            if isSpace && previousWasSpace { return false }
            previousWasSpace = isSpace
        }
        return true
    }
}

/// The video the agent recorded of a browser tab, carried on its completed
/// `browser_recording_stop` timeline step (contract revision 46).
/// Display-only: the recording's id, type, length and size, never the video,
/// its path or the page. Decoding throws for any recap the desktop parser
/// (`parseBrowserRecordingRecap`) rejects, including one with other keys;
/// `AidenAgentStep` then drops only the recap.
struct AidenBrowserRecordingRecap: Codable, Equatable, Sendable {
    static let toolName = "browser_recording_stop"
    /// The recorder stops itself at this size; the Mac never serves more.
    static let maxSizeBytes = 128 * 1_048_576
    /// Five minutes, plus room for the stop itself.
    static let maxDurationMs = 6 * 60_000

    enum MimeType: String, Codable, Sendable {
        /// H.264 MP4: what the recorder saves, and what the phone can play.
        case mp4 = "video/mp4"
        /// The recorder's fallback when H.264 encoding is unavailable.
        case webm = "video/webm"

        var fileExtension: String {
            switch self {
            case .mp4: return "mp4"
            case .webm: return "webm"
            }
        }
    }

    let id: String
    let mimeType: MimeType
    let durationMs: Int
    let sizeBytes: Int

    init(id: String, mimeType: MimeType, durationMs: Int, sizeBytes: Int) {
        self.id = id
        self.mimeType = mimeType
        self.durationMs = durationMs
        self.sizeBytes = sizeBytes
    }

    init(from decoder: Decoder) throws {
        let keys = try decoder.container(keyedBy: AidenDynamicCodingKey.self).allKeys
        let values = try decoder.container(keyedBy: CodingKeys.self)
        guard Set(keys.map(\.stringValue)) == ["id", "mimeType", "durationMs", "sizeBytes"] else {
            throw DecodingError.dataCorruptedError(
                forKey: .id,
                in: values,
                debugDescription: "A browser recording recap carries exactly its four keys."
            )
        }
        id = try values.decode(String.self, forKey: .id)
        mimeType = try values.decode(MimeType.self, forKey: .mimeType)
        durationMs = try values.decode(Int.self, forKey: .durationMs)
        sizeBytes = try values.decode(Int.self, forKey: .sizeBytes)
        guard isValid else {
            throw DecodingError.dataCorrupted(
                .init(
                    codingPath: decoder.codingPath,
                    debugDescription: "Invalid browser recording recap"
                ))
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, mimeType, durationMs, sizeBytes
    }

    var isValid: Bool {
        Self.isRecordingID(id)
            && (0...Self.maxDurationMs).contains(durationMs)
            && (1...Self.maxSizeBytes).contains(sizeBytes)
    }

    /// `recording-` and a lowercase UUID, the only shape the recorder names.
    static func isRecordingID(_ value: String) -> Bool {
        let prefix = Array("recording-".unicodeScalars)
        let scalars = Array(value.unicodeScalars)
        guard scalars.count == prefix.count + 36, Array(scalars.prefix(prefix.count)) == prefix else {
            return false
        }
        for (offset, scalar) in scalars.dropFirst(prefix.count).enumerated() {
            if offset == 8 || offset == 13 || offset == 18 || offset == 23 {
                guard scalar.value == 0x2D else { return false }
            } else {
                guard (0x30...0x39).contains(scalar.value) || (0x61...0x66).contains(scalar.value) else {
                    return false
                }
            }
        }
        return true
    }

    /// Only MP4 plays on the phone; a WebM fallback is watched on the Mac.
    var playsOnPhone: Bool { mimeType == .mp4 }

    /// `0:07`, `1:30`: the same length the desktop card shows.
    var durationLabel: String {
        let seconds = (max(0, durationMs) + 500) / 1000
        let remainder = seconds % 60
        return "\(seconds / 60):\(remainder < 10 ? "0" : "")\(remainder)"
    }

    /// `1.2 MB` at or above 1 MiB, otherwise `640 KB` (at least `1 KB`),
    /// rounded half up like the desktop card.
    var sizeLabel: String {
        let mebibyte = 1_048_576
        if sizeBytes >= mebibyte {
            let tenths = (sizeBytes * 10 + mebibyte / 2) / mebibyte
            return "\(tenths / 10).\(tenths % 10) MB"
        }
        return "\(max(1, (sizeBytes + 512) / 1024)) KB"
    }

    /// What VoiceOver reads for the card, as on the desktop.
    var accessibilityLabel: String { "Browser recording, \(durationLabel)" }
}

/// The bytes of a browser recording as the Mac served them.
struct AidenBrowserRecordingContent: Equatable, Sendable {
    let data: Data
    let mimeType: AidenBrowserRecordingRecap.MimeType
}

/// The outcome of pressing Play on a browser recording.
enum AidenBrowserRecordingLoad: Equatable, Sendable {
    /// The video, saved for the player at this file URL.
    case ready(URL)
    /// The Mac no longer has it (404).
    case missing
    /// Anything else: offline, refused, or an answer the phone rejected.
    case failed

    static let watchOnMacMessage = "Watch this recording on your computer."
    static let missingMessage = "This recording is no longer on the computer."
    static let failedMessage = "This recording can\u{2019}t be played right now."

    /// A 404 means the recording is gone; every other failure may pass.
    static func failure(after error: Error) -> AidenBrowserRecordingLoad {
        guard let clientError = error as? AidenRemoteClientError else { return .failed }
        switch clientError {
        case .server(let statusCode, _):
            return statusCode == 404 ? .missing : .failed
        case .unexpectedStatus(let statusCode):
            return statusCode == 404 ? .missing : .failed
        default:
            return .failed
        }
    }
}

/// Where a downloaded recording waits for the player: a temporary file named
/// by the recording's id and type. The player's dismissal removes it.
enum AidenBrowserRecordingFile {
    static func directory(in root: URL = FileManager.default.temporaryDirectory) -> URL {
        root.appending(path: "AidenBrowserRecordings", directoryHint: .isDirectory)
    }

    static func url(
        for recording: AidenBrowserRecordingRecap,
        in root: URL = FileManager.default.temporaryDirectory
    ) -> URL {
        directory(in: root).appending(
            path: "\(recording.id)-\(UUID().uuidString).\(recording.mimeType.fileExtension)",
            directoryHint: .notDirectory
        )
    }

    /// Saves the video and returns its file. Throws for an id the recorder
    /// would never name, so nothing is written outside the folder.
    static func write(
        _ data: Data,
        for recording: AidenBrowserRecordingRecap,
        in root: URL = FileManager.default.temporaryDirectory
    ) throws -> URL {
        guard AidenBrowserRecordingRecap.isRecordingID(recording.id), !data.isEmpty else {
            throw CocoaError(.fileWriteInvalidFileName)
        }
        try FileManager.default.createDirectory(at: directory(in: root), withIntermediateDirectories: true)
        let file = url(for: recording, in: root)
        try data.write(to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        return file
    }

    static func remove(_ file: URL) {
        try? FileManager.default.removeItem(at: file)
    }
}

struct AidenAgentStep: Codable, Identifiable, Equatable, Sendable {
    enum Kind: String, Codable, Sendable {
        case tool
        case thinking
    }

    let id: String
    let order: Int
    let kind: Kind
    let toolCallId: String?
    let toolName: String?
    let label: String?
    let status: AidenAgentStepStatus?
    let startedAt: Double
    let updatedAt: Double
    let finishedAt: Double?
    let contentOffset: Int?
    let reasoningStartOffset: Int?
    let reasoningEndOffset: Int?
    let durationMs: Double?
    let target: String?
    let detail: String?
    let lineChanges: AidenAgentLineChanges?
    let producedFile: AidenProducedFile?
    /// Present only on a completed `ask_user_question` step.
    let questionnaire: AidenQuestionnaireRecap?
    /// Present only on a completed `web_fetch` step that ran in extract mode.
    let extraction: AidenWebExtractRecap?
    /// Present only on a completed `browser_recording_stop` step (revision 46).
    let recording: AidenBrowserRecordingRecap?
    /// Contract revision 62: `true` only on a cancelled tool step Aiden
    /// cancelled because the person pressed Stop. Any other value, or the key
    /// on a step that did not end cancelled, decodes as `nil`.
    let stoppedByUser: Bool?

    init(
        id: String,
        order: Int,
        kind: Kind,
        toolCallId: String? = nil,
        toolName: String?,
        label: String?,
        status: AidenAgentStepStatus?,
        startedAt: Double,
        updatedAt: Double,
        finishedAt: Double?,
        contentOffset: Int?,
        reasoningStartOffset: Int? = nil,
        reasoningEndOffset: Int? = nil,
        durationMs: Double?,
        target: String?,
        detail: String?,
        lineChanges: AidenAgentLineChanges?,
        producedFile: AidenProducedFile? = nil,
        questionnaire: AidenQuestionnaireRecap? = nil,
        extraction: AidenWebExtractRecap? = nil,
        recording: AidenBrowserRecordingRecap? = nil,
        stoppedByUser: Bool? = nil
    ) {
        self.id = id
        self.order = order
        self.kind = kind
        self.toolCallId = toolCallId
        self.toolName = toolName
        self.label = label
        self.status = status
        self.startedAt = startedAt
        self.updatedAt = updatedAt
        self.finishedAt = finishedAt
        self.contentOffset = contentOffset
        self.reasoningStartOffset = reasoningStartOffset
        self.reasoningEndOffset = reasoningEndOffset
        self.durationMs = durationMs
        self.target = target
        self.detail = detail
        self.lineChanges = lineChanges
        self.producedFile = producedFile
        self.questionnaire = questionnaire
        self.extraction = extraction
        self.recording = recording
        self.stoppedByUser = stoppedByUser
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        order = try values.decode(Int.self, forKey: .order)
        kind = try values.decode(Kind.self, forKey: .kind)
        toolCallId = try aidenDecodeOptionalNonNull(
            String.self,
            from: values,
            forKey: .toolCallId
        )
        toolName = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .toolName)
        label = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .label)
        status = try aidenDecodeOptionalNonNull(
            AidenAgentStepStatus.self,
            from: values,
            forKey: .status
        )
        startedAt = try values.decode(Double.self, forKey: .startedAt)
        updatedAt = try values.decode(Double.self, forKey: .updatedAt)
        finishedAt = try aidenDecodeOptionalNonNull(Double.self, from: values, forKey: .finishedAt)
        contentOffset = try aidenDecodeOptionalNonNull(Int.self, from: values, forKey: .contentOffset)
        reasoningStartOffset = try aidenDecodeOptionalNonNull(Int.self, from: values, forKey: .reasoningStartOffset)
        reasoningEndOffset = try aidenDecodeOptionalNonNull(Int.self, from: values, forKey: .reasoningEndOffset)
        durationMs = try aidenDecodeOptionalNonNull(Double.self, from: values, forKey: .durationMs)
        target = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .target)
        detail = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .detail)
        producedFile = try aidenDecodeOptionalNonNull(AidenProducedFile.self, from: values, forKey: .producedFile)
        lineChanges = try aidenDecodeOptionalNonNull(
            AidenAgentLineChanges.self,
            from: values,
            forKey: .lineChanges
        )
        // A malformed or misplaced recap is dropped; the step itself still
        // renders as an ordinary activity line.
        if kind == .tool, toolName == AidenQuestionnaireRecap.toolName, status == .completed {
            questionnaire = try? aidenDecodeOptionalNonNull(
                AidenQuestionnaireRecap.self,
                from: values,
                forKey: .questionnaire
            )
        } else {
            questionnaire = nil
        }
        if kind == .tool, toolName == AidenWebExtractRecap.toolName, status == .completed {
            extraction = try? aidenDecodeOptionalNonNull(
                AidenWebExtractRecap.self,
                from: values,
                forKey: .extraction
            )
        } else {
            extraction = nil
        }
        if kind == .tool, toolName == AidenBrowserRecordingRecap.toolName, status == .completed {
            recording = try? aidenDecodeOptionalNonNull(
                AidenBrowserRecordingRecap.self,
                from: values,
                forKey: .recording
            )
        } else {
            recording = nil
        }
        if kind == .tool, status == .cancelled,
            (try? values.decodeIfPresent(Bool.self, forKey: .stoppedByUser)) == true
        {
            stoppedByUser = true
        } else {
            stoppedByUser = nil
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, order, kind, toolCallId, toolName, label, status, startedAt, updatedAt
        case finishedAt, contentOffset, reasoningStartOffset, reasoningEndOffset
        case durationMs, target, detail, lineChanges, producedFile, questionnaire, extraction, recording
        case stoppedByUser
    }

    var isActive: Bool {
        kind == .thinking ? finishedAt == nil : status?.isActive == true
    }

    /// A settled questionnaire reads as its recap, not as an activity line, so
    /// it leaves activity groups and their tool-call tally.
    var isQuestionnaire: Bool {
        questionnaire != nil
    }
}

struct AidenChronologicalRow: Identifiable, Equatable {
    enum Kind: Equatable {
        case text, reasoning, tool, questionnaire, extraction, recording
        case visual(AidenChatVisual)
        /// Images a step produced (contract revision 44), drawn beneath it.
        case images([AidenMessageAttachment])
        /// A live `generate_image` call's placeholder, beneath its step; the
        /// value is the call's `toolCallId`.
        case imageSlot(String)
    }
    let id: String
    let kind: Kind
    let text: String
    let steps: [AidenAgentStep]
}

enum AidenChronologicalProjection {
    /// `visuals` come only from a committed message: each follows the tool row
    /// whose step drew it, and any whose step is missing trail the reply. The
    /// live stream passes none, since snapshots exist only after commit.
    /// `images` likewise follow the tool row of the step that produced them;
    /// an image whose step is missing gets no row (the attachment strip after
    /// the reply keeps it; see `placedImageIDs`). `imageSlots` are the live
    /// stream's placeholder calls: each gets an `imageSlot` row beneath its
    /// step, split the same way its image will be once the reply commits.
    static func rows(
        text: String,
        reasoning: String,
        timeline: AidenGenerationTimeline?,
        visuals: [AidenChatVisual] = [],
        images: [AidenMessageAttachment] = [],
        imageSlots: [String] = []
    ) -> [AidenChronologicalRow]? {
        guard let timeline, timeline.version == 3,
            timeline.steps.allSatisfy({ $0.contentOffset != nil }),
            timeline.isRendererSafe(contentLength: text.utf16.count, reasoningLength: reasoning.utf16.count)
        else { return nil }
        let textValue = text as NSString
        let reasoningValue = reasoning as NSString
        var reasoningCursor = 0
        var hasSpan = false
        for step in timeline.steps where step.kind == .thinking {
            guard let start = step.reasoningStartOffset else { continue }
            let end = step.reasoningEndOffset ?? (step.finishedAt == nil ? reasoningValue.length : -1)
            guard end >= start, start >= reasoningCursor,
                reasoningValue.substring(with: NSRange(location: reasoningCursor, length: start - reasoningCursor))
                    .trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            else { return nil }
            reasoningCursor = end
            hasSpan = true
        }
        guard reasoning.isEmpty || hasSpan,
            reasoningValue.substring(from: reasoningCursor).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else { return nil }
        let steps = timeline.steps
        let slotCalls = Set(imageSlots)
        let visualToolCalls = Set(visuals.compactMap(\.toolCallId))
            .union(images.compactMap(\.toolCallId))
            .union(slotCalls)
        var placedVisuals = Set<Int>()
        var placedImages = Set<String>()
        var placedSlots = Set<String>()
        var result: [AidenChronologicalRow] = []
        var cursor = 0
        var index = 0
        while index < steps.count {
            let step = steps[index]
            let offset = step.contentOffset ?? cursor
            if offset > cursor {
                let slice = textValue.substring(with: NSRange(location: cursor, length: offset - cursor))
                if !slice.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    result.append(.init(id: "text-\(cursor)", kind: .text, text: slice, steps: []))
                }
            }
            if step.kind == .thinking {
                let start = step.reasoningStartOffset
                let end = step.reasoningEndOffset ?? reasoningValue.length
                let slice = start.map { reasoningValue.substring(with: NSRange(location: $0, length: end - $0)) } ?? ""
                result.append(.init(id: "reasoning-\(step.id)", kind: .reasoning, text: slice, steps: [step]))
                index += 1
            } else if step.isQuestionnaire {
                result.append(.init(id: "questionnaire-\(step.id)", kind: .questionnaire, text: "", steps: [step]))
                index += 1
            } else {
                var group: [AidenAgentStep] = []
                while index < steps.count && steps[index].kind == .tool && !steps[index].isQuestionnaire
                    && steps[index].contentOffset == offset
                {
                    let groupedStep = steps[index]
                    group.append(groupedStep)
                    index += 1
                    // A step that drew a visual or produced an image closes its
                    // group so the visual or image sits directly beneath it.
                    if let toolCallId = groupedStep.toolCallId, visualToolCalls.contains(toolCallId) { break }
                }
                result.append(.init(id: "tool-\(group.first?.id ?? "")", kind: .tool, text: "", steps: group))
                // Values a page read in extract mode, and a browser recording,
                // follow the line that produced them, in timeline order.
                for grouped in group {
                    if grouped.extraction != nil {
                        result.append(
                            .init(id: "extraction-\(grouped.id)", kind: .extraction, text: "", steps: [grouped]))
                    }
                    if grouped.recording != nil {
                        result.append(
                            .init(id: "recording-\(grouped.id)", kind: .recording, text: "", steps: [grouped]))
                    }
                }
                let groupCalls = Set(group.compactMap(\.toolCallId))
                for (visualIndex, visual) in visuals.enumerated()
                where !placedVisuals.contains(visualIndex) && visual.toolCallId.map(groupCalls.contains) == true {
                    placedVisuals.insert(visualIndex)
                    result.append(visualRow(visual, at: visualIndex))
                }
                for call in group.compactMap(\.toolCallId) where slotCalls.contains(call) && !placedSlots.contains(call)
                {
                    placedSlots.insert(call)
                    result.append(.init(id: "image-slot-\(call)", kind: .imageSlot(call), text: "", steps: []))
                }
                let groupImages = images.filter {
                    !placedImages.contains($0.id) && $0.toolCallId.map(groupCalls.contains) == true
                }
                if !groupImages.isEmpty {
                    placedImages.formUnion(groupImages.map(\.id))
                    result.append(
                        .init(id: "images-\(group.first?.id ?? "")", kind: .images(groupImages), text: "", steps: []))
                }
            }
            cursor = offset
        }
        if cursor < textValue.length {
            let slice = textValue.substring(from: cursor)
            if !slice.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                result.append(.init(id: "text-\(cursor)", kind: .text, text: slice, steps: []))
            }
        }
        for (visualIndex, visual) in visuals.enumerated() where !placedVisuals.contains(visualIndex) {
            result.append(visualRow(visual, at: visualIndex))
        }
        return result
    }

    /// Placeholder calls `rows` drew beneath their steps; the rest stay after the reply.
    static func placedImageSlots(in rows: [AidenChronologicalRow]) -> Set<String> {
        Set(
            rows.compactMap { row -> String? in
                if case .imageSlot(let call) = row.kind { return call }
                return nil
            })
    }

    /// Ids of the images `rows` drew beneath their steps; the attachment strip leaves them out.
    static func placedImageIDs(in rows: [AidenChronologicalRow]) -> Set<String> {
        Set(
            rows.flatMap { row -> [String] in
                if case .images(let images) = row.kind { return images.map(\.id) }
                return []
            })
    }

    private static func visualRow(_ visual: AidenChatVisual, at index: Int) -> AidenChronologicalRow {
        .init(id: "visual-\(index)-\(visual.id)", kind: .visual(visual), text: "", steps: [])
    }
}

/// A run of consecutive tool steps the transcript folds into one quiet line.
/// Display only: the rows and the timeline behind them are unchanged.
struct AidenToolStepGroup: Identifiable, Equatable {
    /// The first step's row ID under the run's scope (see `groupedForDisplay`).
    let id: String
    /// The tool rows the group folds, in order. Every step in them is
    /// settled, running or failed; none is waiting on the person.
    let steps: [AidenChronologicalRow]
    let summary: String
    let isRunning: Bool
    let hasFailure: Bool

    /// Fewer steps than this stay as ordinary lines: one line folded into
    /// another line saves nothing.
    static let minimumStepCount = 2

    var stepCount: Int { steps.reduce(0) { $0 + $1.steps.count } }

    var latestStep: AidenAgentStep? { steps.last?.steps.last }

    /// What a running group shows while it stays collapsed.
    var runningLine: String? {
        guard isRunning, let latestStep else { return nil }
        return AidenAgentActivityPresentation.line(for: latestStep)
    }

    var failureCount: Int {
        steps.reduce(0) { total, row in total + row.steps.filter { $0.status == .failed }.count }
    }

    /// One element: the summary, how many failed, and whether it is open.
    func accessibilityLabel(isExpanded: Bool) -> String {
        var parts = [summary]
        if failureCount > 0 { parts.append("\(failureCount) failed") }
        parts.append(isExpanded ? "expanded" : "collapsed")
        return parts.joined(separator: ", ")
    }

    /// Groups that differ are usually told apart by the cheap fields, without
    /// walking the steps. Two equal groups still compare every step.
    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.id == rhs.id && lhs.isRunning == rhs.isRunning && lhs.hasFailure == rhs.hasFailure
            && lhs.summary == rhs.summary && lhs.steps == rhs.steps
    }
}

enum AidenChronologicalBlock: Identifiable, Equatable {
    case row(AidenChronologicalRow)
    case toolGroup(AidenToolStepGroup)

    var id: String {
        switch self {
        case .row(let row): row.id
        case .toolGroup(let group): group.id
        }
    }
}

extension Array where Element == AidenChronologicalRow {
    /// The rows as the transcript draws them: each run of tool steps with no
    /// reply text, thinking, recap or visual between them folds into one group.
    /// A step waiting for approval is never folded, so the person sees what is
    /// asking. One pass over the rows, and nothing in a block depends on a row
    /// after it, so a token landing in the last text row changes no block above.
    ///
    /// The Mac numbers steps from `tool-1` in every run, so `scope` (the run's
    /// generation ID, the same live and settled) keeps one group's ID apart
    /// from another's in the expansion state held above the rows. `active` is
    /// whether the reply is still being written: a step left "running" in a
    /// reply that no longer is doesn't make its group run.
    func groupedForDisplay(scope: String, active: Bool) -> [AidenChronologicalBlock] {
        var blocks: [AidenChronologicalBlock] = []
        blocks.reserveCapacity(count)
        var run: [AidenChronologicalRow] = []
        var runStepCount = 0

        func flush() {
            defer {
                run.removeAll(keepingCapacity: true)
                runStepCount = 0
            }
            guard let first = run.first else { return }
            guard runStepCount >= AidenToolStepGroup.minimumStepCount else {
                blocks.append(contentsOf: run.map(AidenChronologicalBlock.row))
                return
            }
            var running = false
            var failed = false
            var steps: [AidenAgentStep] = []
            steps.reserveCapacity(runStepCount)
            for row in run {
                for step in row.steps {
                    steps.append(step)
                    if active, step.status == .pending || step.status == .running { running = true }
                    if step.status == .failed { failed = true }
                }
            }
            blocks.append(
                .toolGroup(
                    AidenToolStepGroup(
                        id: scope.isEmpty ? first.id : "\(scope)/\(first.id)",
                        steps: run,
                        summary: AidenAgentActivityPresentation.summary(
                            toolSteps: steps, running: running, separatesStopped: true),
                        isRunning: running,
                        hasFailure: failed
                    )))
        }

        func toolRow(_ steps: ArraySlice<AidenAgentStep>) -> AidenChronologicalRow {
            AidenChronologicalRow(
                id: "tool-\(steps[steps.startIndex].id)", kind: .tool, text: "", steps: [AidenAgentStep](steps))
        }

        for row in self {
            guard row.kind == .tool else {
                flush()
                blocks.append(.row(row))
                continue
            }
            if row.steps.allSatisfy(Self.canFold) {
                run.append(row)
                runStepCount += row.steps.count
                continue
            }
            // A step waiting for approval splits its row: the steps either side
            // fold, and the waiting one stands alone.
            var start = row.steps.startIndex
            for index in row.steps.indices where !Self.canFold(row.steps[index]) {
                if start < index {
                    run.append(toolRow(row.steps[start..<index]))
                    runStepCount += index - start
                }
                flush()
                blocks.append(.row(row.steps.count == 1 ? row : toolRow(row.steps[index...index])))
                start = index + 1
            }
            if start < row.steps.endIndex {
                run.append(toolRow(row.steps[start...]))
                runStepCount += row.steps.endIndex - start
            }
        }
        flush()
        return blocks
    }

    /// A step that is waiting on the person stays visible. A question never
    /// reaches `awaitingApproval`: it stays running until it is answered, and
    /// its recap (which makes it a recap row) only exists once it completes.
    private static func canFold(_ step: AidenAgentStep) -> Bool {
        guard step.kind == .tool, step.status != .awaitingApproval else { return false }
        return !(step.toolName == AidenQuestionnaireRecap.toolName && step.status?.isActive == true)
    }
}

struct AidenGenerationTimeline: Codable, Equatable, Sendable {
    let version: Int
    let generationId: String
    let status: AidenGenerationTimelineStatus
    let startedAt: Double
    let finishedAt: Double?
    let steps: [AidenAgentStep]
    let cancellationOrigin: AidenGenerationCancellationOrigin?
    let claimCheck: AidenGenerationClaimCheck?

    init(
        version: Int,
        generationId: String,
        status: AidenGenerationTimelineStatus,
        startedAt: Double,
        finishedAt: Double?,
        steps: [AidenAgentStep],
        cancellationOrigin: AidenGenerationCancellationOrigin? = nil,
        claimCheck: AidenGenerationClaimCheck? = nil
    ) {
        self.version = version
        self.generationId = generationId
        self.status = status
        self.startedAt = startedAt
        self.finishedAt = finishedAt
        self.steps = steps
        self.cancellationOrigin = cancellationOrigin
        self.claimCheck = claimCheck
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        version = try values.decode(Int.self, forKey: .version)
        generationId = try values.decode(String.self, forKey: .generationId)
        status = try values.decode(AidenGenerationTimelineStatus.self, forKey: .status)
        startedAt = try values.decode(Double.self, forKey: .startedAt)
        finishedAt = try aidenDecodeOptionalNonNull(Double.self, from: values, forKey: .finishedAt)
        steps = try values.decode([AidenAgentStep].self, forKey: .steps)
        cancellationOrigin = try aidenDecodeOptionalNonNull(
            AidenGenerationCancellationOrigin.self,
            from: values,
            forKey: .cancellationOrigin
        )
        claimCheck = try aidenDecodeOptionalNonNull(
            AidenGenerationClaimCheck.self,
            from: values,
            forKey: .claimCheck
        )
    }

    private enum CodingKeys: String, CodingKey {
        case version, generationId, status, startedAt, finishedAt, steps
        case cancellationOrigin, claimCheck
    }

    /// Display-only: a tool call the person ended with Stop. The Mac marks
    /// exactly the calls it cancelled because of Stop with `stoppedByUser`
    /// (revision 62), so the call stopping is what they asked for, not a
    /// problem to review. A call cancelled for any other reason (an earlier
    /// agent detach, app shutdown, chat deletion, a scheduled task's cancel)
    /// carries no mark and keeps the cancelled treatment, even in a run the
    /// person later stopped, and so does a call the claim check names.
    /// `isIssue` and the claim-check validation below still count every
    /// cancelled call. Matches desktop's `isStoppedByUser`.
    func isStoppedByUser(_ step: AidenAgentStep) -> Bool {
        step.kind == .tool
            && step.status == .cancelled
            && step.stoppedByUser == true
            && claimCheck?.stepIds.contains(step.id) != true
    }

    /// The steps `isStoppedByUser` matches, for rows drawn away from the timeline.
    var userStoppedStepIDs: Set<String> {
        Set(steps.filter(isStoppedByUser).map(\.id))
    }

    /// Issues the activity header counts; calls the person stopped are not issues.
    var issueCount: Int {
        steps.filter { $0.kind == .tool && $0.status?.isIssue == true && !isStoppedByUser($0) }.count
    }

    var isRendererSafe: Bool {
        isRendererSafe(contentLength: nil)
    }

    func isRendererSafe(contentLength: Int?, reasoningLength: Int? = nil) -> Bool {
        guard [1, 2, 3].contains(version),
            !generationId.isEmpty,
            generationId.unicodeScalars.count <= 128,
            Self.isSafeIdentifier(generationId),
            steps.count <= 200,
            startedAt.isFinite,
            startedAt >= 0,
            finishedAt.map({ $0.isFinite && $0 >= 0 }) ?? true,
            cancellationOrigin == nil || status == .cancelled
        else { return false }

        var previousContentOffset = 0
        var previousReasoningEndOffset = 0
        for (index, step) in steps.enumerated() {
            guard step.order == index,
                (0...199).contains(step.order),
                step.startedAt.isFinite,
                step.updatedAt.isFinite,
                step.startedAt >= 0,
                step.updatedAt >= 0,
                step.finishedAt.map({ $0.isFinite && $0 >= 0 }) ?? true,
                step.contentOffset.map({
                    $0 >= 0 && $0 <= AidenRemoteProtocol.maxSafeInteger
                }) ?? true,
                step.durationMs.map({ $0.isFinite && $0 >= 0 }) ?? true,
                step.label.map({ !$0.isEmpty && $0.unicodeScalars.count <= 120 }) ?? true,
                step.toolName.map({ !$0.isEmpty && $0.unicodeScalars.count <= 80 }) ?? true,
                step.detail.map({ value in
                    !value.isEmpty
                        && value.unicodeScalars.count <= 120
                        && value.unicodeScalars.allSatisfy { $0.value >= 32 && $0.value != 127 }
                }) ?? true,
                step.target.map({ value in
                    let normalized = value.replacingOccurrences(of: "\\", with: "/")
                    let hasDrivePrefix =
                        normalized.count >= 3
                        && normalized[normalized.index(after: normalized.startIndex)] == ":"
                        && normalized.first?.isLetter == true
                        && normalized[normalized.index(normalized.startIndex, offsetBy: 2)] == "/"
                    return !value.isEmpty && value.unicodeScalars.count <= 240
                        && !normalized.hasPrefix("/") && !normalized.hasPrefix("~")
                        && !hasDrivePrefix && !normalized.split(separator: "/").contains("..")
                }) ?? true,
                step.producedFile.map({ file in
                    step.kind == .tool && step.status == .completed && file.isValid(toolName: step.toolName)
                }) ?? true,
                step.lineChanges.map({ changes in
                    version == 3
                        && step.kind == .tool
                        && (step.toolName == "write_file" || step.toolName == "edit_file")
                        && step.status == .completed
                        && (0...100_000_000).contains(changes.additions)
                        && (0...100_000_000).contains(changes.deletions)
                }) ?? true,
                // Revision 62 marks stopped calls only in version 3
                // timelines; an older timeline carrying the mark is
                // invalid, as on desktop.
                step.stoppedByUser == nil || version == 3
            else {
                return false
            }

            if version == 3 {
                guard let contentOffset = step.contentOffset,
                    contentOffset >= previousContentOffset,
                    contentLength.map({ contentOffset <= $0 }) ?? true
                else {
                    return false
                }
                previousContentOffset = contentOffset
                if step.kind == .thinking {
                    if let start = step.reasoningStartOffset {
                        guard start >= previousReasoningEndOffset,
                            start <= AidenRemoteProtocol.maxSafeInteger,
                            reasoningLength.map({ start <= $0 }) ?? true
                        else { return false }
                        if let end = step.reasoningEndOffset {
                            guard end >= start,
                                end <= AidenRemoteProtocol.maxSafeInteger,
                                reasoningLength.map({ end <= $0 }) ?? true
                            else { return false }
                            previousReasoningEndOffset = end
                        } else if step.finishedAt != nil {
                            return false
                        }
                    } else if step.reasoningEndOffset != nil {
                        return false
                    }
                }
            } else if step.reasoningStartOffset != nil || step.reasoningEndOffset != nil {
                return false
            }

            switch step.kind {
            case .tool:
                guard Self.matches(step.id, pattern: #"^tool-[1-9][0-9]*$"#),
                    step.id.unicodeScalars.count <= 128,
                    let toolCallId = step.toolCallId,
                    toolCallId.unicodeScalars.count <= 128,
                    Self.matches(toolCallId, pattern: #"^call-[1-9][0-9]*$"#),
                    step.toolName != nil,
                    step.label != nil,
                    step.status != nil
                else {
                    return false
                }
            case .thinking:
                guard version != 1,
                    step.id.unicodeScalars.count <= 128,
                    Self.matches(step.id, pattern: #"^think-[1-9][0-9]*$"#)
                else {
                    return false
                }
            }
        }

        if let claimCheck {
            let issueStepIDs = Set(
                steps.compactMap { step -> String? in
                    guard step.kind == .tool, step.status?.isIssue == true else { return nil }
                    return step.id
                })
            guard status != .running,
                (1...20).contains(claimCheck.stepIds.count),
                Set(claimCheck.stepIds).count == claimCheck.stepIds.count,
                claimCheck.stepIds.allSatisfy(issueStepIDs.contains)
            else {
                return false
            }
        }
        return true
    }

    private static func isSafeIdentifier(_ value: String) -> Bool {
        value.unicodeScalars.allSatisfy { scalar in
            switch scalar.value {
            case 48...57, 65...90, 97...122, 45, 46, 58, 95:
                return true
            default:
                return false
            }
        }
    }

    private static func matches(_ value: String, pattern: String) -> Bool {
        value.range(of: pattern, options: .regularExpression) != nil
    }
}

enum AidenAgentActivityPresentation {
    static let renderArtifactToolName = "render_artifact"

    private static let verbs: [String: (active: String, complete: String)] = [
        "read_file": ("Reading", "Read"),
        "list_dir": ("Listing", "Listed"),
        "glob": ("Searching files", "Searched files"),
        "grep": ("Grepping", "Grepped"),
        "write_file": ("Writing", "Wrote"),
        "edit_file": ("Editing", "Edited"),
        "run_command": ("Running", "Ran"),
        "web_search": ("Searching the web", "Searched the web"),
        "schedule_task": ("Scheduling", "Scheduled"),
        "edit_automation": ("Editing automation", "Edited automation"),
        "computer_use": ("Using Computer Use", "Used Computer Use"),
        "browser": ("Loading browser tools", "Loaded browser tools"),
        "browser_status": ("Checking browser", "Checked browser"),
        "browser_open": ("Opening browser", "Opened browser"),
        "browser_navigate": ("Navigating browser", "Navigated browser"),
        "browser_resize": ("Resizing browser", "Resized browser"),
        "browser_set_appearance": ("Setting browser appearance", "Set browser appearance"),
        "browser_snapshot": ("Inspecting browser", "Inspected browser"),
        "browser_click": ("Clicking in browser", "Clicked in browser"),
        "browser_type": ("Typing in browser", "Typed in browser"),
        "browser_press": ("Pressing browser keys", "Pressed browser keys"),
        "browser_scroll": ("Scrolling browser", "Scrolled browser"),
        "browser_evaluate": ("Evaluating page", "Evaluated page"),
        "browser_wait_for": ("Waiting for page", "Waited for page"),
        "browser_recording_start": ("Starting browser recording", "Started browser recording"),
        "browser_recording_stop": ("Stopping browser recording", "Stopped browser recording"),
        "device_list": ("Listing simulators", "Listed simulators"),
        "device_open": ("Opening simulator", "Opened simulator"),
        "device_screenshot": ("Taking simulator screenshot", "Took simulator screenshot"),
        "device_close": ("Closing simulator", "Closed simulator"),
        "vcc_recall": ("Recalling chat history", "Recalled chat history"),
        "compact_context": ("Compacting context", "Compacted context"),
        "generate_image": ("Generating image", "Generated image"),
        // Activity an ACP agent (for example, Google Antigravity) ran itself.
        "delete_file": ("Deleting", "Deleted"),
        "move_file": ("Moving", "Moved"),
        "web_fetch": ("Fetching web page", "Fetched web page"),
        "agent_subagents": ("Running subagents", "Ran subagents"),
        "agent_tool": ("Using an agent tool", "Used an agent tool"),
        "agent_context_rebuilt": ("Starting a fresh agent session", "Started a fresh agent session"),
    ]

    /// Exactly one compaction: its line carries every metric. Repeated compactions
    /// keep the step list so each run's metrics stay reachable.
    static func isCompactContextOnly(_ steps: [AidenAgentStep]) -> Bool {
        guard steps.count == 1, let only = steps.first else { return false }
        return only.kind == .tool && only.toolName == "compact_context"
    }

    static func duration(_ milliseconds: Double?) -> String {
        guard let milliseconds, milliseconds >= 2_000 else { return "briefly" }
        let seconds = Int((milliseconds / 1_000).rounded())
        guard seconds >= 60 else { return "for \(seconds)s" }
        let minutes = seconds / 60
        let remainder = seconds % 60
        return remainder == 0 ? "for \(minutes)m" : "for \(minutes)m \(remainder)s"
    }

    static func hasActiveThinkingStep(_ timeline: AidenGenerationTimeline?) -> Bool {
        guard let timeline, timeline.status == .running else { return false }
        for step in timeline.steps.reversed() {
            if step.kind == .tool { return false }
            return step.finishedAt == nil
        }
        return false
    }

    static func hasActiveToolStep(
        _ timeline: AidenGenerationTimeline?,
        named toolName: String
    ) -> Bool {
        guard let timeline, timeline.status == .running else { return false }
        return timeline.steps.contains { step in
            step.kind == .tool && step.toolName == toolName && step.status?.isActive == true
        }
    }

    static func reasoningLabel(_ timeline: AidenGenerationTimeline?, active: Bool) -> String {
        if active { return "Thinking" }
        let durationMs =
            timeline?.steps.reduce(0.0) { total, step in
                step.kind == .thinking ? total + (step.durationMs ?? 0) : total
            } ?? 0
        return "Thought \(duration(durationMs > 0 ? durationMs : nil))"
    }

    /// The line a collapsed, still-thinking reasoning row shows: the latest
    /// sentence or line the model has finished, with Markdown markers removed.
    /// Unfinished text is left out, so the row changes once per finished
    /// thought instead of per token. Matches Aiden Agent's `latestReasoningLine`.
    static func latestReasoningLine(_ text: String) -> String {
        let scalars = Array(text.unicodeScalars)
        var end = lastReasoningUnitEnd(scalars, before: scalars.count)
        while end >= 0 {
            let start = lastReasoningUnitEnd(scalars, before: end) + 1
            var unit = String.UnicodeScalarView()
            unit.append(contentsOf: scalars[start..<end])
            let line = cleanReasoningLine(String(unit))
            if !line.isEmpty { return line }
            end = start - 1
        }
        return ""
    }

    private static let reasoningSentenceEnds: Set<Unicode.Scalar> = [".", "!", "?", "…"]
    private static let reasoningClosers: Set<Unicode.Scalar> = ["\"", "'", ")", "]", "”", "’"]

    /// The index of the whitespace that ends the last finished unit before
    /// `before`, or -1. A unit ends at a line break, or at sentence punctuation
    /// (and any closing quotes) that whitespace already follows.
    private static func lastReasoningUnitEnd(_ scalars: [Unicode.Scalar], before: Int) -> Int {
        var index = before - 1
        while index >= 0 {
            let scalar = scalars[index]
            if scalar == "\n" { return index }
            if scalar.properties.isWhitespace {
                var mark = index - 1
                while mark >= 0, reasoningClosers.contains(scalars[mark]) { mark -= 1 }
                if mark >= 0, reasoningSentenceEnds.contains(scalars[mark]) { return index }
            }
            index -= 1
        }
        return -1
    }

    private static func cleanReasoningLine(_ line: String) -> String {
        line
            .replacingOccurrences(
                of: #"^\s*(?:#{1,6}\s+|>\s*|[-*+]\s+|[0-9]+[.)]\s+)"#, with: "", options: .regularExpression
            )
            .replacingOccurrences(of: #"\*\*|__|`"#, with: "", options: .regularExpression)
            .replacingOccurrences(of: #"\s+"#, with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static func visualizingLabel(_ timeline: AidenGenerationTimeline?) -> String? {
        hasActiveToolStep(timeline, named: renderArtifactToolName) ? "Visualizing" : nil
    }

    static func activitySteps(
        _ timeline: AidenGenerationTimeline,
        reasoningVisible: Bool
    ) -> [AidenAgentStep] {
        timeline.steps.filter { step in
            !step.isQuestionnaire && (!reasoningVisible || step.kind == .tool)
        }
    }

    /// Settled questionnaires, in timeline order, for transcripts that show
    /// their recap after the activity feed instead of in chronological rows.
    static func questionnaireSteps(_ timeline: AidenGenerationTimeline?) -> [AidenAgentStep] {
        timeline?.steps.filter(\.isQuestionnaire) ?? []
    }

    /// Pages read in extract mode, in timeline order, for transcripts that
    /// show their values after the activity feed. Unlike a questionnaire, the
    /// step also stays an activity line.
    static func extractionSteps(_ timeline: AidenGenerationTimeline?) -> [AidenAgentStep] {
        timeline?.steps.filter { $0.extraction != nil } ?? []
    }

    /// Browser recordings, in timeline order, for transcripts that show their
    /// cards after the activity feed. The stop step also stays an activity line.
    static func recordingSteps(_ timeline: AidenGenerationTimeline?) -> [AidenAgentStep] {
        timeline?.steps.filter { $0.recording != nil } ?? []
    }

    /// Whether a fallback transcript lists the stream's live tool rows. Once
    /// the timeline has a tool step, the activity feed or a recap card already
    /// shows each call, so the live rows would only repeat them.
    static func showsLiveToolRows(
        _ tools: [AidenLiveTool],
        timeline: AidenGenerationTimeline?,
        reasoningVisible: Bool
    ) -> Bool {
        guard !tools.isEmpty else { return false }
        guard let timeline else { return true }
        return activitySteps(timeline, reasoningVisible: reasoningVisible).isEmpty
            && questionnaireSteps(timeline).isEmpty
    }

    /// How an activity row is tinted. A call the person stopped reads as
    /// ordinary secondary text, like desktop's neutral tone.
    enum Tone: Equatable {
        case normal
        case warning
        case danger
    }

    static func tone(for step: AidenAgentStep, stoppedByUser: Bool = false) -> Tone {
        switch step.status {
        case .failed: return .danger
        case .cancelled: return stoppedByUser ? .normal : .warning
        case .blocked, .awaitingApproval: return .warning
        default: return .normal
        }
    }

    static func line(for step: AidenAgentStep, stoppedByUser: Bool = false) -> String {
        if step.kind == .thinking {
            return step.isActive ? "Thinking" : "Thought \(duration(step.durationMs))"
        }
        let label = step.label ?? "Tool"
        // Matches desktop: a pending call is still being prepared (its
        // arguments may be streaming), so name the tool instead of claiming work.
        if step.status == .pending { return "Preparing \(label)" }
        let pair = verbs[step.toolName ?? ""]
        let verb: String
        switch step.status {
        case .pending, .running:
            verb = pair?.active ?? label
        case .completed:
            verb = pair?.complete ?? label
        case .awaitingApproval:
            verb = "\(label) needs approval"
        case .failed:
            verb = "\(label) failed"
        case .blocked:
            verb = "\(label) denied"
        case .cancelled:
            verb = stoppedByUser ? "\(label) stopped" : "\(label) cancelled"
        case nil:
            verb = label
        }
        let object: String?
        if step.toolName == "grep", let detail = step.detail, let target = step.target {
            object = "\(detail) in \(target)"
        } else {
            object = step.detail ?? step.target
        }
        return object.map { "\(verb) \($0)" } ?? verb
    }

    static func summary(_ timeline: AidenGenerationTimeline) -> String {
        let toolSteps = timeline.steps.filter { $0.kind == .tool && !$0.isQuestionnaire }
        guard !toolSteps.isEmpty else {
            return timeline.status == .running
                ? "Thinking" : "Thought \(duration(timeline.steps.compactMap(\.durationMs).reduce(0, +)))"
        }
        return summary(toolSteps: toolSteps, running: timeline.status == .running)
    }

    /// The same sentence for any run of tool steps: a whole timeline, or one
    /// group of consecutive steps in the transcript.
    /// The whole-timeline sentence matches desktop, where a stopped call may
    /// have run partway and so still counts. A group in the transcript sets
    /// `separatesStopped` and says "stopped" instead of claiming it ran.
    static func summary(toolSteps: [AidenAgentStep], running: Bool, separatesStopped: Bool = false) -> String {
        // Matches desktop: a denied or blocked call never ran, so it is
        // counted as skipped. A call still waiting for approval is not counted yet.
        let skipped = toolSteps.filter { $0.status == .blocked }
        let stopped = separatesStopped ? toolSteps.filter { $0.status == .cancelled } : []
        let tools = toolSteps.filter {
            $0.status != .blocked && $0.status != .awaitingApproval && !(separatesStopped && $0.status == .cancelled)
        }
        let files = tools.filter { $0.toolName == "read_file" }.count
        let searches = tools.filter { $0.toolName == "grep" || $0.toolName == "glob" }.count
        let directories = tools.filter { $0.toolName == "list_dir" }.count
        let commands = tools.filter { $0.toolName == "run_command" }.count
        let changes = tools.filter { $0.toolName == "write_file" || $0.toolName == "edit_file" }.count
        let web = tools.filter { $0.toolName == "web_search" }.count
        let pages = tools.filter { $0.toolName == "web_fetch" }.count
        let mac = tools.filter { $0.toolName == "computer_use" }.count
        let compactions = tools.filter { $0.toolName == "compact_context" }.count
        let tallied = Set([
            "read_file", "grep", "glob", "list_dir", "run_command", "write_file", "edit_file",
            "web_search", "web_fetch", "computer_use", "compact_context",
        ])
        let other = tools.filter { step in
            guard let toolName = step.toolName else { return true }
            return !tallied.contains(toolName)
        }.count
        var clauses: [String] = []
        let explored = [
            files > 0 ? "\(files) file\(files == 1 ? "" : "s")" : nil,
            searches > 0 ? "\(searches) search\(searches == 1 ? "" : "es")" : nil,
            directories > 0 ? "\(directories) director\(directories == 1 ? "y" : "ies")" : nil,
        ].compactMap { $0 }
        if !explored.isEmpty {
            clauses.append("\(running ? "Exploring" : "Explored") \(explored.joined(separator: ", "))")
        }
        if changes > 0 { clauses.append("\(running ? "editing" : "edited") \(changes) file\(changes == 1 ? "" : "s")") }
        if commands > 0 {
            clauses.append("\(running ? "running" : "ran") \(commands) command\(commands == 1 ? "" : "s")")
        }
        if web > 0 { clauses.append("\(web) web search\(web == 1 ? "" : "es")") }
        if pages > 0 { clauses.append("\(pages) web page\(pages == 1 ? "" : "s")") }
        if mac > 0 { clauses.append("\(mac) Computer Use action\(mac == 1 ? "" : "s")") }
        if compactions > 0 { clauses.append(running ? "compacting context" : "compacted context") }
        if other > 0 { clauses.append("\(other) tool call\(other == 1 ? "" : "s")") }
        func clause(_ verb: String, _ steps: [AidenAgentStep]) -> String {
            let noun =
                steps.allSatisfy { $0.toolName == "run_command" }
                ? "command"
                : steps.allSatisfy { $0.toolName == "write_file" || $0.toolName == "edit_file" }
                    ? "file change" : "action"
            return "\(verb) \(steps.count) \(noun)\(steps.count == 1 ? "" : "s")"
        }
        if !skipped.isEmpty { clauses.append(clause("skipped", skipped)) }
        if !stopped.isEmpty { clauses.append(clause("stopped", stopped)) }
        if clauses.isEmpty { return running ? "Waiting for approval" : "No activity" }
        let sentence = clauses.joined(separator: ", ")
        guard explored.isEmpty, let first = sentence.first else { return sentence }
        return first.uppercased() + sentence.dropFirst()
    }
}

enum AidenMessageOutcomeStatus: String, Codable, Sendable {
    case failed
    case cancelled
}

struct AidenMessageOutcome: Codable, Equatable, Sendable {
    let status: AidenMessageOutcomeStatus
    let category: String?
    let attempts: Int?
    let retryExhausted: Bool?

    init(
        status: AidenMessageOutcomeStatus,
        category: String?,
        attempts: Int?,
        retryExhausted: Bool?
    ) {
        self.status = status
        self.category = category
        self.attempts = attempts
        self.retryExhausted = retryExhausted
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        status = try values.decode(AidenMessageOutcomeStatus.self, forKey: .status)
        category = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .category)
        attempts = try aidenDecodeOptionalNonNull(Int.self, from: values, forKey: .attempts)
        retryExhausted = try aidenDecodeOptionalNonNull(
            Bool.self,
            from: values,
            forKey: .retryExhausted
        )
        guard isWireSafe else {
            throw DecodingError.dataCorruptedError(
                forKey: .category,
                in: values,
                debugDescription: "Message outcome contains an unknown category or invalid attempts count."
            )
        }
    }

    var isWireSafe: Bool {
        (category.map(Self.categories.contains) ?? true)
            && (attempts.map({ (0...16).contains($0) }) ?? true)
    }

    private static let categories: Set<String> = [
        "network", "timeout", "service_unavailable", "rate_limit", "authentication", "quota",
        "invalid_request", "context_window", "output_limit", "interrupted", "context_management",
        "unknown",
    ]

    private enum CodingKeys: String, CodingKey {
        case status, category, attempts, retryExhausted
    }
}

enum AidenAttachmentKind: String, Codable, Sendable {
    case image
    case text
}

struct AidenMessageAttachment: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let mimeType: String
    let kind: AidenAttachmentKind
    let size: Int
    /// Contract revision 44: on an assistant image, the timeline tool step that
    /// produced it, so the image sits at that step. A malformed value is dropped.
    let toolCallId: String?

    init(id: String, name: String, mimeType: String, kind: AidenAttachmentKind, size: Int, toolCallId: String? = nil) {
        self.id = id
        self.name = name
        self.mimeType = mimeType
        self.kind = kind
        self.size = size
        self.toolCallId = toolCallId.flatMap(Self.validToolCallId)
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        name = try values.decode(String.self, forKey: .name)
        mimeType = try values.decode(String.self, forKey: .mimeType)
        kind = try values.decode(AidenAttachmentKind.self, forKey: .kind)
        size = try values.decode(Int.self, forKey: .size)
        toolCallId = (try? values.decodeIfPresent(String.self, forKey: .toolCallId)).flatMap { $0 }.flatMap(
            Self.validToolCallId)
        guard isWireSafe else {
            throw DecodingError.dataCorruptedError(
                forKey: .id,
                in: values,
                debugDescription: "Message attachment contains an unsafe identity, name, MIME type, or size."
            )
        }
    }

    /// The timeline's public `call-N` ids only.
    private static func validToolCallId(_ value: String) -> String? {
        value.range(of: #"^call-[1-9][0-9]{0,15}$"#, options: .regularExpression) == nil ? nil : value
    }

    var isWireSafe: Bool {
        !id.isEmpty
            && id.unicodeScalars.count <= 256
            && id.unicodeScalars.allSatisfy { scalar in
                switch scalar.value {
                case 48...57, 65...90, 97...122, 45, 46, 58, 95:
                    return true
                default:
                    return false
                }
            }
            && !name.isEmpty
            && name.unicodeScalars.count <= 255
            && name.unicodeScalars.allSatisfy { scalar in
                scalar.value > 0x1f && scalar.value != 0x7f && scalar != "/" && scalar != "\\"
            }
            && !mimeType.isEmpty
            && mimeType.unicodeScalars.count <= 120
            && size >= 0
            && size <= AidenRemoteProtocol.maxSafeInteger
    }

    private enum CodingKeys: String, CodingKey {
        case id, name, mimeType, kind, size, toolCallId
    }
}

struct AidenAttachmentContent: Equatable, Sendable {
    let data: Data
    let mimeType: String
}

enum AidenAttachmentImageValidation {
    static let maximumBytes = 8 * 1_048_576
    static let maximumDimension = 16_384
    static let maximumPixels = 40_000_000

    static func validatedData(
        _ data: Data,
        mimeType: String,
        declaredSize: Int? = nil
    ) -> Data? {
        guard !data.isEmpty,
            data.count <= maximumBytes,
            declaredSize.map({ $0 == data.count }) ?? true,
            hasMatchingSignature(data, mimeType: mimeType),
            let source = CGImageSourceCreateWithData(data as CFData, nil),
            CGImageSourceGetCount(source) == 1,
            CGImageSourceGetStatus(source) == .statusComplete,
            CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete,
            let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
            let width = properties[kCGImagePropertyPixelWidth] as? Int,
            let height = properties[kCGImagePropertyPixelHeight] as? Int,
            width > 0,
            height > 0,
            width <= maximumDimension,
            height <= maximumDimension,
            width <= maximumPixels / height,
            CGImageSourceCreateThumbnailAtIndex(
                source, 0,
                [
                    kCGImageSourceCreateThumbnailFromImageAlways: true,
                    kCGImageSourceCreateThumbnailWithTransform: true,
                    kCGImageSourceThumbnailMaxPixelSize: 2,
                    kCGImageSourceShouldCacheImmediately: true,
                ] as CFDictionary) != nil
        else { return nil }
        return data
    }

    private static func hasMatchingSignature(_ data: Data, mimeType: String) -> Bool {
        let header = [UInt8](data.prefix(8))
        switch mimeType.lowercased() {
        case "image/png":
            return header == [137, 80, 78, 71, 13, 10, 26, 10]
                && [UInt8](data.suffix(12)) == [0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130]
        case "image/jpeg":
            let trailer = [UInt8](data.suffix(2))
            return header.count >= 3
                && header[0] == 0xff
                && header[1] == 0xd8
                && header[2] == 0xff
                && trailer == [0xff, 0xd9]
        default:
            return false
        }
    }
}

struct AidenAttachmentReference: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let mimeType: String
    let kind: AidenAttachmentKind
    let size: Int
    let expiresAt: Date

    func isValid(now: Date = Date()) -> Bool {
        guard
            id.range(
                of: #"^att_[A-Za-z0-9_-]{43}$"#,
                options: .regularExpression
            ) != nil,
            expiresAt > now,
            size >= 0,
            size <= 8 * 1_048_576,
            !name.isEmpty,
            name.unicodeScalars.count <= 255,
            name.unicodeScalars.allSatisfy({ scalar in
                scalar.value > 0x1f && scalar.value != 0x7f && scalar != "/" && scalar != "\\"
            }),
            !mimeType.isEmpty,
            mimeType.unicodeScalars.count <= 120
        else { return false }

        switch kind {
        case .image:
            return mimeType == "image/jpeg" || mimeType == "image/png"
        case .text:
            return size <= 400_000 && Self.allowedTextMimeTypes.contains(mimeType)
        }
    }

    private static let allowedTextMimeTypes: Set<String> = [
        "text/plain", "text/markdown", "text/csv", "application/json", "application/xml",
        "application/yaml", "application/x-yaml", "application/javascript", "application/typescript",
    ]
}

enum AidenAttachmentUpload: Encodable, Equatable, Sendable {
    case image(name: String, mimeType: String, data: Data)
    case text(name: String, mimeType: String, text: String)

    private enum CodingKeys: String, CodingKey {
        case name, mimeType, kind, data, text
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .image(let name, let mimeType, let data):
            try container.encode(name, forKey: .name)
            try container.encode(mimeType, forKey: .mimeType)
            try container.encode(AidenAttachmentKind.image.rawValue, forKey: .kind)
            try container.encode(data.base64EncodedString(), forKey: .data)
        case .text(let name, let mimeType, let text):
            try container.encode(name, forKey: .name)
            try container.encode(mimeType, forKey: .mimeType)
            try container.encode(AidenAttachmentKind.text.rawValue, forKey: .kind)
            try container.encode(text, forKey: .text)
        }
    }
}

/// Where a fork cuts the source transcript (contract revision 21). `after`
/// keeps the chosen settled reply; `before` keeps everything strictly before
/// the chosen prompt so it can be edited and resent in the fork.
enum AidenChatForkPosition: String, Codable, Equatable, Sendable {
    case after
    case before
}

enum AidenChatForkSummaryState: String, Codable, Equatable, Sendable {
    case pending
    case ready
    case failed
}

/// "Fork with summary": what happened in the source chat after the cut,
/// summarized for the fork's model context. Decoding is exact-shape and
/// throws on any violation so the lineage can drop a damaged summary alone.
/// File paths the summary touched stay on the Mac, and `error` is a short
/// phrase in Aiden's own words rather than a provider error.
struct AidenChatForkSummary: Codable, Equatable, Sendable {
    static let maximumFocusLength = 1_000
    static let maximumTextLength = 32_000
    static let maximumErrorLength = 1_000

    let state: AidenChatForkSummaryState
    let afterMessageId: String
    /// The user's own "Focus the summary on…" text, kept so Retry asks the
    /// same thing.
    let focus: String?
    let text: String?
    let error: String?

    init(
        state: AidenChatForkSummaryState,
        afterMessageId: String,
        focus: String? = nil,
        text: String? = nil,
        error: String? = nil
    ) {
        self.state = state
        self.afterMessageId = afterMessageId
        self.focus = focus
        self.text = text
        self.error = error
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let allKeys = try decoder.container(keyedBy: AidenDynamicCodingKey.self).allKeys
        guard allKeys.allSatisfy({ CodingKeys(stringValue: $0.stringValue) != nil }) else {
            throw DecodingError.dataCorruptedError(
                forKey: .state,
                in: values,
                debugDescription: "Fork summaries carry no additional properties."
            )
        }
        state = try values.decode(AidenChatForkSummaryState.self, forKey: .state)
        afterMessageId = try values.decode(String.self, forKey: .afterMessageId)
        focus = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .focus)
        text = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .text)
        error = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .error)

        let afterIdScalars = afterMessageId.unicodeScalars
        guard !afterIdScalars.isEmpty,
            afterIdScalars.count <= 160,
            afterIdScalars.allSatisfy(Self.isSummaryIdentifierScalar),
            Self.isBounded(focus, maximum: Self.maximumFocusLength),
            Self.isBounded(text, maximum: Self.maximumTextLength),
            Self.isBounded(error, maximum: Self.maximumErrorLength)
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .afterMessageId,
                in: values,
                debugDescription: "Fork summary fields are out of bounds."
            )
        }
    }

    private static func isBounded(_ value: String?, maximum: Int) -> Bool {
        guard let value else { return true }
        return !value.isEmpty && value.unicodeScalars.count <= maximum
    }

    private static func isSummaryIdentifierScalar(_ scalar: UnicodeScalar) -> Bool {
        switch scalar.value {
        case 45, 48...57, 65...90, 95, 97...122:
            return true
        default:
            return false
        }
    }

    private enum CodingKeys: String, CodingKey {
        case state, afterMessageId, focus, text, error
    }
}

/// Provenance recorded on a chat created by Fork. The source chat may since
/// have been deleted. Chat rows carry it without the summary.
struct AidenChatForkLineage: Codable, Equatable, Sendable {
    let chatId: String
    let messageId: String
    let position: AidenChatForkPosition
    let at: Date
    let summary: AidenChatForkSummary?

    init(
        chatId: String,
        messageId: String,
        position: AidenChatForkPosition,
        at: Date,
        summary: AidenChatForkSummary? = nil
    ) {
        self.chatId = chatId
        self.messageId = messageId
        self.position = position
        self.at = at
        self.summary = summary
    }

    /// The row projection: rows never carry the summary.
    var withoutSummary: Self {
        Self(chatId: chatId, messageId: messageId, position: position, at: at)
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        chatId = try values.decode(String.self, forKey: .chatId)
        messageId = try values.decode(String.self, forKey: .messageId)
        position = try values.decode(AidenChatForkPosition.self, forKey: .position)
        // Wire payloads use strict RFC 3339 strings; the local cache encodes
        // through its ISO 8601 strategy, which is also a strict RFC 3339 string.
        at = try values.decode(AidenRemoteTimestamp.self, forKey: .at).date
        // A damaged summary is dropped on its own: the fork stays a plain fork.
        summary = try? values.decodeIfPresent(AidenChatForkSummary.self, forKey: .summary)
        guard Self.isLineageIdentifier(chatId), Self.isLineageIdentifier(messageId) else {
            throw DecodingError.dataCorruptedError(
                forKey: .chatId,
                in: values,
                debugDescription: "Fork lineage identifiers must be bounded opaque identifiers."
            )
        }
    }

    private static func isLineageIdentifier(_ value: String) -> Bool {
        let scalars = value.unicodeScalars
        return !scalars.isEmpty
            && scalars.count <= AidenRemoteProtocol.maxIdentifierLength
            && scalars.allSatisfy { scalar in
                switch scalar.value {
                case 45, 46, 48...58, 65...90, 95, 97...122:
                    return true
                default:
                    return false
                }
            }
    }

    private enum CodingKeys: String, CodingKey {
        case chatId, messageId, position, at, summary
    }
}

/// Only for `before` forks: the chosen prompt to edit and resend in the fork.
struct AidenChatForkPrefill: Decodable, Equatable, Sendable {
    static let maximumTextLength = 200_000
    static let maximumAttachments = 10

    let text: String
    let attachments: [AidenAttachmentReference]

    init(text: String, attachments: [AidenAttachmentReference] = []) {
        self.text = text
        self.attachments = attachments
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        text = try values.decode(String.self, forKey: .text)
        attachments =
            try aidenDecodeOptionalNonNull(
                [AidenAttachmentReference].self,
                from: values,
                forKey: .attachments
            ) ?? []
        guard text.unicodeScalars.count <= Self.maximumTextLength,
            attachments.count <= Self.maximumAttachments
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .text,
                in: values,
                debugDescription: "Fork prefill exceeds its wire bounds."
            )
        }
    }

    private enum CodingKeys: String, CodingKey {
        case text, attachments
    }
}

struct AidenChatForkResult: Decodable, Equatable, Sendable {
    let chat: AidenChat
    let prefill: AidenChatForkPrefill?

    init(chat: AidenChat, prefill: AidenChatForkPrefill? = nil) {
        self.chat = chat
        self.prefill = prefill
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        chat = try values.decode(AidenChat.self, forKey: .chat)
        prefill = try aidenDecodeOptionalNonNull(AidenChatForkPrefill.self, from: values, forKey: .prefill)
    }

    private enum CodingKeys: String, CodingKey {
        case chat, prefill
    }
}

struct AidenChat: Codable, Identifiable, Equatable, Sendable {
    let id: String
    var workspaceId: String
    var botId: String? = nil
    var title: String
    var providerId: String?
    var modelId: String?
    var messages: [AidenChatMessage]
    let createdAt: Date
    var updatedAt: Date
    var revision: String
    var titlePending: Bool? = nil
    /// Additive in contract revision 21: present on a chat created by Fork.
    var forkedFrom: AidenChatForkLineage? = nil
    /// Additive in contract revision 70: the chat's own thinking level, only
    /// with its model and never on a Bot chat. Nil means the model's own setting.
    var thinkingLevel: String? = nil

    // Presentation-only receipt overlay; excluded from the canonical wire/cache encoding.
    var localTitleOverride: String? = nil
    var displayTitle: String { localTitleOverride ?? title }
    var isTitlePending: Bool { titlePending == true }
    var isBotChat: Bool { botId != nil }
    var lastViewedMessageId: String? { messages.last?.id }

    init(
        id: String,
        workspaceId: String,
        botId: String? = nil,
        title: String,
        providerId: String?,
        modelId: String?,
        messages: [AidenChatMessage],
        createdAt: Date,
        updatedAt: Date,
        revision: String,
        titlePending: Bool? = nil,
        forkedFrom: AidenChatForkLineage? = nil,
        thinkingLevel: String? = nil
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.botId = botId
        self.title = title
        self.providerId = providerId
        self.modelId = modelId
        self.messages = messages
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.revision = revision
        self.titlePending = titlePending
        self.forkedFrom = forkedFrom
        self.thinkingLevel = thinkingLevel
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        workspaceId = try values.decode(String.self, forKey: .workspaceId)
        if values.contains(.botId) {
            botId = try values.decode(String.self, forKey: .botId)
        } else {
            botId = nil
        }
        title = try values.decode(String.self, forKey: .title)
        providerId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .providerId)
        modelId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .modelId)
        messages = try values.decode([AidenChatMessage].self, forKey: .messages)
        let createdTimestamp = try values.decode(AidenRemoteTimestamp.self, forKey: .createdAt)
        createdAt = createdTimestamp.date
        let updatedTimestamp = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt)
        updatedAt = updatedTimestamp.date
        revision = try values.decode(String.self, forKey: .revision)
        titlePending = try aidenDecodeOptionalNonNull(Bool.self, from: values, forKey: .titlePending)
        // Additive lineage: absent on older Macs; an invalid value is dropped
        // rather than rejecting the chat.
        forkedFrom = try? values.decodeIfPresent(AidenChatForkLineage.self, forKey: .forkedFrom)
        thinkingLevel = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .thinkingLevel)

        try Self.requireIdentifier(id, forKey: .id, in: values)
        try Self.requireIdentifier(workspaceId, forKey: .workspaceId, in: values)
        if let botId {
            try Self.requireIdentifier(
                botId,
                maximumLength: AidenRemoteProtocol.maxBotIdentifierLength,
                forKey: .botId,
                in: values
            )
            guard Self.isPathSafeOpaqueIdentifier(botId) else {
                throw DecodingError.dataCorruptedError(
                    forKey: .botId,
                    in: values,
                    debugDescription:
                        "Bot IDs may contain only ASCII letters, digits, period, colon, underscore, and hyphen."
                )
            }
        }
        try Self.requireIdentifier(revision, forKey: .revision, in: values)
        try Self.requireText(title, maximumLength: 1_024, forKey: .title, in: values)
        guard (providerId == nil) == (modelId == nil) else {
            throw DecodingError.dataCorruptedError(
                forKey: providerId == nil ? .providerId : .modelId,
                in: values,
                debugDescription: "Chat providerId and modelId must be supplied together."
            )
        }
        if let providerId {
            try Self.requireText(
                providerId,
                maximumLength: 256,
                allowEmpty: false,
                forKey: .providerId,
                in: values
            )
        }
        if let modelId {
            try Self.requireText(
                modelId,
                maximumLength: 512,
                allowEmpty: false,
                forKey: .modelId,
                in: values
            )
        }
        guard AidenChatThinkingLevel.isValid(thinkingLevel, modelId: modelId, botId: botId) else {
            throw DecodingError.dataCorruptedError(
                forKey: .thinkingLevel,
                in: values,
                debugDescription: "A chat's thinking level needs its model and is regular-chat-only."
            )
        }
        guard messages.count <= 10_000 else {
            throw DecodingError.dataCorruptedError(
                forKey: .messages,
                in: values,
                debugDescription: "Chat messages exceed the 10,000-item wire bound."
            )
        }
        guard messages.allSatisfy({ $0.isWireSafe }) else {
            throw DecodingError.dataCorruptedError(
                forKey: .messages,
                in: values,
                debugDescription: "Chat messages contain an unsafe or out-of-bounds field."
            )
        }
        guard titlePending != false else {
            throw DecodingError.dataCorruptedError(
                forKey: .titlePending,
                in: values,
                debugDescription: "titlePending may be omitted or true, but never false."
            )
        }
        guard
            AidenRemoteTimestamp.isOrdered(
                createdAt: createdTimestamp,
                updatedAt: updatedTimestamp
            )
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .updatedAt,
                in: values,
                debugDescription: "Chat updatedAt cannot precede createdAt."
            )
        }
    }

    static func regularWorkspaceChats(from chats: [Self]) -> [Self] {
        chats.filter { !$0.isBotChat }
    }

    private static func requireIdentifier(
        _ value: String,
        maximumLength: Int = AidenRemoteProtocol.maxIdentifierLength,
        forKey key: CodingKeys,
        in values: KeyedDecodingContainer<CodingKeys>
    ) throws {
        guard !value.isEmpty,
            value.unicodeScalars.count <= maximumLength
        else {
            throw DecodingError.dataCorruptedError(
                forKey: key,
                in: values,
                debugDescription: "Expected a non-empty bounded identifier."
            )
        }
    }

    private static func requireText(
        _ value: String,
        maximumLength: Int,
        allowEmpty: Bool = true,
        forKey key: CodingKeys,
        in values: KeyedDecodingContainer<CodingKeys>
    ) throws {
        guard allowEmpty || !value.isEmpty,
            value.unicodeScalars.count <= maximumLength
        else {
            throw DecodingError.dataCorruptedError(
                forKey: key,
                in: values,
                debugDescription: "Expected a bounded Chat field."
            )
        }
    }

    static func isPathSafeOpaqueIdentifier(_ value: String) -> Bool {
        value.unicodeScalars.allSatisfy { scalar in
            switch scalar.value {
            case 48...57, 65...90, 97...122, 45, 46, 58, 95:
                return true
            default:
                return false
            }
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, workspaceId, botId, title, providerId, modelId, messages
        case createdAt, updatedAt, revision, titlePending, forkedFrom, thinkingLevel
    }
}

/// Revision 70: the rule a chat's own thinking level is held to. Its value is
/// only bounded, so a level a later Mac adds never costs the phone the chat.
enum AidenChatThinkingLevel {
    static func isValid(_ level: String?, modelId: String?, botId: String?) -> Bool {
        guard let level else { return true }
        return modelId != nil && botId == nil && !level.isEmpty && level.unicodeScalars.count <= 32
    }
}

enum AidenChatSummaryActivity: String, Codable, Equatable, Sendable {
    case idle
    case active
}

/// List-row state in display priority (contract revision 18). A chat that is
/// blocked on the user outranks one that is merely working.
enum AidenChatRowState: String, Codable, Equatable, Sendable {
    case needsApproval = "needs_approval"
    case needsInput = "needs_input"
    case working
    case idle

    var accessibilityLabel: String {
        switch self {
        case .needsApproval: "Needs approval"
        case .needsInput: "Needs input"
        case .working: "Working"
        case .idle: "Idle"
        }
    }

}

struct AidenChatSummary: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let workspaceId: String
    var title: String
    var titlePending: Bool
    let createdAt: Date
    var updatedAt: Date
    var revision: String
    var activity: AidenChatSummaryActivity
    /// Server-reported row state; nil from Macs older than contract revision 18.
    var rowState: AidenChatRowState?
    /// True only when assistant output arrived after the chat was last viewed.
    var unread: Bool
    /// Additive in contract revision 36: the newest assistant output is a
    /// failed turn. Older Macs omit it, which reads as false.
    var lastRunFailed: Bool
    /// Additive in contract revision 21: lineage for the fork glyph. Rows
    /// never carry the summary.
    var forkedFrom: AidenChatForkLineage?
    /// Additive in contract revision 52: the Inbox times, triage, and
    /// the host's `inboxBucket` / `inboxSortAt`. The phone places rows with
    /// `AidenInbox.placement`, which falls back to local rules without them.
    var inbox: AidenChatInboxSignals

    init(
        id: String,
        workspaceId: String,
        title: String,
        titlePending: Bool,
        createdAt: Date,
        updatedAt: Date,
        revision: String,
        activity: AidenChatSummaryActivity,
        rowState: AidenChatRowState? = nil,
        unread: Bool = false,
        lastRunFailed: Bool = false,
        forkedFrom: AidenChatForkLineage? = nil,
        inbox: AidenChatInboxSignals = AidenChatInboxSignals()
    ) {
        self.id = id
        self.workspaceId = workspaceId
        self.title = title
        self.titlePending = titlePending
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.revision = revision
        self.activity = activity
        self.rowState = rowState
        self.unread = unread
        self.lastRunFailed = lastRunFailed
        self.forkedFrom = forkedFrom?.withoutSummary
        self.inbox = inbox
    }

    /// Failed replaces the unread dot only while the failed output is unseen,
    /// so opening the chat clears it together with the dot.
    var showsFailed: Bool { unread && lastRunFailed }

    /// The row state to render. The local activity signal is authoritative for
    /// idleness (a prompt can only wait while a turn runs), while the server
    /// supplies the richer attention states. Older Macs fall back to activity.
    var displayRowState: AidenChatRowState {
        guard activity == .active else { return .idle }
        if let rowState, rowState == .needsApproval || rowState == .needsInput {
            return rowState
        }
        return .working
    }

    init(chat: AidenChat, preservingActivity activity: AidenChatSummaryActivity = .idle) {
        self.init(
            id: chat.id,
            workspaceId: chat.workspaceId,
            title: chat.displayTitle,
            titlePending: chat.isTitlePending,
            createdAt: chat.createdAt,
            updatedAt: chat.updatedAt,
            revision: chat.revision,
            activity: activity,
            forkedFrom: chat.forkedFrom
        )
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        workspaceId = try values.decode(String.self, forKey: .workspaceId)
        title = try values.decode(String.self, forKey: .title)
        titlePending = try values.decode(Bool.self, forKey: .titlePending)
        let createdTimestamp = try values.decode(AidenRemoteTimestamp.self, forKey: .createdAt)
        createdAt = createdTimestamp.date
        let updatedTimestamp = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt)
        updatedAt = updatedTimestamp.date
        revision = try values.decode(String.self, forKey: .revision)
        activity = try values.decode(AidenChatSummaryActivity.self, forKey: .activity)
        // Additive fields: tolerate absence (older Macs) and unknown future
        // row states rather than rejecting the whole summary page.
        rowState = try values.decodeIfPresent(String.self, forKey: .rowState)
            .flatMap(AidenChatRowState.init(rawValue:))
        unread = try values.decodeIfPresent(Bool.self, forKey: .unread) ?? false
        lastRunFailed = try values.decodeIfPresent(Bool.self, forKey: .lastRunFailed) ?? false
        forkedFrom =
            (try? values.decodeIfPresent(AidenChatForkLineage.self, forKey: .forkedFrom))?
            .withoutSummary
        // Inbox fields: each is dropped on its own when absent or malformed, and
        // a bucket is kept only with its sort time, so a newer host's bucket
        // (or a buggy one) falls back to local placement.
        func timestamp(_ key: CodingKeys) -> Date? {
            ((try? values.decodeIfPresent(AidenRemoteTimestamp.self, forKey: key)) ?? nil)?.date
        }
        inbox = AidenChatInboxSignals(
            bucket: ((try? values.decodeIfPresent(String.self, forKey: .inboxBucket)) ?? nil)
                .flatMap(AidenInboxBucket.init(rawValue:)),
            sortAt: timestamp(.inboxSortAt),
            lastAssistantMessageId: try? values.decode(String.self, forKey: .lastAssistantMessageId),
            lastAssistantAt: timestamp(.lastAssistantAt),
            attentionSince: timestamp(.attentionSince),
            runStartedAt: timestamp(.runStartedAt),
            pinnedAt: timestamp(.pinnedAt),
            doneAt: timestamp(.doneAt),
            snoozedUntil: timestamp(.snoozedUntil),
            triageRevision: (try? values.decodeIfPresent(Int.self, forKey: .triageRevision)) ?? nil
        )

        try Self.requireIdentifier(id, forKey: .id, in: values)
        try Self.requireIdentifier(workspaceId, forKey: .workspaceId, in: values)
        guard Self.isValidRevision(revision) else {
            throw DecodingError.dataCorruptedError(
                forKey: .revision,
                in: values,
                debugDescription: "Expected a canonical Chat summary revision."
            )
        }
        guard title.unicodeScalars.count <= 1_024 else {
            throw DecodingError.dataCorruptedError(
                forKey: .title,
                in: values,
                debugDescription: "Expected a bounded Chat summary title."
            )
        }
        guard
            AidenRemoteTimestamp.isOrdered(
                createdAt: createdTimestamp,
                updatedAt: updatedTimestamp
            )
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .updatedAt,
                in: values,
                debugDescription: "Chat summary updatedAt cannot precede createdAt."
            )
        }
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(id, forKey: .id)
        try values.encode(workspaceId, forKey: .workspaceId)
        try values.encode(title, forKey: .title)
        try values.encode(titlePending, forKey: .titlePending)
        try values.encode(createdAt, forKey: .createdAt)
        try values.encode(updatedAt, forKey: .updatedAt)
        try values.encode(revision, forKey: .revision)
        try values.encode(activity, forKey: .activity)
        try values.encodeIfPresent(rowState, forKey: .rowState)
        try values.encode(unread, forKey: .unread)
        try values.encode(lastRunFailed, forKey: .lastRunFailed)
        try values.encodeIfPresent(forkedFrom, forKey: .forkedFrom)
        try values.encodeIfPresent(inbox.bucket, forKey: .inboxBucket)
        try values.encodeIfPresent(inbox.sortAt, forKey: .inboxSortAt)
        try values.encodeIfPresent(inbox.lastAssistantMessageId, forKey: .lastAssistantMessageId)
        try values.encodeIfPresent(inbox.lastAssistantAt, forKey: .lastAssistantAt)
        try values.encodeIfPresent(inbox.attentionSince, forKey: .attentionSince)
        try values.encodeIfPresent(inbox.runStartedAt, forKey: .runStartedAt)
        try values.encodeIfPresent(inbox.pinnedAt, forKey: .pinnedAt)
        try values.encodeIfPresent(inbox.doneAt, forKey: .doneAt)
        try values.encodeIfPresent(inbox.snoozedUntil, forKey: .snoozedUntil)
        try values.encodeIfPresent(inbox.triageRevision, forKey: .triageRevision)
    }

    private static func requireIdentifier(
        _ value: String,
        forKey key: CodingKeys,
        in values: KeyedDecodingContainer<CodingKeys>
    ) throws {
        guard !value.isEmpty,
            value.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength,
            value.unicodeScalars.allSatisfy(AidenRemoteProtocol.isSafeIdentifierScalar)
        else {
            throw DecodingError.dataCorruptedError(
                forKey: key,
                in: values,
                debugDescription: "Expected a non-empty bounded Chat summary identifier."
            )
        }
    }

    static func isValidIdentifier(_ value: String) -> Bool {
        !value.isEmpty && value.utf8.count <= AidenRemoteProtocol.maxIdentifierLength
            && value.unicodeScalars.allSatisfy(AidenRemoteProtocol.isSafeIdentifierScalar)
    }

    private static func isValidRevision(_ value: String) -> Bool {
        guard value.hasPrefix("rev_") else { return false }
        let suffix = value.dropFirst(4)
        return suffix.unicodeScalars.count == 43
            && suffix.unicodeScalars.allSatisfy(isBase64URLScalar)
    }

    static func isValidCachedProjection(_ summary: AidenChatSummary) -> Bool {
        !summary.id.isEmpty
            && summary.id.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength
            && summary.id.unicodeScalars.allSatisfy(AidenRemoteProtocol.isSafeIdentifierScalar)
            && !summary.workspaceId.isEmpty
            && summary.workspaceId.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength
            && summary.workspaceId.unicodeScalars.allSatisfy(AidenRemoteProtocol.isSafeIdentifierScalar)
            && summary.title.unicodeScalars.count <= 1_024
            && !summary.revision.isEmpty
            && summary.revision.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength
            && summary.createdAt.timeIntervalSinceReferenceDate.isFinite
            && summary.updatedAt.timeIntervalSinceReferenceDate.isFinite
            && summary.updatedAt >= summary.createdAt
    }

    private static func isBase64URLScalar(_ scalar: UnicodeScalar) -> Bool {
        switch scalar.value {
        case 45, 48...57, 65...90, 95, 97...122:
            return true
        default:
            return false
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, workspaceId, title, titlePending, createdAt, updatedAt, revision, activity
        case rowState, unread, lastRunFailed, forkedFrom
        case inboxBucket, inboxSortAt, lastAssistantMessageId, lastAssistantAt, attentionSince, runStartedAt
        case pinnedAt, doneAt, snoozedUntil, triageRevision
    }
}

struct AidenChatSummaryPage: Codable, Equatable, Sendable {
    static let defaultLimit = 100
    static let maximumLimit = 200
    static let maximumCursorLength = 512

    let summaries: [AidenChatSummary]
    let nextCursor: String?

    init(summaries: [AidenChatSummary], nextCursor: String?) throws {
        self.summaries = summaries
        self.nextCursor = nextCursor
        try Self.validate(summaries: summaries, nextCursor: nextCursor)
    }

    init(legacyChats: [AidenChat]) {
        summaries =
            legacyChats
            .filter { !$0.isBotChat }
            .map { AidenChatSummary(chat: $0) }
            .sorted(by: Self.areInCanonicalOrder)
        nextCursor = nil
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        summaries = try values.decode([AidenChatSummary].self, forKey: .summaries)
        if values.contains(.nextCursor) {
            nextCursor = try values.decode(String.self, forKey: .nextCursor)
        } else {
            nextCursor = nil
        }
        try Self.validate(summaries: summaries, nextCursor: nextCursor)
    }

    static func merged(
        current: [AidenChatSummary],
        appending page: [AidenChatSummary]
    ) -> [AidenChatSummary] {
        var byID = Dictionary(uniqueKeysWithValues: current.map { ($0.id, $0) })
        for summary in page { byID[summary.id] = summary }
        return byID.values.sorted(by: areInCanonicalOrder)
    }

    static func validatedContinuation(
        current: [AidenChatSummary],
        requestedCursor: String,
        page: AidenChatSummaryPage
    ) throws -> [AidenChatSummary] {
        let currentIDs = Set(current.map(\.id))
        let pageIDs = Set(page.summaries.map(\.id))
        let preservesBoundaryOrder: Bool
        if let last = current.last, let first = page.summaries.first {
            preservesBoundaryOrder = areInCanonicalOrder(last, first)
        } else {
            preservesBoundaryOrder = true
        }
        guard currentIDs.isDisjoint(with: pageIDs),
            page.nextCursor != requestedCursor,
            preservesBoundaryOrder
        else {
            throw AidenRemoteContractError.invalidJSON
        }
        return current + page.summaries
    }

    static func areInCanonicalOrder(_ left: AidenChatSummary, _ right: AidenChatSummary) -> Bool {
        if left.updatedAt != right.updatedAt { return left.updatedAt > right.updatedAt }
        return left.id < right.id
    }

    static func isValidCursor(_ cursor: String) -> Bool {
        guard !cursor.isEmpty,
            cursor.unicodeScalars.count <= maximumCursorLength,
            cursor.hasPrefix("cur_")
        else { return false }
        let components = cursor.dropFirst(4).split(separator: ".", omittingEmptySubsequences: false)
        guard components.count == 2,
            (1...384).contains(components[0].unicodeScalars.count),
            components[1].unicodeScalars.count == 43
        else { return false }
        return components.allSatisfy { component in
            component.unicodeScalars.allSatisfy { scalar in
                switch scalar.value {
                case 45, 48...57, 65...90, 95, 97...122:
                    return true
                default:
                    return false
                }
            }
        }
    }

    private static func validate(
        summaries: [AidenChatSummary],
        nextCursor: String?
    ) throws {
        guard summaries.count <= maximumLimit,
            Set(summaries.map(\.id)).count == summaries.count,
            zip(summaries, summaries.dropFirst()).allSatisfy({ pair in
                areInCanonicalOrder(pair.0, pair.1)
            }),
            nextCursor.map(isValidCursor) ?? true
        else {
            throw AidenRemoteContractError.invalidJSON
        }
    }

    private enum CodingKeys: String, CodingKey {
        case summaries, nextCursor
    }
}

struct AidenModel: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let label: String
    var supportsImages: Bool?
    let thinkingLevels: [String]?
    let defaultThinkingLevel: String?
    let thinkingCanDisable: Bool?
    let hidden: Bool?

    var isHidden: Bool { hidden == true }
    var acceptsImageInput: Bool { supportsImages != false }

    var effectiveThinkingLevel: String? {
        guard let thinkingLevels, !thinkingLevels.isEmpty else { return nil }
        if let defaultThinkingLevel, thinkingLevels.contains(defaultThinkingLevel) {
            return defaultThinkingLevel
        }
        if thinkingLevels.contains("medium") { return "medium" }
        if thinkingLevels.contains("high") { return "high" }
        if thinkingLevels.contains("low") { return "low" }
        if thinkingLevels.contains("off") { return "off" }
        return thinkingLevels.first
    }

    func thinkingLabel(for level: String) -> String {
        level == "off" && thinkingCanDisable == false ? "Hide" : level.capitalized
    }
}

struct AidenProvider: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let label: String
    let artwork: AidenProviderArtwork?
    let models: [AidenModel]

    init(
        id: String,
        label: String,
        artwork: AidenProviderArtwork? = nil,
        models: [AidenModel]
    ) {
        self.id = id
        self.label = label
        self.artwork = artwork
        self.models = models
    }
}

struct AidenProviderArtwork: Codable, Equatable, Sendable {
    let mimeType: String
    let dataBase64: String

    var boundedPNGData: Data? {
        guard mimeType == "image/png",
            dataBase64.count <= 44_000,
            let data = Data(base64Encoded: dataBase64),
            data.count <= 32 * 1024
        else { return nil }
        let header = [UInt8](data.prefix(24))
        guard header.count == 24,
            Array(header[0..<8]) == [137, 80, 78, 71, 13, 10, 26, 10],
            Array(header[12..<16]) == [73, 72, 68, 82]
        else { return nil }
        let dimension: (Int) -> UInt32 = { offset in
            (UInt32(header[offset]) << 24)
                | (UInt32(header[offset + 1]) << 16)
                | (UInt32(header[offset + 2]) << 8)
                | UInt32(header[offset + 3])
        }
        let width = dimension(16)
        let height = dimension(20)
        guard width > 0, height > 0, width <= 64, height <= 64 else { return nil }
        return data
    }
}

extension AidenProvider {
    var visibleModels: [AidenModel] { models.filter { !$0.isHidden } }
}

struct AidenModelCatalog: Codable, Equatable, Sendable {
    let providers: [AidenProvider]
    let defaults: [String: String]
    /// Revision 70: the Mac's Agent Slider. Nil from an older Mac, a Mac with
    /// no readable slider, or a slider that breaks the contract; the composer
    /// then offers only the model menu.
    var agentSlider: AidenAgentSlider? = nil
    /// True when the Mac sent a slider this phone couldn't read, so Settings
    /// says so instead of asking the person to set one up.
    var agentSliderUnreadable = false
}

extension AidenModelCatalog {
    private enum CodingKeys: String, CodingKey {
        case providers, defaults, agentSlider, agentSliderUnreadable
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        providers = try values.decode([AidenProvider].self, forKey: .providers)
        defaults = try values.decode([String: String].self, forKey: .defaults)
        // A slider that breaks the contract must not cost the phone its model list.
        let sent = values.contains(.agentSlider) && (try? values.decodeNil(forKey: .agentSlider)) == false
        agentSlider = try? values.decodeIfPresent(AidenAgentSlider.self, forKey: .agentSlider)
        agentSliderUnreadable =
            (sent && agentSlider == nil)
            || ((try? values.decodeIfPresent(Bool.self, forKey: .agentSliderUnreadable)) ?? nil) == true
    }

    /// The saved catalog carries only what the Mac sent, plus the unreadable
    /// mark when there is one, so a catalog with no slider encodes as before.
    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(providers, forKey: .providers)
        try container.encode(defaults, forKey: .defaults)
        try container.encodeIfPresent(agentSlider, forKey: .agentSlider)
        if agentSliderUnreadable { try container.encode(true, forKey: .agentSliderUnreadable) }
    }
}

/// Revision 70: why an Agent Slider stop can or cannot run from this phone.
/// The Mac decides; the phone never substitutes another model.
enum AidenAgentSliderAvailability: String, Codable, Equatable, Sendable {
    case ready
    case unassigned
    case providerMissing = "provider-missing"
    case notSignedIn = "not-signed-in"
    case modelMissing = "model-missing"
    case hidden
    /// The stop runs on the Mac, but on a provider or model the Mac keeps off
    /// phones (an agent harness, for one). It carries no provider or model.
    case computerOnly = "computer-only"
    /// A reason a newer Mac sends, or a level this phone doesn't know: the
    /// stop can't be chosen here, and the rest of the slider stays.
    case unknown

    init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = Self(rawValue: raw) ?? .unknown
    }
}

/// Revision 70: one stop of `GET /models` `agentSlider`. Provider and model
/// come together and only on a stop that can run; a level only with a model.
/// `providerLabel` and `modelLabel` are the Mac's display names, so the phone
/// never shows an id. `thinkingLevel` is the level a turn on this stop runs
/// with on the Mac, already fitted to the model.
struct AidenAgentSliderStop: Codable, Equatable, Identifiable, Sendable {
    static let labelMaximum = 24
    /// `GENERATION_THINKING_LEVELS` in `renderer/shared/generation-thinking.ts`.
    static let thinkingLevels = ["off", "low", "medium", "high", "xhigh", "max"]

    let id: String
    let label: String
    let providerId: String?
    let modelId: String?
    /// The provider's display name on the Mac; nil when the Mac doesn't know it.
    let providerLabel: String?
    /// The model's display name on the Mac; nil for a stop with no model.
    let modelLabel: String?
    let thinkingLevel: String?
    let availability: AidenAgentSliderAvailability

    init(
        id: String,
        label: String,
        providerId: String? = nil,
        modelId: String? = nil,
        providerLabel: String? = nil,
        modelLabel: String? = nil,
        thinkingLevel: String? = nil,
        availability: AidenAgentSliderAvailability
    ) {
        self.id = id
        self.label = label
        self.providerId = providerId
        self.modelId = modelId
        self.providerLabel = providerLabel
        self.modelLabel = modelLabel
        self.thinkingLevel = thinkingLevel
        self.availability = availability
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(String.self, forKey: .id)
        label = try values.decode(String.self, forKey: .label)
        providerId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .providerId)
        modelId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .modelId)
        // Display names are words only: a bad one is dropped, never the stop.
        providerLabel = Self.displayName(try? values.decodeIfPresent(String.self, forKey: .providerLabel))
        modelLabel = Self.displayName(try? values.decodeIfPresent(String.self, forKey: .modelLabel))
        let level = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .thinkingLevel)
        let sent = try values.decode(AidenAgentSliderAvailability.self, forKey: .availability)
        guard Self.isValidID(id),
            Self.isValidLabel(label),
            (providerId == nil) == (modelId == nil),
            providerId.map({ !$0.isEmpty && $0.unicodeScalars.count <= 256 }) ?? true,
            modelId.map({ !$0.isEmpty && $0.unicodeScalars.count <= 512 }) ?? true,
            sent != .ready || modelId != nil,
            // Ids and a level go only with a ready stop. A reason this phone
            // doesn't know is left to the Mac's newer contract.
            sent == .ready || sent == .unknown || (modelId == nil && level == nil)
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .id,
                in: values,
                debugDescription: "Invalid Agent Slider stop."
            )
        }
        // A level this phone doesn't know can't be sent as the stop's own, so
        // the stop can't be chosen here; the rest of the slider stays.
        if let level, !Self.thinkingLevels.contains(level) {
            thinkingLevel = nil
            availability = .unknown
        } else {
            thinkingLevel = modelId == nil ? nil : level
            availability = sent
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, label, providerId, modelId, providerLabel, modelLabel, thinkingLevel, availability
    }

    private static func displayName(_ value: String??) -> String? {
        guard let value = value ?? nil else { return nil }
        let trimmed = value.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty || trimmed.unicodeScalars.count > 256 ? nil : trimmed
    }

    static func isValidID(_ value: String) -> Bool {
        !value.isEmpty && value.unicodeScalars.count <= 64
            && value.unicodeScalars.allSatisfy { scalar in
                switch scalar.value {
                case 48...57, 65...90, 97...122, 45, 95: true
                default: false
                }
            }
    }

    /// The desktop's label rule (`agentSliderLabelProblem`): trimmed, 1 to 24
    /// code points, and no control, separator or bidi-control characters.
    static func isValidLabel(_ value: String) -> Bool {
        let scalars = value.unicodeScalars
        guard value.trimmingCharacters(in: .whitespacesAndNewlines) == value,
            (1...labelMaximum).contains(scalars.count)
        else { return false }
        return !scalars.contains { scalar in
            let code = scalar.value
            return code < 0x20 || (0x7F...0x9F).contains(code) || code == 0x2028 || code == 0x2029
                || (0x202A...0x202E).contains(code) || (0x2066...0x2069).contains(code)
        }
    }
}

/// Revision 70: the Mac's Agent Slider, 3 to 7 stops left to right, and the
/// stop Reset to home returns to.
struct AidenAgentSlider: Codable, Equatable, Sendable {
    static let minimumStops = 3
    static let maximumStops = 7

    let stops: [AidenAgentSliderStop]
    let homeStopId: String

    init(stops: [AidenAgentSliderStop], homeStopId: String) {
        self.stops = stops
        self.homeStopId = homeStopId
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        stops = try values.decode([AidenAgentSliderStop].self, forKey: .stops)
        homeStopId = try values.decode(String.self, forKey: .homeStopId)
        guard (Self.minimumStops...Self.maximumStops).contains(stops.count),
            Set(stops.map(\.id)).count == stops.count,
            stops.contains(where: { $0.id == homeStopId })
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .stops,
                in: values,
                debugDescription: "Invalid Agent Slider."
            )
        }
    }

    private enum CodingKeys: String, CodingKey {
        case stops, homeStopId
    }
}

extension AidenModelCatalog {
    var visibleProviders: [AidenProvider] {
        providers.compactMap { provider in
            let models = provider.visibleModels
            return models.isEmpty
                ? nil
                : AidenProvider(
                    id: provider.id,
                    label: provider.label,
                    artwork: provider.artwork,
                    models: models
                )
        }
    }
}

struct AidenUsageTokens: Codable, Equatable, Sendable {
    let input: Int
    let output: Int
    let cacheRead: Int
    let cacheWrite: Int
    let cacheWrite1h: Int?
    let reasoning: Int
    let total: Int
}

struct AidenUsageTotals: Codable, Equatable, Sendable {
    var hostedCostSummary: String {
        if unpricedHostedRequests > 0 && costedRequests == 0 { return "Cost unavailable" }
        let tracked = hostedCostUsd.formatted(.currency(code: "USD"))
        return unpricedHostedRequests > 0 ? "\(tracked) tracked; \(unpricedHostedRequests) requests unpriced" : tracked
    }
    let requests: Int
    let completedRequests: Int
    let failedRequests: Int
    let cancelledRequests: Int
    let reportedTokenRequests: Int
    let unmeteredRequests: Int
    let localRequests: Int
    let costedRequests: Int
    let unpricedHostedRequests: Int
    let hostedCostUsd: Double
    let activeDays: Int
    let currentStreak: Int
    let longestStreak: Int
    let tokens: AidenUsageTokens
}

struct AidenUsageDay: Codable, Equatable, Sendable {
    let date: String
    let requests: Int
    let reportedTokenRequests: Int
    let unmeteredRequests: Int
    let tokens: AidenUsageTokens
    let hostedCostUsd: Double
}

struct AidenUsageModel: Codable, Equatable, Identifiable, Sendable {
    let providerId: String
    let providerLabel: String
    let modelId: String
    let modelLabel: String
    let local: Bool
    let requests: Int
    let reportedTokenRequests: Int
    let unmeteredRequests: Int
    let tokens: AidenUsageTokens
    let hostedCostUsd: Double

    var id: String { "\(providerId):\(modelId):\(local)" }
}

struct AidenUsageSummary: Codable, Equatable, Sendable {
    let range: String
    let startDate: String
    let endDate: String
    let totals: AidenUsageTotals
    let days: [AidenUsageDay]
    let models: [AidenUsageModel]
}

struct AidenTurnStart: Codable, Equatable, Sendable {
    let text: String
    let providerId: String?
    let modelId: String?
    let thinkingLevel: String?
    let attachmentIds: [String]?
    let skill: AidenSkillInvocation?
    /// Revision 70: true when the Mac should keep this provider, model and
    /// level as the chat's own: the phone holds the Agent Slider and either
    /// the person picked a stop or model for this chat that hasn't been sent
    /// yet, or this is a new chat's first send. A Mac that offers
    /// `chat:agent-slider` then keeps the level; otherwise the level is for
    /// this turn alone. Absent, never false, on the wire.
    let saveSelection: Bool?

    init(
        text: String,
        providerId: String? = nil,
        modelId: String? = nil,
        thinkingLevel: String? = nil,
        attachmentIds: [String]? = nil,
        skill: AidenSkillInvocation? = nil,
        saveSelection: Bool = false
    ) {
        self.text = text
        self.providerId = providerId
        self.modelId = modelId
        self.thinkingLevel = thinkingLevel
        self.attachmentIds = attachmentIds
        self.skill = skill
        self.saveSelection = saveSelection && providerId != nil && modelId != nil ? true : nil
    }
}

struct AidenTurnStartResponse: Decodable, Equatable, Sendable {
    let turnId: String
    let streamId: String
    let status: String
    let message: AidenChatMessage
}

enum AidenStreamState: String, Codable, Sendable {
    case queued
    case running
    case waitingForApproval = "waiting_for_approval"
    case reconciling
    case done
    case error
    case cancelled
    case interrupted

    var isTerminal: Bool {
        switch self {
        case .done, .error, .cancelled, .interrupted: true
        default: false
        }
    }
}

struct AidenStreamStatus: Codable, Equatable, Sendable {
    let streamId: String
    let chatId: String
    let turnId: String
    let state: AidenStreamState
    let lastSequence: Int
    let updatedAt: Date
}

struct AidenStreamPendingApproval: Codable, Equatable, Sendable {
    let approvalId: String
    let streamId: String
    let chatId: String
    let summary: String
    let toolCallId: String
    let toolName: String
    let expiresAt: Date
    let canAllow: Bool
    /// Contract revision 17. Raw scope names so an unknown future scope never
    /// fails decoding; `AidenApprovalScope.offered(_:)` keeps the known ones.
    var scopes: [String]? = nil
    /// Contract revision 39 (`schedule:cards`): the display-only card on a
    /// scheduled-task approval. Nil when absent or when it fails validation.
    var schedule: AidenApprovalSchedule? = nil
    /// Contract revision 61 (`approval:cards`): the typed card. When present,
    /// `canAllow` and `scopes` agree with its buttons, or the snapshot is refused.
    var card: AidenApprovalCardModel? = nil

    private enum CodingKeys: String, CodingKey {
        case approvalId, streamId, chatId, summary, toolCallId, toolName, expiresAt, canAllow, scopes, schedule, card
    }
}

extension AidenStreamPendingApproval {
    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        approvalId = try values.decode(String.self, forKey: .approvalId)
        streamId = try values.decode(String.self, forKey: .streamId)
        chatId = try values.decode(String.self, forKey: .chatId)
        summary = try values.decode(String.self, forKey: .summary)
        toolCallId = try values.decode(String.self, forKey: .toolCallId)
        toolName = try values.decode(String.self, forKey: .toolName)
        expiresAt = try values.decode(Date.self, forKey: .expiresAt)
        canAllow = try values.decode(Bool.self, forKey: .canAllow)
        scopes = try values.decodeIfPresent([String].self, forKey: .scopes)
        // A card that fails validation is dropped; the approval still decodes.
        schedule = try? values.decodeIfPresent(AidenApprovalSchedule.self, forKey: .schedule)
        // Revision 61: strict, like the host's `parseAidenRemotePhoneStreamApproval`.
        card = try values.decodeIfPresent(AidenApprovalCardModel.self, forKey: .card)
        try card?.validateSummary(canAllow: canAllow, scopes: scopes)
    }
}

struct AidenStreamApprovalSnapshot: Codable, Equatable, Sendable {
    let approval: AidenStreamPendingApproval?
}

/// Remote Slice 2 mid-flight input modes (POST /streams/{id}/inputs).
enum AidenStreamInputMode: String, Codable, Sendable {
    case steer
    case queue
}

/// Busy-composer copy, shared with the desktop and Android send pill.
extension AidenStreamInputMode {
    /// Menu order.
    static let busyModes: [AidenStreamInputMode] = [.steer, .queue]

    var busyLabel: String {
        switch self {
        case .steer: String(localized: "Steer")
        case .queue: String(localized: "Queue")
        }
    }

    var busyDetail: String {
        switch self {
        case .steer: String(localized: "Add guidance without stopping")
        case .queue: String(localized: "Run after this response")
        }
    }

    var busyActionLabel: String {
        switch self {
        case .steer: String(localized: "Steer response")
        case .queue: String(localized: "Queue message")
        }
    }
}

struct AidenStreamInputRequest: Codable, Equatable, Sendable {
    let mode: AidenStreamInputMode
    let text: String
}

enum AidenStreamInputQueue: String, Codable, Sendable {
    case steer
    case followUp = "follow-up"
}

enum AidenStreamInputRejectionReason: String, Codable, Sendable {
    case runNotActive = "run_not_active"
    case cancelled
    case capacity
    case invalid
}

struct AidenStreamInputResult: Codable, Equatable, Sendable {
    let streamId: String
    let chatId: String
    let turnId: String
    let mode: AidenStreamInputMode
    let status: AidenStreamInputStatus
    let queue: AidenStreamInputQueue?
    let reason: AidenStreamInputRejectionReason?
    let committed: Bool
    let messageId: String?
}

enum AidenStreamInputStatus: String, Codable, Sendable {
    case admitted
    case rejected
}

/// Remote Slice 2 busy-composer presentation rules. The Steer/Queue control is
/// offered while the displayed stream is controllable and the server negotiated
/// `chat-run-input-v1`; it submits only when the composer holds text. Drafts are consumed only
/// when the Mac durably committed the message (admitted or committed
/// rejection); every other outcome keeps the draft untouched so a busy→idle
/// race can never become an implicit Send.
enum AidenRunInputPresentation {
    struct Attempt: Equatable, Sendable {
        let key: UUID
        let streamId: String
        let mode: AidenStreamInputMode
        let text: String
    }

    static func offersRunInput(
        isStreaming: Bool,
        canControl: Bool,
        supports: Bool
    ) -> Bool {
        isStreaming && canControl && supports
    }

    static func consumesDraft(_ result: AidenStreamInputResult) -> Bool {
        result.status == .admitted || result.committed
    }

    /// Removes the submitted text from the live draft. Text the user appended
    /// while the submission was in flight is preserved; a draft that diverged
    /// entirely is left untouched.
    static func consumedDraft(submitted: String, current: String) -> String {
        if current.trimmingCharacters(in: .whitespacesAndNewlines) == submitted { return "" }
        if current.hasPrefix(submitted) {
            return String(current.dropFirst(submitted.count))
                .trimmingCharacters(in: .whitespacesAndNewlines)
        }
        return current
    }

    static func receipt(for result: AidenStreamInputResult) -> String? {
        switch result.status {
        case .admitted:
            switch result.queue {
            case .steer:
                return String(localized: "Steering the current run")
            case .followUp, .none:
                return String(localized: "Queued to run next")
            }
        case .rejected:
            guard result.committed else { return nil }
            switch result.reason {
            case .cancelled:
                return String(localized: "Saved to the chat — the run was cancelled before it could use it")
            case .capacity:
                return String(localized: "Saved to the chat — the run queue was full")
            case .invalid:
                // A hook refused it, so it's kept in the chat but never queued.
                return String(localized: "Saved to the chat — it wasn't sent to the run")
            case .runNotActive, .none:
                return String(localized: "Saved to the chat — the run ended before it could use it")
            }
        }
    }

    static func rejectionMessage(_ reason: AidenStreamInputRejectionReason?) -> String {
        switch reason {
        case .runNotActive:
            String(localized: "The run already finished. Your draft is unchanged.")
        case .cancelled:
            String(localized: "The run was cancelled. Your draft is unchanged.")
        case .capacity:
            String(localized: "The follow-up queue is full. Your draft is unchanged — try again in a moment.")
        case .invalid, .none:
            String(localized: "That input was not accepted. Your draft is unchanged.")
        }
    }

    /// A manual retry of the exact same submission replays the Mac's original
    /// outcome instead of risking a duplicate committed message.
    static func reusesIdempotencyKey(
        last: Attempt?,
        streamId: String,
        mode: AidenStreamInputMode,
        text: String
    ) -> Bool {
        guard let last else { return false }
        return last.streamId == streamId && last.mode == mode && last.text == text
    }
}

enum AidenApprovalDecision: String, Codable, Sendable {
    case allow
    case deny
}

/// Contract revision 17 allow scopes. `once` authorizes one call; `chat` and
/// `always` let the Mac remember the exact same tool and target for this chat
/// or, until revoked in desktop Settings, for the workspace.
enum AidenApprovalScope: String, Codable, Sendable, CaseIterable {
    case once
    case chat
    case always

    /// Known scopes the Mac offered, in canonical order. Anything that is not
    /// broader than a one-time allow collapses to `[.once]`.
    static func offered(_ raw: [String]?) -> [AidenApprovalScope] {
        let known = Set((raw ?? []).compactMap(AidenApprovalScope.init(rawValue:)))
        let broader = allCases.filter { $0 != .once && known.contains($0) }
        return broader.isEmpty ? [.once] : [.once] + broader
    }
}

struct AidenApprovalResponse: Codable, Equatable, Sendable {
    let approvalId: String
    let decision: AidenApprovalDecision
    var scope: AidenApprovalScope? = nil
    let resolvedAt: Date
}

struct AidenPendingApproval: Identifiable, Equatable, Sendable {
    let id: String
    let summary: String
    let expiresAt: Date
    let kind: AidenApprovalKind
    let canRespond: Bool
    let hasRequiredWriteCapability: Bool
    let hostCanAllow: Bool
    let canAllow: Bool
    var scopes: [AidenApprovalScope] = [.once]
    /// The host's tool name, used only to word the card. Empty when unknown.
    var toolName: String = ""
    /// Contract revision 39: the structured card for a `schedule_task` approval.
    /// Display-only; it never changes `canAllow` or `scopes`.
    var schedule: AidenApprovalSchedule? = nil
    /// Contract revision 61 (`approval:cards`): the typed card. With it, the
    /// buttons are the card's and only what they offer is ever sent.
    var card: AidenApprovalCardModel? = nil

    /// Whether a run alert may offer Approve. Its Approve sends a one-time
    /// allow, so a card must offer Allow once; without a card it always may.
    var alertCanAllow: Bool { canAllow && (card?.offers(.allow, scope: .once) ?? true) }
}

enum AidenApprovalKind: Equatable, Sendable {
    case action
    case scheduledTask

    init(toolName: String) {
        switch toolName {
        case "schedule_task", "edit_automation":
            self = .scheduledTask
        default:
            self = .action
        }
    }
}

struct AidenApprovalCapabilities: Equatable, Sendable {
    let canRespond: Bool
    let canWriteSchedules: Bool

    static let unrestricted = Self(canRespond: true, canWriteSchedules: true)
}

enum AidenApprovalResponseAuthorization: Equatable, Sendable {
    case allowed
    case approvalResponseRequired
    case scheduleWriteRequired
    case hostApprovalRequired

    static func resolve(
        approval: AidenPendingApproval,
        decision: AidenApprovalDecision,
        capabilities: AidenApprovalCapabilities
    ) -> Self {
        guard capabilities.canRespond else { return .approvalResponseRequired }
        guard decision == .allow else { return .allowed }
        guard approval.hostCanAllow else { return .hostApprovalRequired }
        guard approval.kind != .scheduledTask || capabilities.canWriteSchedules else {
            return .scheduleWriteRequired
        }
        return .allowed
    }
}

/// Why an approval card cannot be fully answered on this device, with its SF Symbol.
struct AidenApprovalLimit: Equatable {
    let text: String
    let symbol: String
}

enum AidenApprovalPresentation {
    static func title(for kind: AidenApprovalKind) -> String {
        switch kind {
        case .action: String(localized: "Approval needed")
        case .scheduledTask: String(localized: "Review scheduled task")
        }
    }

    static func detail(for kind: AidenApprovalKind) -> String {
        switch kind {
        case .action:
            String(localized: "Aiden is paused until you choose.")
        case .scheduledTask:
            String(localized: "Check the exact schedule and unattended access before Aiden saves it.")
        }
    }

    /// A reason the card cannot be fully answered here, shown in place of the note.
    static func limit(
        kind: AidenApprovalKind,
        canRespond: Bool,
        hasRequiredWriteCapability: Bool,
        canAllow: Bool
    ) -> AidenApprovalLimit? {
        if !canRespond {
            return AidenApprovalLimit(
                text: String(localized: "This paired device can review approvals but cannot respond."),
                symbol: "lock.fill")
        }
        if kind == .scheduledTask && !hasRequiredWriteCapability {
            return AidenApprovalLimit(
                text: String(localized: "Schedule write access is required to approve this task."), symbol: "lock.fill")
        }
        if !canAllow {
            return kind == .scheduledTask
                ? AidenApprovalLimit(
                    text: String(localized: "This task must be approved on your paired computer."),
                    symbol: "desktopcomputer")
                : AidenApprovalLimit(
                    text: String(localized: "Allow this on your computer. You can deny it here."),
                    symbol: "desktopcomputer")
        }
        return nil
    }

    static func denyTitle(for kind: AidenApprovalKind) -> String {
        switch kind {
        case .action: String(localized: "Deny")
        case .scheduledTask: String(localized: "Cancel")
        }
    }

    static func allowTitle(for kind: AidenApprovalKind) -> String {
        switch kind {
        case .action: String(localized: "Allow once")
        case .scheduledTask: String(localized: "Approve task")
        }
    }

    static func scopeTitle(_ scope: AidenApprovalScope) -> String {
        switch scope {
        case .once: String(localized: "Allow once")
        case .chat: String(localized: "Allow for this chat")
        case .always: String(localized: "Always allow")
        }
    }

    /// What a remembered scope covers, under its menu title. A command rule
    /// matches only that exact command, but a file rule matches the tool and
    /// path, so it also covers later changes with different contents.
    static func scopeDetail(_ scope: AidenApprovalScope, toolName: String) -> String? {
        switch (scope, toolName) {
        case (.once, _): nil
        case (.chat, "run_command"): String(localized: "This exact command, until Aiden quits")
        case (.always, "run_command"): String(localized: "This exact command in this workspace")
        case (.chat, "edit_file"): String(localized: "Any edit to this file, until Aiden quits")
        case (.always, "edit_file"): String(localized: "Any edit to this file in this workspace")
        case (.chat, "write_file"): String(localized: "Any write to this file, until Aiden quits")
        case (.always, "write_file"): String(localized: "Any write to this file in this workspace")
        case (.chat, _): String(localized: "This exact action, until Aiden quits")
        case (.always, _): String(localized: "This exact action in this workspace")
        }
    }

    /// Host summary prefixes that name the tool, which the card's title already says.
    /// Desktop hosts write the first four; the CLI daemon writes the last three.
    private static let actionPrefixes: [String: String] = [
        "run_command": "Run command: ",
        "edit_file": "Edit file: ",
        "write_file": "Create or replace file: ",
        "share_image": "Share image in chat: ",
        "bash": "Run command: ",
        "read": "Read file: ",
        "ls": "List folder: ",
    ]

    /// The exact action the host asks about, without a prefix the title repeats.
    static func requestedAction(toolName: String, summary: String) -> String {
        let trimmed = summary.trimmingCharacters(in: .whitespacesAndNewlines)
        if let prefix = actionPrefixes[toolName], trimmed.hasPrefix(prefix) {
            let rest = trimmed.dropFirst(prefix.count).trimmingCharacters(in: .whitespacesAndNewlines)
            if !rest.isEmpty { return rest }
        }
        return trimmed.isEmpty ? String(localized: "Review requested action") : trimmed
    }

    /// The card's title: the requested action as a plain question.
    static func headline(toolName: String, kind: AidenApprovalKind, summary: String) -> String {
        switch toolName {
        case "schedule_task": return String(localized: "Save this scheduled task?")
        case "edit_automation": return String(localized: "Change this automation?")
        default: break
        }
        guard kind == .action else { return title(for: kind) }
        switch toolName {
        case "run_command", "bash":
            return String(localized: "Run this command?")
        case "edit_file", "edit":
            return fileName(toolName: toolName, summary: summary).map { String(localized: "Edit \($0)?") }
                ?? String(localized: "Edit files?")
        case "write_file", "write":
            return fileName(toolName: toolName, summary: summary).map { String(localized: "Write \($0)?") }
                ?? String(localized: "Write a file?")
        case "delete_file": return String(localized: "Delete files?")
        case "move_file": return String(localized: "Move files?")
        case "read_file", "read": return String(localized: "Read a file?")
        case "ls": return String(localized: "List a folder?")
        case "grep", "find": return String(localized: "Search files?")
        case "web_fetch": return String(localized: "Open a web page?")
        case "generate_image": return String(localized: "Generate an image?")
        case "share_image": return String(localized: "Share this image in the chat?")
        default: return title(for: kind)
        }
    }

    /// The SF Symbol in the card's icon tile.
    static func symbol(toolName: String, kind: AidenApprovalKind) -> String {
        guard kind == .action else { return "calendar.badge.clock" }
        switch toolName {
        case "run_command", "bash": return "terminal"
        case "edit_file", "edit": return "pencil"
        case "write_file", "write": return "doc.badge.plus"
        default: return "lock.shield"
        }
    }

    /// A short file name for the title, only when the host summary names one path.
    private static func fileName(toolName: String, summary: String) -> String? {
        guard let prefix = actionPrefixes[toolName],
            summary.trimmingCharacters(in: .whitespacesAndNewlines).hasPrefix(prefix)
        else { return nil }
        let path = requestedAction(toolName: toolName, summary: summary)
        guard !path.contains(where: \.isNewline),
            let name = path.split(separator: "/").last.map(String.init),
            !name.isEmpty, name.count <= 60
        else { return nil }
        return name
    }
}

/// Contract revision 39: what the structured scheduled-task approval card says.
/// It matches the desktop card: the action as a question, what runs and when,
/// where and with what access, the instructions or script, and a note when the
/// task will not run on its own.
struct AidenScheduleCardPresentation: Equatable {
    /// One fact in the card's grouped list, read as one element ("Access, Full access").
    struct Row: Equatable, Identifiable {
        let label: String
        let value: String
        let symbol: String
        var isWarning = false

        var id: String { label }
        var accessibilityLabel: String { "\(label), \(value)" }
    }

    enum Note: Equatable {
        case schedulerOff
        case paused

        var text: String {
            switch self {
            case .schedulerOff:
                String(
                    localized:
                        "Scheduling is off. This task will be saved but will not run automatically until you enable scheduling."
                )
            case .paused:
                String(localized: "This task stays paused.")
            }
        }

        var symbol: String {
            switch self {
            case .schedulerOff: "exclamationmark.triangle"
            case .paused: "pause.circle"
            }
        }

        var isWarning: Bool { self == .schedulerOff }
    }

    static let footnote = String(
        localized: "Scheduled work runs on your computer while Aiden is open and the computer is awake.")
    static let truncatedNote = String(localized: "Shortened to fit. The full text is on your computer.")

    let title: String
    let name: String
    let cadence: String
    /// "tomorrow at 9:00 AM", shown after "Next run" only while the task runs on its own.
    let nextRun: String?
    let runsIn: Row
    let access: Row
    /// "Model" for instructions (omitted when the host names neither part), or "Runs: Script".
    let model: Row?
    let notifications: Row
    let timeZone: Row
    /// "Instructions" or "Script", with the text the task runs.
    let contentTitle: String
    let content: String?
    let contentIsScript: Bool
    let isTruncated: Bool
    let note: Note?

    var isFullAccess: Bool { access.isWarning }
    var rows: [Row] { [runsIn, access] + (model.map { [$0] } ?? []) + [notifications, timeZone] }

    init(
        _ schedule: AidenApprovalSchedule,
        now: Date = Date(),
        calendar: Calendar = .current,
        locale: Locale = .current
    ) {
        title = Self.title(for: schedule.action)
        name = schedule.name
        cadence = schedule.cadence
        // The task's state once approved: a resume runs again and a pause stops,
        // as the Mac sends it, whatever `enabled` says.
        let enabledOnceApproved = schedule.action == .resume || (schedule.action != .pause && schedule.enabled)
        // The host sends a next run only for a task that will start on its own;
        // the card holds to that rule even if one arrives anyway.
        let runsOnItsOwn = enabledOnceApproved && schedule.schedulerEnabled && schedule.action != .remove
        nextRun =
            runsOnItsOwn
            ? schedule.nextRun.map { Self.nextRunText($0, now: now, calendar: calendar, locale: locale) }
            : nil
        runsIn = Self.runsIn(schedule)
        let full = schedule.permission == .full
        access = Row(
            label: String(localized: "Access"),
            value: full ? String(localized: "Full access") : String(localized: "Read-only"),
            symbol: full ? "exclamationmark.shield" : "checkmark.shield",
            isWarning: full
        )
        switch schedule.mode {
        case .script:
            model = Row(label: String(localized: "Runs"), value: String(localized: "Script"), symbol: "terminal")
        case .llm:
            let parts = [schedule.providerName, schedule.modelName].compactMap { $0 }
            model =
                parts.isEmpty
                ? nil : Row(label: String(localized: "Model"), value: parts.joined(separator: " · "), symbol: "cpu")
        }
        notifications = Row(
            label: String(localized: "Notifications"),
            value: schedule.notify ? String(localized: "On") : String(localized: "Off"),
            symbol: schedule.notify ? "bell" : "bell.slash"
        )
        timeZone = Row(label: String(localized: "Time zone"), value: schedule.timezone, symbol: "globe")
        contentIsScript = schedule.mode == .script
        contentTitle = contentIsScript ? String(localized: "Script") : String(localized: "Instructions")
        content = contentIsScript ? schedule.script : schedule.prompt
        isTruncated = schedule.truncated && content != nil
        if !schedule.schedulerEnabled {
            note = .schedulerOff
        } else if !enabledOnceApproved && schedule.action != .remove && schedule.action != .pause {
            // A pause says so in its question.
            note = .paused
        } else {
            note = nil
        }
    }

    /// The card's question, by what approving would do.
    static func title(for action: AidenApprovalSchedule.Action) -> String {
        switch action {
        case .create: String(localized: "Save this scheduled task?")
        case .update: String(localized: "Update this scheduled task?")
        case .pause: String(localized: "Pause this scheduled task?")
        case .resume: String(localized: "Resume this scheduled task?")
        case .remove: String(localized: "Delete this scheduled task?")
        case .runNow: String(localized: "Run this scheduled task now?")
        }
    }

    /// Where the task runs: its project, else its connectors, else anywhere on
    /// the computer for Full access (the host's global scope), else no project.
    static func runsIn(_ schedule: AidenApprovalSchedule) -> Row {
        let label = String(localized: "Runs in")
        if let workspaceName = schedule.workspaceName {
            return Row(label: label, value: workspaceName, symbol: "folder")
        }
        if !schedule.connectors.isEmpty {
            return Row(label: label, value: schedule.connectors.joined(separator: ", "), symbol: "powerplug")
        }
        if schedule.permission == .full {
            return Row(label: label, value: String(localized: "Anywhere on your computer"), symbol: "desktopcomputer")
        }
        return Row(label: label, value: String(localized: "No project"), symbol: "folder")
    }

    /// "today at 9:00 AM", "tomorrow at 9:00 AM", or "Thu, Oct 23 at 9:00 AM",
    /// in this phone's time zone.
    static func nextRunText(_ date: Date, now: Date, calendar: Calendar, locale: Locale) -> String {
        var style = Date.FormatStyle(locale: locale, calendar: calendar, timeZone: calendar.timeZone)
        let time = date.formatted(style.hour().minute())
        let days =
            calendar.dateComponents(
                [.day], from: calendar.startOfDay(for: now), to: calendar.startOfDay(for: date)
            ).day ?? .min
        switch days {
        case 0: return String(localized: "today at \(time)")
        case 1: return String(localized: "tomorrow at \(time)")
        default:
            style = style.weekday(.abbreviated).month(.abbreviated).day()
            if calendar.component(.year, from: date) != calendar.component(.year, from: now) {
                style = style.year()
            }
            return String(localized: "\(date.formatted(style)) at \(time)")
        }
    }
}

enum AidenPendingApprovalResolution {
    static func resolve(
        _ approval: AidenStreamPendingApproval?,
        streamId: String,
        chatId: String,
        capabilities: AidenApprovalCapabilities = .unrestricted,
        now: Date = Date()
    ) -> AidenPendingApproval? {
        guard let approval,
            approval.streamId == streamId,
            approval.chatId == chatId,
            approval.expiresAt > now
        else { return nil }
        let kind = AidenApprovalKind(toolName: approval.toolName)
        let hasRequiredWriteCapability = kind != .scheduledTask || capabilities.canWriteSchedules
        let canAllow = approval.canAllow && capabilities.canRespond && hasRequiredWriteCapability
        return AidenPendingApproval(
            id: approval.approvalId,
            summary: approval.summary,
            expiresAt: approval.expiresAt,
            kind: kind,
            canRespond: capabilities.canRespond,
            hasRequiredWriteCapability: hasRequiredWriteCapability,
            hostCanAllow: approval.canAllow,
            canAllow: canAllow,
            scopes: canAllow && kind == .action ? AidenApprovalScope.offered(approval.scopes) : [.once],
            toolName: approval.toolName,
            schedule: AidenApprovalSchedule.card(approval.schedule, toolName: approval.toolName),
            card: approval.card
        )
    }
}

/// Aiden On The Go pending question prompt. The card binds to the exact
/// prompt/stream/chat identity from the Mac-owned snapshot.
struct AidenPendingQuestion: Identifiable, Equatable, Sendable {
    let id: String
    let questions: [AidenRemoteQuestion]
    let expiresAt: Date
    let canRespond: Bool
}

enum AidenPendingQuestionResolution {
    static func resolve(
        _ question: AidenStreamPendingQuestion?,
        streamId: String,
        chatId: String,
        canRespond: Bool = true,
        now: Date = Date()
    ) -> AidenPendingQuestion? {
        guard let question,
            question.streamId == streamId,
            question.chatId == chatId,
            question.expiresAt > now
        else { return nil }
        return AidenPendingQuestion(
            id: question.promptId,
            questions: question.questions,
            expiresAt: question.expiresAt,
            canRespond: canRespond
        )
    }
}

/// Owns all question drafts while the composer displays one page at a time.
struct AidenQuestionComposerDraft {
    private(set) var activeIndex = 0
    var selections: [Int: Set<String>] = [:]
    var customAnswers: [Int: String] = [:]
    var customOpen: Set<Int> = []

    init() {}

    /// Starts with the options the agent recommends already selected.
    init(questions: [AidenRemoteQuestion]) {
        selections = AidenQuestionAnswerDraft.recommendedSelections(for: questions)
    }

    mutating func move(to index: Int, questions: [AidenRemoteQuestion]) {
        guard questions.indices.contains(index) else { return }
        activeIndex = index
    }

    mutating func toggle(_ label: String, questions: [AidenRemoteQuestion]) {
        guard questions.indices.contains(activeIndex) else { return }
        selections = AidenQuestionAnswerDraft.toggled(
            selections: selections, questionIndex: activeIndex, label: label,
            multiSelect: questions[activeIndex].multiSelect
        )
    }

    func answers(for questions: [AidenRemoteQuestion]) -> [AidenQuestionAnswer] {
        AidenQuestionAnswerDraft.answers(for: questions, selections: selections, customAnswers: customAnswers)
    }
}

/// Builds the wire answers from the card's selection state. A non-empty custom
/// draft wins over option selections for that question; questions left
/// unaddressed are omitted so the host records them as skipped.
enum AidenQuestionAnswerDraft {
    /// The agent marks a recommended option by ending its label with
    /// "(Recommended)". The full label stays the wire answer; the card shows
    /// `text` with a separate tag. Desktop parity: parseRecommendedOptionLabel.
    static func recommendedLabel(_ label: String) -> (text: String, recommended: Bool) {
        guard
            let marker = label.range(
                of: "(recommended)", options: [.caseInsensitive, .anchored, .backwards]
            )
        else { return (label, false) }
        let text = String(label[..<marker.lowerBound]).trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? (label, false) : (text, true)
    }

    /// Starting selections: the first recommended option of a single choice,
    /// or every recommended option of a multi-select.
    static func recommendedSelections(for questions: [AidenRemoteQuestion]) -> [Int: Set<String>] {
        var selections: [Int: Set<String>] = [:]
        for (index, question) in questions.enumerated() {
            let marked = question.options.map(\.label).filter { recommendedLabel($0).recommended }
            guard let first = marked.first else { continue }
            selections[index] = question.multiSelect ? Set(marked) : [first]
        }
        return selections
    }

    static func answers(
        for questions: [AidenRemoteQuestion],
        selections: [Int: Set<String>],
        customAnswers: [Int: String]
    ) -> [AidenQuestionAnswer] {
        var answers: [AidenQuestionAnswer] = []
        for (index, question) in questions.enumerated() {
            let custom = (customAnswers[index] ?? "")
                .trimmingCharacters(in: .whitespacesAndNewlines)
            if !custom.isEmpty {
                answers.append(.custom(questionIndex: index, answer: custom))
                continue
            }
            let selected = selections[index] ?? []
            let ordered = question.options.map(\.label).filter { selected.contains($0) }
            guard !ordered.isEmpty else { continue }
            if question.multiSelect {
                answers.append(.multi(questionIndex: index, selected: ordered))
            } else if let first = ordered.first {
                answers.append(.option(questionIndex: index, answer: first))
            }
        }
        return answers
    }

    /// Toggling a label keeps multi-select selections and replaces
    /// single-select ones; clearing every selection drops the answer.
    static func toggled(
        selections: [Int: Set<String>],
        questionIndex: Int,
        label: String,
        multiSelect: Bool
    ) -> [Int: Set<String>] {
        var next = selections
        var current = next[questionIndex] ?? []
        if current.contains(label) {
            current.remove(label)
        } else if multiSelect {
            current.insert(label)
        } else {
            current = [label]
        }
        next[questionIndex] = current.isEmpty ? nil : current
        return next
    }
}

struct AidenLiveTool: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    var status: String?
}

/// Quiet Open Chat policy: while a conversation is on screen, its ambient
/// surfaces (Live Activity, progress notifications) stay quiet — the user is
/// already watching the live transcript. Blocking kinds that need attention
/// (approvals, questions, errors) and terminal cleanup always publish.
enum AidenQuietOpenChat {
    /// Stream-state updates that merely report progress churn are suppressed
    /// while the chat is foregrounded; waiting/terminal states always publish.
    static func publishesStatus(
        _ state: AidenStreamState,
        isChatForegrounded: Bool
    ) -> Bool {
        guard isChatForegrounded else { return true }
        switch state {
        case .queued, .reconciling, .running:
            return false
        case .waitingForApproval, .done, .cancelled, .error, .interrupted:
            return true
        }
    }

    /// Token/tool progress events are ambient churn — suppressed while the
    /// chat is foregrounded.
    static func publishesAmbientProgress(isChatForegrounded: Bool) -> Bool {
        !isChatForegrounded
    }
}

// MARK: - Contract revision 24: foreign runs

/// How a prompt on a foreign run was resolved by another surface (the Mac
/// or another device) before this phone answered it.
struct AidenForeignRunResolution: Equatable, Sendable {
    enum Prompt: Equatable, Sendable {
        case approval(AidenApprovalDecision?)
        case question(String?)
    }

    let prompt: Prompt
    let resolvedAt: Date?

    /// The transient caption the losing phone shows under the composer.
    var notice: String {
        switch prompt {
        case .approval(.allow?):
            String(localized: "Answered on your computer: allowed")
        case .approval(.deny?):
            String(localized: "Answered on your computer: denied")
        case .question("expired"):
            String(localized: "Question expired on your computer")
        case .approval(nil), .question:
            String(localized: "Answered on your computer")
        }
    }

    /// A first-responder-wins loser envelope (`409 approval_resolved` or
    /// `409 question_already_resolved`), or nil for any other failure.
    static func loser(from error: Error) -> Self? {
        guard case .server(let statusCode, let body) = error as? AidenRemoteClientError,
            statusCode == 409
        else { return nil }
        switch body.code.rawValue {
        case "approval_resolved":
            return Self(
                prompt: .approval(body.details?.decision.flatMap(AidenApprovalDecision.init(rawValue:))),
                resolvedAt: body.details?.resolvedAt
            )
        case "question_already_resolved":
            return Self(prompt: .question(body.details?.outcome), resolvedAt: body.details?.resolvedAt)
        default:
            return nil
        }
    }
}

/// Contract revision 24: the phone's live projection of a run it did not
/// start (on the Mac or from the scheduler). It is a pure reducer
/// over `AidenRemoteRunEvent`, so attaching mid-run, gap snapshots, and
/// first-responder-wins resolutions are testable without a network.
struct AidenForeignRunProjection: Equatable, Sendable {
    enum Effect: Equatable, Sendable {
        case textAppended(String)
        case reasoning
        case toolStarted(String)
        case toolFinished
        case approvalRequired(String)
        case questionRequired(String)
        case answeredElsewhere(AidenForeignRunResolution)
        /// The transcript must be re-read from the chat (gap or reset).
        case reconcile
        case ended(AidenRemoteRunEndState)
    }

    let runId: String
    private(set) var lastSequence = 0
    private(set) var liveText = ""
    private(set) var reasoning = ""
    private(set) var tools: [AidenLiveTool] = []
    private(set) var timeline: AidenGenerationTimeline?
    private(set) var state: AidenStreamState = .running
    private(set) var approvals: [AidenRemoteRunApproval] = []
    private(set) var questions: [AidenRemoteRunQuestion] = []
    private(set) var endState: AidenRemoteRunEndState?
    private var locallyAnswered: Set<String> = []

    init(runId: String) {
        self.runId = runId
    }

    var isEnded: Bool { endState != nil }
    var pendingApproval: AidenRemoteRunApproval? { approvals.first }
    var pendingQuestion: AidenRemoteRunQuestion? { questions.first }

    /// This phone answered `promptId`; its later resolution is not "elsewhere".
    mutating func markAnsweredLocally(_ promptId: String) {
        locallyAnswered.insert(promptId)
        approvals.removeAll { $0.approvalId == promptId }
        questions.removeAll { $0.promptId == promptId }
        refreshWaitingState()
    }

    /// This phone's answer to `promptId` was not confirmed. Nothing is resent,
    /// but a later authoritative snapshot that still lists the prompt restores it.
    mutating func answerUnconfirmed(_ promptId: String) {
        locallyAnswered.remove(promptId)
    }

    mutating func apply(_ event: AidenRemoteRunEvent) -> [Effect] {
        guard event.runId == runId, !isEnded else { return [] }
        if case .snapshot = event.kind {
            // A gap snapshot rewinds the cursor to nextSequence - 1.
        } else if case .ended = event.kind {
            guard event.sequence >= lastSequence else { return [] }
        } else {
            guard event.sequence > lastSequence else { return [] }
        }
        lastSequence = event.sequence
        switch event.kind {
        case .started:
            state = .running
            return []
        case .content(let content):
            return applyContent(content)
        case .approvalRequired(let approval):
            guard !approvals.contains(where: { $0.approvalId == approval.approvalId }) else { return [] }
            approvals.append(approval)
            state = .waitingForApproval
            return [.approvalRequired(approval.approvalId)]
        case .approvalResolved(let approvalId, let decision):
            let wasPending = approvals.contains { $0.approvalId == approvalId }
            approvals.removeAll { $0.approvalId == approvalId }
            refreshWaitingState()
            guard wasPending, !locallyAnswered.contains(approvalId) else { return [] }
            return [.answeredElsewhere(.init(prompt: .approval(decision), resolvedAt: event.timestamp))]
        case .questionRequired(let question):
            guard !questions.contains(where: { $0.promptId == question.promptId }) else { return [] }
            questions.append(question)
            state = .waitingForApproval
            return [.questionRequired(question.promptId)]
        case .questionResolved(let promptId, let outcome):
            let wasPending = questions.contains { $0.promptId == promptId }
            questions.removeAll { $0.promptId == promptId }
            refreshWaitingState()
            guard wasPending, !locallyAnswered.contains(promptId) else { return [] }
            return [.answeredElsewhere(.init(prompt: .question(outcome), resolvedAt: event.timestamp))]
        case .snapshot(let snapshot):
            liveText = snapshot.replyText ?? ""
            reasoning = snapshot.replyReasoning ?? ""
            tools = []
            timeline = snapshot.timeline
            approvals = snapshot.approvals.filter { !locallyAnswered.contains($0.approvalId) }
            questions = snapshot.questions.filter { !locallyAnswered.contains($0.promptId) }
            let hasCheckpoint = snapshot.replyText != nil || snapshot.replyReasoning != nil || snapshot.timeline != nil
            state = snapshot.state == "working" && hasCheckpoint ? .running : .reconciling
            refreshWaitingState()
            return [.reconcile]
        case .ended(_, let endState):
            self.endState = endState
            approvals = []
            questions = []
            state =
                switch endState {
                case .done: .done
                case .failed: .error
                case .cancelled: .cancelled
                }
            return [.ended(endState)]
        }
    }

    private mutating func applyContent(_ event: AidenRemoteStreamEvent) -> [Effect] {
        guard event.shouldApply, let payload = event.payload else { return [] }
        switch event.type {
        case .status:
            if let raw = payload.state, let next = AidenStreamState(rawValue: raw), !next.isTerminal {
                state =
                    next == .waitingForApproval || approvals.isEmpty && questions.isEmpty
                    ? next : .waitingForApproval
            }
            return []
        case .textDelta:
            let text = payload.text ?? ""
            liveText += text
            if approvals.isEmpty, questions.isEmpty { state = .running }
            return [.textAppended(text)]
        case .reasoningDelta:
            reasoning += payload.text ?? ""
            return [.reasoning]
        case .timeline:
            timeline = payload.timeline
            return []
        case .toolStarted:
            guard let id = payload.toolId, let name = payload.name else { return [] }
            tools.append(AidenLiveTool(id: id, name: name, status: nil))
            return [.toolStarted(name)]
        case .toolFinished:
            if let id = payload.toolId, let index = tools.firstIndex(where: { $0.id == id }) {
                tools[index].status = payload.status
            }
            return [.toolFinished]
        case .done, .error, .cancelled:
            // `run.ended` follows with the same sequence and closes the run;
            // the content terminal only settles the visible state early.
            approvals = []
            questions = []
            state = event.type == .done ? .done : event.type == .cancelled ? .cancelled : .error
            return []
        default:
            return []
        }
    }

    private mutating func refreshWaitingState() {
        if !approvals.isEmpty || !questions.isEmpty {
            state = .waitingForApproval
        } else if state == .waitingForApproval {
            state = .running
        }
    }
}

/// Client-side transcript windowing over `chat-messages-window-v1`. The chat
/// screen holds the newest page plus any earlier pages the reader asked for;
/// these rules decide how a fetched page combines with what is on screen.
enum AidenTranscriptWindowing {
    static let pageSize = AidenChatMessagesWindow.defaultLimit

    struct Presentation: Equatable {
        var messages: [AidenChatMessage]
        var hasOlder: Bool
    }

    /// Replace the transcript with the newest window, as on open or after a
    /// `revision_conflict`.
    static func latest(_ window: AidenChatMessagesWindow) -> Presentation {
        Presentation(messages: window.messages, hasOlder: window.hasOlder)
    }

    /// Fold a refreshed newest window into the transcript on screen. When the
    /// window overlaps it, earlier pages the reader already loaded are kept in
    /// front of it; otherwise the window replaces the transcript. Optimistic
    /// and stale messages after the overlap point give way to the window.
    static func mergingLatest(
        _ window: AidenChatMessagesWindow,
        into current: [AidenChatMessage],
        currentHasOlder: Bool
    ) -> Presentation {
        guard window.hasOlder, let first = window.messages.first,
            let overlap = current.firstIndex(where: { $0.id == first.id }),
            overlap > 0
        else {
            return latest(window)
        }
        let windowIDs = Set(window.messages.map(\.id))
        let earlier = current[..<overlap].filter { !windowIDs.contains($0.id) }
        return Presentation(messages: earlier + window.messages, hasOlder: currentHasOlder)
    }

    /// Put an earlier page in front of the transcript on screen.
    static func prepending(
        _ page: AidenChatMessagesWindow,
        to current: [AidenChatMessage]
    ) -> Presentation {
        let presentIDs = Set(current.map(\.id))
        let earlier = page.messages.filter { !presentIDs.contains($0.id) }
        return Presentation(messages: earlier + current, hasOlder: page.hasOlder)
    }

    /// The cursor for the next earlier page: the oldest message the Mac
    /// issued. Optimistic local messages never reach the server.
    static func earlierCursor(in messages: [AidenChatMessage]) -> String? {
        messages.first { !$0.id.hasPrefix("local-") }?.id
    }
}
// Inert descriptors share the desktop vocabulary. No model-authored view tree,
// URLs, credentials or action callbacks are interpreted by native clients.
private let aidenControlIDs: Set<String> = [
    "appearance.mode", "appearance.chatWidth", "appearance.reduceMotion", "memory.enabled", "memory.workspace",
    "webSearch.enabled", "skills.enabled",
]
private func aidenControlToken(_ value: String) -> Bool {
    !value.isEmpty && value.utf8.count <= 128
        && value.utf8.allSatisfy {
            (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || $0 == 45 || $0 == 95
        }
}
struct AidenAppControlPanel: Codable, Identifiable, Equatable, Sendable {
    let version: Int
    let id: String
    let topic: String
    let fallback: String
    let workspaceId: String?
    var isWireSafe: Bool {
        version == 1 && aidenControlToken(id) && ["appearance", "memory", "web-search", "skills"].contains(topic)
            && fallback.utf16.count <= 500 && (workspaceId.map(aidenControlToken) ?? true)
    }
}
enum AidenAppControlValue: Codable, Equatable, Sendable {
    case boolean(Bool)
    case text(String)
    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer()
        if let boolean = try? value.decode(Bool.self) {
            self = .boolean(boolean)
        } else {
            self = .text(try value.decode(String.self))
        }
    }
    func encode(to encoder: Encoder) throws {
        var value = encoder.singleValueContainer()
        switch self {
        case .boolean(let flag): try value.encode(flag)
        case .text(let text): try value.encode(text)
        }
    }
    var label: String {
        switch self {
        case .boolean(let flag): return flag ? "On" : "Off"
        case .text(let text): return text
        }
    }
}
struct AidenAppControlOption: Codable, Equatable, Sendable {
    let value: String
    let label: String
}
struct AidenAppControlRow: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let label: String
    let description: String
    let scope: String
    let value: AidenAppControlValue
    let revision: String
    let options: [AidenAppControlOption]?
    let disabledReason: String?
    var isWireSafe: Bool {
        aidenControlIDs.contains(id) && aidenControlToken(revision) && !label.isEmpty && label.utf16.count <= 120
            && description.utf16.count <= 500 && scope.utf16.count <= 256 && value.label.utf16.count <= 80
            && (disabledReason?.utf16.count ?? 0) <= 500 && (options?.count ?? 0) <= 50
            && (options?.allSatisfy { !$0.value.isEmpty && $0.value.utf16.count <= 80 && $0.label.utf16.count <= 120 }
                ?? true)
    }
}
struct AidenAppControlSnapshot: Codable, Equatable, Sendable {
    let version: Int
    let title: String
    let target: String
    let policy: String
    let rows: [AidenAppControlRow]
    var isWireSafe: Bool {
        version == 1 && !title.isEmpty && title.utf16.count <= 120 && !target.isEmpty && target.utf16.count <= 256
            && ["disabled", "ask", "safe"].contains(policy) && rows.count <= 8 && rows.allSatisfy(\.isWireSafe)
            && Set(rows.map(\.id)).count == rows.count
    }
}
struct AidenAppControlOperation: Codable, Equatable, Sendable {
    let control: String
    let value: AidenAppControlValue
    let expectedRevision: String
    let operationId: String
    var isWireSafe: Bool {
        aidenControlIDs.contains(control) && aidenControlToken(expectedRevision) && aidenControlToken(operationId)
            && value.label.utf16.count <= 80
    }
}
struct AidenAppControlReceipt: Codable, Equatable, Sendable {
    let status: String
    let operationId: String
    let control: String
    let value: AidenAppControlValue
    let scope: String
    let effective: String
    let warning: String?
    var isWireSafe: Bool {
        ["applied", "already_set", "outcome_unknown"].contains(status) && aidenControlToken(operationId)
            && aidenControlIDs.contains(control) && value.label.utf16.count <= 80 && scope.utf16.count <= 256
            && ["now", "next_turn", "next_session", "after_preview"].contains(effective)
            && (warning?.utf16.count ?? 0) <= 500
    }
}

/// Foreground cards share authoritative reads; descriptors are never effects.
@MainActor @Observable final class AidenAppControlCache {
    private(set) var snapshots: [String: AidenAppControlSnapshot] = [:]
    @ObservationIgnored private var tracked: [String: AidenAppControlPanel] = [:]
    @ObservationIgnored private var generation: UInt64 = 0
    @ObservationIgnored private var readSerial: UInt64 = 0
    @ObservationIgnored private var reads: [String: UInt64] = [:]
    private func beginRead(_ panel: AidenAppControlPanel) -> UInt64 {
        readSerial &+= 1
        reads[panel.id] = readSerial
        return readSerial
    }
    private func isCurrent(_ panel: AidenAppControlPanel, epoch: UInt64, token: UInt64) -> Bool {
        epoch == generation && tracked[panel.id] == panel && reads[panel.id] == token
    }
    func load(_ panel: AidenAppControlPanel, read: (AidenAppControlPanel) async throws -> AidenAppControlSnapshot)
        async throws -> AidenAppControlSnapshot
    {
        guard tracked[panel.id] != nil || tracked.count < 16 else { throw AidenRemoteClientError.invalidResponse }
        tracked[panel.id] = panel
        let epoch = generation
        let token = beginRead(panel)
        do {
            let value = try await read(panel)
            try Task.checkCancellation()
            guard isCurrent(panel, epoch: epoch, token: token) else { throw CancellationError() }
            snapshots[panel.id] = value
            return value
        } catch {
            if isCurrent(panel, epoch: epoch, token: token) { snapshots.removeValue(forKey: panel.id) }
            throw error
        }
    }
    func remove(_ panel: AidenAppControlPanel) {
        tracked.removeValue(forKey: panel.id)
        reads.removeValue(forKey: panel.id)
        snapshots.removeValue(forKey: panel.id)
    }
    func clearSnapshots() {
        generation &+= 1
        snapshots.removeAll()
    }
    func refresh(read: (AidenAppControlPanel) async throws -> AidenAppControlSnapshot) async {
        generation &+= 1
        let epoch = generation
        for panel in Array(tracked.values) {
            guard epoch == generation, !Task.isCancelled else { return }
            guard tracked[panel.id] == panel else { continue }
            let token = beginRead(panel)
            do {
                let value = try await read(panel)
                guard epoch == generation, !Task.isCancelled else { return }
                if isCurrent(panel, epoch: epoch, token: token) { snapshots[panel.id] = value }
            } catch {
                guard epoch == generation, !Task.isCancelled else { return }
                if isCurrent(panel, epoch: epoch, token: token) { snapshots.removeValue(forKey: panel.id) }
            }
        }
    }
}

// MARK: - App Proposals (Contract Revision 75)

private let aidenProposalKinds: Set<String> = [
    "mcp.save", "mcp.remove", "mcp.enable",
    "provider.save", "provider.remove", "provider.settings",
    "workspace.add", "workspace.remove", "workspace.worktree_create", "workspace.worktree_remove",
    "workspace.toggle_mcp",
    "bot.create", "bot.mcp_grant",
    "skill.propose", "agent.propose", "hook.propose",
    "system.spending", "system.shortcut", "system.web_search", "system.update_restart",
]

private let aidenProposalStatuses: Set<String> = ["pending", "approved", "declined", "cancelled", "failed"]

private func aidenProposalDigestValid(_ value: String) -> Bool {
    value.count == 64 && value.utf8.allSatisfy { ($0 >= 48 && $0 <= 57) || ($0 >= 97 && $0 <= 102) }
}

private func aidenProposalScopeTokenValid(_ value: String) -> Bool {
    !value.isEmpty && value.utf8.count <= 64
        && value.utf8.allSatisfy {
            ($0 >= 48 && $0 <= 57) || ($0 >= 65 && $0 <= 90) || ($0 >= 97 && $0 <= 122) || $0 == 95 || $0 == 45
        }
}

private func aidenProposalSecretKeyValid(_ value: String) -> Bool {
    !value.isEmpty && value.utf8.count <= 64 && value != "__proto__" && value != "constructor" && value != "prototype"
        && value.utf8.allSatisfy {
            ($0 >= 48 && $0 <= 57) || ($0 >= 65 && $0 <= 90) || ($0 >= 97 && $0 <= 122) || $0 == 95 || $0 == 45
                || $0 == 46 || $0 == 58
        }
}

struct AidenAppProposalRef: Codable, Identifiable, Equatable, Sendable {
    let version: Int
    let id: String
    let kind: String
    let title: String
    let summary: String
    let fallback: String

    var isWireSafe: Bool {
        version == 1
            && aidenControlToken(id)
            && aidenProposalKinds.contains(kind)
            && !title.isEmpty && title.utf16.count <= 200
            && summary.utf16.count <= 600
            && fallback.utf16.count <= 600
    }
}

struct AidenAppProposalDetailRow: Codable, Equatable, Sendable {
    let label: String
    let value: String
    let monospace: Bool?
    let multiline: Bool?

    var isWireSafe: Bool {
        !label.isEmpty && label.utf16.count <= 120 && value.utf16.count <= 36_000
    }
}

struct AidenAppProposalScopeOption: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let label: String
    let description: String?
    let digest: String

    var isWireSafe: Bool {
        aidenProposalScopeTokenValid(id)
            && !label.isEmpty && label.utf16.count <= 160
            && (description?.utf16.count ?? 0) <= 500
            && aidenProposalDigestValid(digest)
    }
}

struct AidenAppProposalSecretField: Codable, Identifiable, Equatable, Sendable {
    let key: String
    let label: String
    let description: String?
    let required: Bool?
    let placeholder: String?

    var id: String { key }
    var isWireSafe: Bool {
        aidenProposalSecretKeyValid(key)
            && !label.isEmpty && label.utf16.count <= 160
            && (description?.utf16.count ?? 0) <= 500
            && (placeholder?.utf16.count ?? 0) <= 160
    }
}

struct AidenAppProposalView: Codable, Identifiable, Equatable, Sendable {
    let version: Int
    let id: String
    let chatId: String
    let workspaceId: String?
    let kind: String
    let status: String
    let title: String
    let summary: String
    let details: [AidenAppProposalDetailRow]
    let warnings: [String]?
    let digest: String
    let scopeOptions: [AidenAppProposalScopeOption]?
    let defaultScopeId: String?
    let secretFields: [AidenAppProposalSecretField]?
    let oauthServerId: String?
    let approveLabel: String?
    let createdAt: Int64
    let settledAt: Int64?
    let outcomeMessage: String?
    let remoteSupported: Bool?

    var isWireSafe: Bool {
        let scopeCount = scopeOptions?.count ?? 0
        let uniqueScopes = Set(scopeOptions?.map(\.id) ?? []).count == scopeCount
        let secretCount = secretFields?.count ?? 0
        let uniqueSecrets = Set(secretFields?.map(\.key) ?? []).count == secretCount
        return version == 1
            && aidenControlToken(id)
            && !chatId.isEmpty && chatId.utf16.count <= 128
            && (workspaceId == nil || workspaceId!.utf16.count <= 128)
            && aidenProposalKinds.contains(kind)
            && aidenProposalStatuses.contains(status)
            && !title.isEmpty && title.utf16.count <= 200
            && summary.utf16.count <= 600
            && details.count <= 32 && details.allSatisfy(\.isWireSafe)
            && (warnings?.count ?? 0) <= 16 && (warnings?.allSatisfy { $0.utf16.count <= 500 } ?? true)
            && aidenProposalDigestValid(digest)
            && scopeCount <= 8 && uniqueScopes && (scopeOptions?.allSatisfy(\.isWireSafe) ?? true)
            && (defaultScopeId == nil || aidenProposalScopeTokenValid(defaultScopeId!))
            && secretCount <= 8 && uniqueSecrets && (secretFields?.allSatisfy(\.isWireSafe) ?? true)
            && (oauthServerId == nil || oauthServerId!.utf16.count <= 128)
            && (approveLabel == nil || approveLabel!.utf16.count <= 80)
            && createdAt >= 0 && (settledAt == nil || settledAt! >= 0)
            && (outcomeMessage == nil || outcomeMessage!.utf16.count <= 1_000)
    }
}

struct AidenAppProposalDecision: Encodable, Equatable, Sendable {
    let decision: String
    let digest: String
    let scopeId: String?
    let secrets: [String: String]?

    var isWireSafe: Bool {
        let totalSecretChars = secrets?.values.reduce(0) { $0 + $1.utf16.count } ?? 0
        return (decision == "approve" || decision == "decline")
            && aidenProposalDigestValid(digest)
            && (scopeId == nil || aidenProposalScopeTokenValid(scopeId!))
            && (secrets?.count ?? 0) <= 8
            && totalSecretChars <= 24_576
            && (secrets?.allSatisfy { aidenProposalSecretKeyValid($0.key) && $0.value.utf16.count <= 16_384 } ?? true)
    }
}

@MainActor @Observable final class AidenAppProposalCache {
    private(set) var views: [String: AidenAppProposalView] = [:]
    @ObservationIgnored private var tracked: [String: AidenAppProposalRef] = [:]
    @ObservationIgnored private var generation: UInt64 = 0
    @ObservationIgnored private var readSerial: UInt64 = 0
    @ObservationIgnored private var reads: [String: UInt64] = [:]

    private func beginRead(_ ref: AidenAppProposalRef) -> UInt64 {
        readSerial &+= 1
        reads[ref.id] = readSerial
        return readSerial
    }

    private func isCurrent(_ ref: AidenAppProposalRef, epoch: UInt64, token: UInt64) -> Bool {
        epoch == generation && tracked[ref.id] == ref && reads[ref.id] == token
    }

    func load(_ ref: AidenAppProposalRef, read: (AidenAppProposalRef) async throws -> AidenAppProposalView) async throws
        -> AidenAppProposalView
    {
        guard tracked[ref.id] != nil || tracked.count < 24 else { throw AidenRemoteClientError.invalidResponse }
        tracked[ref.id] = ref
        let epoch = generation
        let token = beginRead(ref)
        do {
            let value = try await read(ref)
            try Task.checkCancellation()
            guard isCurrent(ref, epoch: epoch, token: token) else { throw CancellationError() }
            if views[ref.id] != value { views[ref.id] = value }
            return value
        } catch {
            if isCurrent(ref, epoch: epoch, token: token) { views.removeValue(forKey: ref.id) }
            throw error
        }
    }

    func update(_ view: AidenAppProposalView) {
        if tracked[view.id] != nil && views[view.id] != view {
            views[view.id] = view
        }
    }

    func remove(_ ref: AidenAppProposalRef) {
        tracked.removeValue(forKey: ref.id)
        reads.removeValue(forKey: ref.id)
        views.removeValue(forKey: ref.id)
    }

    func clearViews() {
        generation &+= 1
        if !views.isEmpty { views.removeAll() }
    }

    func refresh(read: (AidenAppProposalRef) async throws -> AidenAppProposalView) async {
        // Settled proposals are immutable on the host; only refresh missing or pending cards.
        let pendingRefs = tracked.values.filter { ref in
            guard let existing = views[ref.id] else { return true }
            return existing.status == "pending"
        }
        guard !pendingRefs.isEmpty else { return }
        generation &+= 1
        let epoch = generation
        for ref in pendingRefs {
            guard epoch == generation, !Task.isCancelled else { return }
            guard tracked[ref.id] == ref else { continue }
            let token = beginRead(ref)
            do {
                let value = try await read(ref)
                guard epoch == generation, !Task.isCancelled else { return }
                if isCurrent(ref, epoch: epoch, token: token), views[ref.id] != value {
                    views[ref.id] = value
                }
            } catch {
                guard epoch == generation, !Task.isCancelled else { return }
                if isCurrent(ref, epoch: epoch, token: token) { views.removeValue(forKey: ref.id) }
            }
        }
    }
}
