import Foundation

// Contract revision 72 (`live:voice`): the computer holds a Live call with its
// own Google credential. This phone sends 16 kHz microphone audio in 40 ms
// chunks and plays the 24 kHz replies the host relays, with captions for both
// sides. Every shape decodes strictly: an unknown field, another audio format
// or an unknown reason is refused rather than guessed at.

extension AidenRemoteCapability {
    /// Revision 72: the device may start Live voice calls through the host
    /// (`/live`). A Mac offers it only to phones, and only while it can hold a
    /// call; phones negotiate it with the other advertised opt-ins and fall back per-group on refusal
    /// so an older Mac does not reject the whole batch.
    static let liveVoice = Self(rawValue: "live:voice")
}

enum AidenLiveVoiceWire {
    static let inputSampleRate = 16_000
    static let outputSampleRate = 24_000
    /// The chunk and post sizes a host offers today; a session names its own.
    static let chunkMs = 40
    static let maxBytesPerPost = 12_800
    static let maxCaptionCharacters = 2_000
    static let maxAudioEventBytes = 96_000
    static let maxAudioEventCharacters = 128_000
    static let maxMessageCharacters = 240
    static let maxFrameBytes = 1_000_000
    /// Larger than any one event: a full audio event plus its JSON framing.
    static let maxSSEFrameBytes = 160 * 1_024

    static func isSessionId(_ value: String) -> Bool {
        let scalars = value.unicodeScalars
        guard value.hasPrefix("live_"), (21...69).contains(scalars.count) else { return false }
        return scalars.dropFirst(5).allSatisfy { scalar in
            scalar.isASCII && (CharacterSet.alphanumerics.contains(scalar) || scalar == "_" || scalar == "-")
        }
    }

    fileprivate static func rejectUnknownKeys(_ decoder: Decoder, allowed: Set<String>, label: String) throws {
        let keys = try decoder.container(keyedBy: AidenDynamicCodingKey.self).allKeys
        if keys.contains(where: { !allowed.contains($0.stringValue) }) {
            throw AidenRemoteContractError.unsafePayloadField(label)
        }
    }

    fileprivate static func text<Key: CodingKey>(
        _ values: KeyedDecodingContainer<Key>,
        _ key: Key,
        max: Int,
        label: String
    ) throws -> String {
        let value = try values.decode(String.self, forKey: key)
        guard !value.isEmpty, value.count <= max else { throw AidenRemoteContractError.unsafePayloadField(label) }
        return value
    }

    fileprivate static func positive<Key: CodingKey>(
        _ values: KeyedDecodingContainer<Key>,
        _ key: Key,
        label: String
    ) throws -> Int {
        let value = try values.decode(Int.self, forKey: key)
        guard value > 0 else { throw AidenRemoteContractError.unsafePayloadField(label) }
        return value
    }
}

/// Why a host can't hold a call right now. The host's own sentence is what the
/// phone shows; the reason only picks the icon and whether Settings can help.
enum AidenLiveVoiceUnavailableReason: String, Decodable, Equatable, Sendable {
    case disabled
    case missingGoogleCredential = "missing_google_credential"
    case googleOAuthUnsupported = "google_oauth_unsupported"
    case googleApiKeyInvalid = "google_api_key_invalid"
    case unavailable
}

/// `GET /live`.
enum AidenLiveVoiceStatus: Decodable, Equatable, Sendable {
    case available(camera: Bool, maxDurationSeconds: Int)
    case unavailable(reason: AidenLiveVoiceUnavailableReason, message: String)

    private enum CodingKeys: String, CodingKey { case available, camera, maxDurationSeconds, reason, message }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        if try values.decode(Bool.self, forKey: .available) {
            try AidenLiveVoiceWire.rejectUnknownKeys(
                decoder, allowed: ["available", "camera", "maxDurationSeconds"], label: "live.status")
            self = .available(
                camera: try values.decode(Bool.self, forKey: .camera),
                maxDurationSeconds: try AidenLiveVoiceWire.positive(
                    values, .maxDurationSeconds, label: "live.status.maxDurationSeconds")
            )
        } else {
            try AidenLiveVoiceWire.rejectUnknownKeys(
                decoder, allowed: ["available", "reason", "message"], label: "live.status")
            self = .unavailable(
                reason: try values.decode(AidenLiveVoiceUnavailableReason.self, forKey: .reason),
                message: try AidenLiveVoiceWire.text(
                    values, .message, max: AidenLiveVoiceWire.maxMessageCharacters, label: "live.status.message")
            )
        }
    }
}

/// `POST /live/sessions` (201).
struct AidenLiveVoiceSession: Decodable, Equatable, Sendable {
    let sessionId: String
    let chunkMs: Int
    let maxBytesPerPost: Int
    let camera: Bool
    let maxDurationSeconds: Int

    /// 16-bit mono at 16 kHz is 32 bytes a millisecond.
    var chunkBytes: Int { chunkMs * AidenLiveVoiceWire.inputSampleRate / 1_000 * 2 }

    init(sessionId: String, chunkMs: Int, maxBytesPerPost: Int, camera: Bool, maxDurationSeconds: Int) {
        self.sessionId = sessionId
        self.chunkMs = chunkMs
        self.maxBytesPerPost = maxBytesPerPost
        self.camera = camera
        self.maxDurationSeconds = maxDurationSeconds
    }

    private enum CodingKeys: String, CodingKey { case sessionId, input, output, camera, maxDurationSeconds }
    private enum FormatKeys: String, CodingKey { case encoding, sampleRate, channels, chunkMs, maxBytesPerPost }

    init(from decoder: Decoder) throws {
        try AidenLiveVoiceWire.rejectUnknownKeys(
            decoder, allowed: ["sessionId", "input", "output", "camera", "maxDurationSeconds"], label: "live.session")
        let values = try decoder.container(keyedBy: CodingKeys.self)
        sessionId = try values.decode(String.self, forKey: .sessionId)
        guard AidenLiveVoiceWire.isSessionId(sessionId) else {
            throw AidenRemoteContractError.unsafePayloadField("live.session.sessionId")
        }

        let input = try values.nestedContainer(keyedBy: FormatKeys.self, forKey: .input)
        try Self.requireFormat(
            input, keys: Set(input.allKeys.map(\.stringValue)), sampleRate: AidenLiveVoiceWire.inputSampleRate,
            extra: ["chunkMs", "maxBytesPerPost"])
        chunkMs = try AidenLiveVoiceWire.positive(input, .chunkMs, label: "live.session.input.chunkMs")
        maxBytesPerPost = try AidenLiveVoiceWire.positive(
            input, .maxBytesPerPost, label: "live.session.input.maxBytesPerPost")
        guard maxBytesPerPost % (chunkMs * 32) == 0 else {
            throw AidenRemoteContractError.unsafePayloadField("live.session.input.maxBytesPerPost")
        }

        let output = try values.nestedContainer(keyedBy: FormatKeys.self, forKey: .output)
        try Self.requireFormat(
            output, keys: Set(output.allKeys.map(\.stringValue)), sampleRate: AidenLiveVoiceWire.outputSampleRate,
            extra: [])

        camera = try values.decode(Bool.self, forKey: .camera)
        maxDurationSeconds = try AidenLiveVoiceWire.positive(
            values, .maxDurationSeconds, label: "live.session.maxDurationSeconds")
    }

    private static func requireFormat(
        _ values: KeyedDecodingContainer<FormatKeys>,
        keys: Set<String>,
        sampleRate: Int,
        extra: Set<String>
    ) throws {
        guard keys.isSubset(of: Set(["encoding", "sampleRate", "channels"]).union(extra)),
            try values.decode(String.self, forKey: .encoding) == "pcm_s16le",
            try values.decode(Int.self, forKey: .sampleRate) == sampleRate,
            try values.decode(Int.self, forKey: .channels) == 1
        else {
            throw AidenRemoteContractError.unsafePayloadField("live.session.format")
        }
    }
}

enum AidenLiveVoiceCaptionRole: String, Decodable, Equatable, Sendable {
    case user, model
}

/// Why the host ended a call.
enum AidenLiveVoiceEndReason: String, Decodable, Equatable, Sendable {
    case user, replaced
    case timeLimit = "time_limit"
    case idle, revoked
    case hostStopped = "host_stopped"
    case failed
}

/// One frame of `GET /live/sessions/{id}/events`.
enum AidenLiveVoiceEvent: Decodable, Equatable, Sendable {
    case ready
    /// 24 kHz mono 16-bit PCM to play now.
    case audio(Data)
    /// A later frame for the same line replaces it.
    case caption(line: Int, role: AidenLiveVoiceCaptionRole, text: String, isFinal: Bool)
    /// The person spoke over the reply: drop whatever is still queued to play.
    case interrupted
    case turnComplete
    case ended(reason: AidenLiveVoiceEndReason, message: String?)

    private enum CodingKeys: String, CodingKey { case type, data, line, role, text, final, reason, message }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        func only(_ keys: Set<String>) throws {
            try AidenLiveVoiceWire.rejectUnknownKeys(decoder, allowed: keys.union(["type"]), label: "live.event")
        }
        switch try values.decode(String.self, forKey: .type) {
        case "ready":
            try only([])
            self = .ready
        case "interrupted":
            try only([])
            self = .interrupted
        case "turn_complete":
            try only([])
            self = .turnComplete
        case "audio":
            try only(["data"])
            let text = try AidenLiveVoiceWire.text(
                values, .data, max: AidenLiveVoiceWire.maxAudioEventCharacters, label: "live.event.data")
            guard text.utf8.count % 4 == 0,
                let data = Data(base64Encoded: text),
                data.count <= AidenLiveVoiceWire.maxAudioEventBytes
            else {
                throw AidenRemoteContractError.unsafePayloadField("live.event.data")
            }
            self = .audio(data)
        case "caption":
            try only(["line", "role", "text", "final"])
            self = .caption(
                line: try AidenLiveVoiceWire.positive(values, .line, label: "live.event.line"),
                role: try values.decode(AidenLiveVoiceCaptionRole.self, forKey: .role),
                text: try AidenLiveVoiceWire.text(
                    values, .text, max: AidenLiveVoiceWire.maxCaptionCharacters, label: "live.event.text"),
                isFinal: try values.decode(Bool.self, forKey: .final)
            )
        case "ended":
            try only(["reason", "message"])
            self = .ended(
                reason: try values.decode(AidenLiveVoiceEndReason.self, forKey: .reason),
                message: values.contains(.message)
                    ? try AidenLiveVoiceWire.text(
                        values, .message, max: AidenLiveVoiceWire.maxMessageCharacters, label: "live.event.message")
                    : nil
            )
        default:
            throw AidenRemoteContractError.unsafePayloadField("live.event.type")
        }
    }
}

/// Live events carry no `id`: a call never resumes, so a dropped stream ends
/// it. One `data` frame per event, optionally named by `event`.
struct AidenLiveVoiceSSEParser: AidenSSEEventParsing {
    private var eventName: String?
    private var dataLines: [String] = []
    private var frameBytes = 0

    init() {}

    mutating func consume(line: String) throws -> AidenLiveVoiceEvent? {
        frameBytes += line.utf8.count + 1
        guard frameBytes <= AidenLiveVoiceWire.maxSSEFrameBytes else { throw AidenSSEParserError.frameTooLarge }
        guard !line.isEmpty else { return try finishFrame() }
        guard !line.hasPrefix(":") else { return nil }
        let field: Substring
        var value: Substring = ""
        if let separator = line.firstIndex(of: ":") {
            field = line[..<separator]
            value = line[line.index(after: separator)...]
            if value.first == " " { value = value.dropFirst() }
        } else {
            field = Substring(line)
        }
        switch field {
        case "event": eventName = String(value)
        case "data": dataLines.append(String(value))
        default: break
        }
        return nil
    }

    private mutating func finishFrame() throws -> AidenLiveVoiceEvent? {
        defer {
            eventName = nil
            dataLines.removeAll(keepingCapacity: true)
            frameBytes = 0
        }
        guard !dataLines.isEmpty else {
            if eventName == nil { return nil }
            throw AidenSSEParserError.missingData
        }
        let event = try AidenRemoteJSONDecoder.decode(
            AidenLiveVoiceEvent.self,
            from: Data(dataLines.joined(separator: "\n").utf8),
            maximumBytes: AidenLiveVoiceWire.maxSSEFrameBytes
        )
        if let eventName, eventName != event.wireType { throw AidenSSEParserError.eventNameMismatch }
        return event
    }
}

extension AidenLiveVoiceEvent {
    var wireType: String {
        switch self {
        case .ready: "ready"
        case .audio: "audio"
        case .caption: "caption"
        case .interrupted: "interrupted"
        case .turnComplete: "turn_complete"
        case .ended: "ended"
        }
    }
}
