import CryptoKit
import Foundation

enum AidenRemoteProtocol {
    static let version = 1
    static let basePath = "/api/aiden/v1"
    static let maxIdentifierLength = 128
    static let maxBotIdentifierLength = 160
    /// Revision 35: visual ids are listed on messages with up to 256 scalars.
    static let maxVisualIdentifierLength = 256
    /// Revision 35: an uncompressed visual viewer document is at most 12 MiB.
    static let maxVisualDocumentBytes = 12 * 1_048_576
    static let maxEndpointLength = 2_048
    static let maxEndpointPort = 65_535
    static let maxEventTypeLength = 80
    static let maxEventPayloadProperties = 32
    // The envelope is additively extensible. Its only key-count ceiling is the
    // same whole-document abuse limit enforced by the TypeScript raw scanner;
    // the event payload itself remains capped at 32 properties below.
    static let maxEventEnvelopeProperties = 16_384
    static let maxJSONTotalObjectKeys = 16_384
    static let maxTextLength = 200_000
    static let maxToolNameLength = 120
    static let maxTimelineLabelLength = 500
    static let maxApprovalSummaryLength = 2_000
    static let maxErrorMessageLength = 2_000
    static let maxQuestionCount = 4
    static let minQuestionOptions = 2
    static let maxQuestionOptions = 5
    static let maxQuestionHeaderLength = 16
    static let maxQuestionOptionLabelLength = 60
    static let maxQuestionLength = 1_000
    static let maxQuestionOptionDescriptionLength = 2_000
    static let maxQuestionCustomAnswerLength = 4_000
    static let maxJSONBodyBytes = 1_048_576
    static let maxFileJSONBodyBytes = 6 * 1_048_576
    static let maxSSEFrameBytes = maxJSONBodyBytes
    static let maxPairingPayloadBytes = 4_096
    static let maxSafeInteger = 9_007_199_254_740_991
    static let maxChatPreviousTurns = 16
    static let maxJSONNestingDepth = 128
    static let forbiddenWireKeys: Set<String> = [
        "authorization", "credentialDigest", "providerFingerprint", "mcpServerBindings",
        "folderPath", "repositoryPath", "worktreePath", "worktreeGitDir",
        "ownershipToken", "worktreeDevice", "worktreeInode", "createdFromHead",
        "canonicalPath", "absolutePath", "scriptPath", "environment", "stdout", "stderr",
        "managedHomePath", "managedWorkspacePath", "workspacePath", "botHomePath",
        "systemPrompt", "skillContent", "skillContents", "skillPath", "skillPaths",
        "providerCredential", "mcpCredential", "connectionCredential",
        "authorizationHeader", "providerHeaders", "mcpHeaders", "connectionHeaders",
        "providerApiKey", "mcpApiKey", "connectionApiKey", "credentialMaterial",
        "assetFilename", "avatarAssetFilename", "temporaryAssetURL", "temporaryURL",
        "modelResponseAliases", "modelScope",
        "watchdogGuidance", "watchdogFindings", "watchdogDigest", "watchdogPrompt", "watchdogReason",
        "skipReason", "stageHandoff", "handoffText", "workflowHandoff",
        "replaySummary", "replayStructuredOutputJson", "definitionDigest",
        "worktreeHeadSha", "activeClaim", "sanitizedPayloadJson", "reusableAuthority",
    ]
}

enum AidenPairingBootstrapError: Error, Equatable {
    case unsupportedProtocol
    case invalidInstance
    case invalidEndpoint
    case invalidFingerprint
    case weakSecret
    case expired
    case excessiveTTL
}

enum AidenPairingPayloadError: Error, Equatable {
    case invalidKind
    case invalidTrust
    case invalidCACertificateData
}

enum AidenManualPairingError: Error, Equatable, LocalizedError {
    case invalidCode
    case invalidBootstrap
    case decryptionFailed
    case endpointMismatch

    var errorDescription: String? {
        switch self {
        case .invalidCode:
            return String(localized: "Enter the 20-character setup code shown on your computer.")
        case .invalidBootstrap:
            return String(localized: "Aiden Agent returned an invalid manual pairing response.")
        case .decryptionFailed:
            return String(localized: "The setup code is incorrect or belongs to a different pairing window.")
        case .endpointMismatch:
            return String(localized: "The setup code belongs to a different Aiden Agent address.")
        }
    }
}

enum AidenRemoteContractError: Error, Equatable {
    case duplicateJSONKey(String)
    case invalidJSON
    case unknownTerminalEvent(String)
    case unsafePayloadField(String)
    case payloadTooLarge
    case unknownErrorCode(String)
    case invalidTerminalClassification
    case invalidProtocolVersion
    case invalidStreamIdentity
    case invalidSequence
    case invalidPairingExchange
}

struct AidenDynamicCodingKey: CodingKey {
    let stringValue: String
    let intValue: Int? = nil

    init?(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { return nil }
}

private func assertKnownKeys<Key: CodingKey>(
    _ container: KeyedDecodingContainer<Key>,
    allowed: Set<String>
) throws {
    if let unsupported = container.allKeys.first(where: { !allowed.contains($0.stringValue) }) {
        throw AidenRemoteContractError.unsafePayloadField(unsupported.stringValue)
    }
}

/// A JSON object member name after JSON escape processing, retaining its exact
/// Unicode scalar sequence for equality. `String` equality uses canonical
/// equivalence, while JSON member names are compared after unescaping only.
private struct AidenRawJSONKey: Hashable {
    let scalars: [UInt32]
    let displayValue: String

    init(_ value: String) {
        scalars = value.unicodeScalars.map(\.value)
        displayValue = value
    }

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.scalars == rhs.scalars
    }

    func hash(into hasher: inout Hasher) {
        hasher.combine(scalars.count)
        for scalar in scalars {
            hasher.combine(scalar)
        }
    }
}

/// Foundation's JSONDecoder does not provide a duplicate-member policy. Scan
/// the raw JSON first so object names cannot be overwritten by a later member,
/// including when one spelling uses JSON escapes and the other does not.
private struct AidenRawJSONDuplicateKeyScanner {
    private let bytes: [UInt8]
    private var offset = 0
    private var totalObjectKeys = 0

    init(data: Data) {
        bytes = Array(data)
    }

    static func validate(_ data: Data) throws {
        var scanner = Self(data: data)
        try scanner.parseDocument()
    }

    private mutating func parseDocument() throws {
        try parseValue(depth: 0)
        skipWhitespace()
        guard offset == bytes.count else { throw AidenRemoteContractError.invalidJSON }
    }

    private mutating func parseValue(depth: Int) throws {
        guard depth <= AidenRemoteProtocol.maxJSONNestingDepth else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        skipWhitespace()
        guard let byte = peek() else { throw AidenRemoteContractError.invalidJSON }
        switch byte {
        case 0x7B:  // {
            try parseObject(depth: depth)
        case 0x5B:  // [
            try parseArray(depth: depth)
        case 0x22:  // "
            _ = try parseString()
        case 0x74:  // t
            try parseLiteral([0x74, 0x72, 0x75, 0x65])  // true
        case 0x66:  // f
            try parseLiteral([0x66, 0x61, 0x6C, 0x73, 0x65])  // false
        case 0x6E:  // n
            try parseLiteral([0x6E, 0x75, 0x6C, 0x6C])  // null
        case 0x2D, 0x30...0x39:  // - or digit
            try parseNumber()
        default:
            throw AidenRemoteContractError.invalidJSON
        }
    }

    private mutating func parseObject(depth: Int) throws {
        try consume(0x7B)  // {
        skipWhitespace()
        var keys = Set<AidenRawJSONKey>()
        if consumeIf(0x7D) { return }  // }

        while true {
            skipWhitespace()
            guard peek() == 0x22 else { throw AidenRemoteContractError.invalidJSON }
            let key = try parseString()
            totalObjectKeys += 1
            guard totalObjectKeys <= AidenRemoteProtocol.maxJSONTotalObjectKeys else {
                throw AidenRemoteContractError.payloadTooLarge
            }
            guard keys.insert(key).inserted else {
                throw AidenRemoteContractError.duplicateJSONKey(key.displayValue)
            }
            if AidenRemoteProtocol.forbiddenWireKeys.contains(key.displayValue) {
                throw AidenRemoteContractError.unsafePayloadField(key.displayValue)
            }
            skipWhitespace()
            try consume(0x3A)  // :
            try parseValue(depth: depth + 1)
            skipWhitespace()
            if consumeIf(0x2C) { continue }  // ,
            try consume(0x7D)  // }
            return
        }
    }

    private mutating func parseArray(depth: Int) throws {
        try consume(0x5B)  // [
        skipWhitespace()
        if consumeIf(0x5D) { return }  // ]

        while true {
            try parseValue(depth: depth + 1)
            skipWhitespace()
            if consumeIf(0x2C) { continue }  // ,
            try consume(0x5D)  // ]
            return
        }
    }

    private mutating func parseLiteral(_ literal: [UInt8]) throws {
        guard bytes.count - offset >= literal.count,
            Array(bytes[offset..<(offset + literal.count)]) == literal
        else {
            throw AidenRemoteContractError.invalidJSON
        }
        offset += literal.count
    }

    private mutating func parseNumber() throws {
        _ = consumeIf(0x2D)  // -

        if consumeIf(0x30) {  // 0
            if let next = peek(), next >= 0x30, next <= 0x39 {
                throw AidenRemoteContractError.invalidJSON
            }
        } else {
            guard let first = peek(), first >= 0x31, first <= 0x39 else {
                throw AidenRemoteContractError.invalidJSON
            }
            offset += 1
            while let next = peek(), next >= 0x30, next <= 0x39 { offset += 1 }
        }

        if consumeIf(0x2E) {  // .
            guard let first = peek(), first >= 0x30, first <= 0x39 else {
                throw AidenRemoteContractError.invalidJSON
            }
            offset += 1
            while let next = peek(), next >= 0x30, next <= 0x39 { offset += 1 }
        }

        if let next = peek(), next == 0x65 || next == 0x45 {  // e/E
            offset += 1
            _ = consumeIf(0x2B)  // +
            _ = consumeIf(0x2D)  // -
            guard let first = peek(), first >= 0x30, first <= 0x39 else {
                throw AidenRemoteContractError.invalidJSON
            }
            offset += 1
            while let digit = peek(), digit >= 0x30, digit <= 0x39 { offset += 1 }
        }
    }

    private mutating func parseString() throws -> AidenRawJSONKey {
        try consume(0x22)  // "
        var utf8: [UInt8] = []

        while let byte = peek() {
            offset += 1
            switch byte {
            case 0x22:  // "
                guard let value = String(bytes: utf8, encoding: .utf8) else {
                    throw AidenRemoteContractError.invalidJSON
                }
                return AidenRawJSONKey(value)
            case 0x5C:  // \
                guard let escape = peek() else { throw AidenRemoteContractError.invalidJSON }
                offset += 1
                switch escape {
                case 0x22, 0x5C, 0x2F:  // " \\ /
                    utf8.append(escape)
                case 0x62:  // b
                    utf8.append(0x08)
                case 0x66:  // f
                    utf8.append(0x0C)
                case 0x6E:  // n
                    utf8.append(0x0A)
                case 0x72:  // r
                    utf8.append(0x0D)
                case 0x74:  // t
                    utf8.append(0x09)
                case 0x75:  // u
                    let first = try readHexQuad()
                    if first >= 0xD800 && first <= 0xDBFF {
                        guard consumeIf(0x5C), consumeIf(0x75) else {
                            throw AidenRemoteContractError.invalidJSON
                        }
                        let second = try readHexQuad()
                        guard second >= 0xDC00 && second <= 0xDFFF else {
                            throw AidenRemoteContractError.invalidJSON
                        }
                        let scalar = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                        try appendScalar(scalar, to: &utf8)
                    } else if first >= 0xDC00 && first <= 0xDFFF {
                        throw AidenRemoteContractError.invalidJSON
                    } else {
                        try appendScalar(first, to: &utf8)
                    }
                default:
                    throw AidenRemoteContractError.invalidJSON
                }
            default:
                guard byte >= 0x20 else { throw AidenRemoteContractError.invalidJSON }
                utf8.append(byte)
            }
        }

        throw AidenRemoteContractError.invalidJSON
    }

    private mutating func readHexQuad() throws -> UInt32 {
        guard bytes.count - offset >= 4 else { throw AidenRemoteContractError.invalidJSON }
        var value: UInt32 = 0
        for _ in 0..<4 {
            guard let digit = Self.hexValue(bytes[offset]) else {
                throw AidenRemoteContractError.invalidJSON
            }
            value = (value << 4) | digit
            offset += 1
        }
        return value
    }

    private func appendScalar(_ value: UInt32, to utf8: inout [UInt8]) throws {
        guard let scalar = UnicodeScalar(value) else {
            throw AidenRemoteContractError.invalidJSON
        }
        utf8.append(contentsOf: String(scalar).utf8)
    }

    private static func hexValue(_ byte: UInt8) -> UInt32? {
        switch byte {
        case 0x30...0x39: return UInt32(byte - 0x30)
        case 0x41...0x46: return UInt32(byte - 0x41 + 10)
        case 0x61...0x66: return UInt32(byte - 0x61 + 10)
        default: return nil
        }
    }

    private func peek() -> UInt8? {
        guard offset < bytes.count else { return nil }
        return bytes[offset]
    }

    private mutating func consume(_ expected: UInt8) throws {
        guard consumeIf(expected) else { throw AidenRemoteContractError.invalidJSON }
    }

    private mutating func consumeIf(_ expected: UInt8) -> Bool {
        guard peek() == expected else { return false }
        offset += 1
        return true
    }

    private mutating func skipWhitespace() {
        while let byte = peek(), byte == 0x20 || byte == 0x09 || byte == 0x0A || byte == 0x0D {
            offset += 1
        }
    }
}

private func boundedString<Key: CodingKey>(
    _ container: KeyedDecodingContainer<Key>,
    forKey key: Key,
    maxLength: Int,
    field: String,
    required: Bool = false,
    allowEmpty: Bool = false
) throws -> String? {
    let value: String?
    // `decodeIfPresent` treats an explicitly encoded JSON null the same as an
    // absent member. Wire schemas distinguish those cases: null is invalid
    // for every bounded string member, while only an absent optional member
    // may decode to nil.
    if required || container.contains(key) {
        value = try container.decode(String.self, forKey: key)
    } else {
        value = nil
    }
    guard let value else { return nil }
    guard allowEmpty || !value.isEmpty, value.unicodeScalars.count <= maxLength else {
        throw AidenRemoteContractError.unsafePayloadField(field)
    }
    return value
}

/// Progress projections use opaque public identifiers with a narrower grammar
/// than ordinary chat/stream identifiers. Keep this check local to the new
/// DTOs so existing transcript contracts retain their established rules.
private func boundedProgressIdentifier<Key: CodingKey>(
    _ container: KeyedDecodingContainer<Key>,
    forKey key: Key,
    maxLength: Int,
    field: String,
    required: Bool = false
) throws -> String? {
    let value = try boundedString(
        container,
        forKey: key,
        maxLength: maxLength,
        field: field,
        required: required
    )
    guard let value else { return nil }
    guard
        value.unicodeScalars.allSatisfy({ scalar in
            (scalar.value >= 48 && scalar.value <= 57) || (scalar.value >= 65 && scalar.value <= 90)
                || (scalar.value >= 97 && scalar.value <= 122) || scalar.value == 46 || scalar.value == 95
                || scalar.value == 58 || scalar.value == 45
        })
    else {
        throw AidenRemoteContractError.unsafePayloadField(field)
    }
    return value
}

private func decodeOptionalNonNull<Value: Decodable, Key: CodingKey>(
    _ container: KeyedDecodingContainer<Key>,
    _ type: Value.Type,
    forKey key: Key
) throws -> Value? {
    guard container.contains(key) else { return nil }
    return try container.decode(type, forKey: key)
}

private func isAidenASCIIAlphaNumeric(_ scalar: UnicodeScalar) -> Bool {
    (scalar.value >= 48 && scalar.value <= 57) || (scalar.value >= 65 && scalar.value <= 90)
        || (scalar.value >= 97 && scalar.value <= 122)
}

private func isAidenASCIIHex(_ scalar: UnicodeScalar) -> Bool {
    (scalar.value >= 48 && scalar.value <= 57) || (scalar.value >= 65 && scalar.value <= 70)
        || (scalar.value >= 97 && scalar.value <= 102)
}

private func isCanonicalAidenIPv4(_ value: String) -> Bool {
    let octets = value.split(separator: ".", omittingEmptySubsequences: false)
    guard octets.count == 4 else { return false }
    return octets.allSatisfy { octet in
        let scalars = Array(octet.unicodeScalars)
        guard !scalars.isEmpty,
            scalars.count <= 3,
            scalars.allSatisfy({ $0.value >= 48 && $0.value <= 57 })
        else {
            return false
        }
        if scalars.count > 1, scalars[0].value == 48 { return false }
        guard let number = Int(String(octet)) else { return false }
        return number <= 255
    }
}

private func parseAidenIPv6Side(_ value: String) -> Int? {
    if value.isEmpty { return 0 }
    let groups = value.split(separator: ":", omittingEmptySubsequences: false)
    guard groups.allSatisfy({ !$0.isEmpty }) else { return nil }
    var count = 0
    for (index, group) in groups.enumerated() {
        let value = String(group)
        if value.contains(".") {
            guard index == groups.count - 1, isCanonicalAidenIPv4(value) else { return nil }
            count += 2
        } else {
            let scalars = Array(value.unicodeScalars)
            guard (1...4).contains(scalars.count), scalars.allSatisfy(isAidenASCIIHex) else {
                return nil
            }
            count += 1
        }
    }
    return count
}

private func isCanonicalAidenIPv6(_ value: String) -> Bool {
    guard !value.isEmpty,
        value.unicodeScalars.allSatisfy({ isAidenASCIIHex($0) || $0.value == 46 || $0.value == 58 })
    else {
        return false
    }
    let sides = value.components(separatedBy: "::")
    guard sides.count <= 2 else { return false }
    if sides.count == 2 {
        if sides[0].contains(".") { return false }
        guard let left = parseAidenIPv6Side(sides[0]),
            let right = parseAidenIPv6Side(sides[1])
        else {
            return false
        }
        return left + right < 8
    }
    return parseAidenIPv6Side(value) == 8
}

private func isCanonicalAidenDNSLabel(_ label: Substring) -> Bool {
    let scalars = Array(label.unicodeScalars)
    guard !scalars.isEmpty,
        scalars.count <= 63,
        let first = scalars.first,
        let last = scalars.last,
        isAidenASCIIAlphaNumeric(first),
        isAidenASCIIAlphaNumeric(last)
    else {
        return false
    }
    return scalars.dropFirst().dropLast().allSatisfy { isAidenASCIIAlphaNumeric($0) || $0.value == 45 }
}

private func isCanonicalAidenDNSHost(_ value: String) -> Bool {
    guard !value.isEmpty, value.utf8.count <= 253 else { return false }
    let labels = value.split(separator: ".", omittingEmptySubsequences: false)
    guard labels.allSatisfy({ !$0.isEmpty }) else { return false }
    if labels.allSatisfy({ !$0.isEmpty && $0.unicodeScalars.allSatisfy({ $0.value >= 48 && $0.value <= 57 }) }) {
        // Numeric-only authorities are ambiguous under Foundation URL parsing.
        // Keep only canonical dotted-decimal IPv4 instead of letting `123`
        // become `0.0.0.123` on one platform and a DNS name on another.
        return isCanonicalAidenIPv4(value)
    }
    // A DNS authority must not end in a numeric-only label. This keeps
    // `aiden.123` distinct from canonical IPv4 while retaining numeric labels
    // in non-terminal positions.
    if labels.last?.unicodeScalars.allSatisfy({ $0.value >= 48 && $0.value <= 57 }) == true {
        return false
    }
    return labels.allSatisfy(isCanonicalAidenDNSLabel)
}

private func isCanonicalAidenPort(_ value: String) -> Bool {
    let scalars = Array(value.unicodeScalars)
    guard !scalars.isEmpty,
        scalars.count <= 5,
        scalars[0].value != 48,
        scalars.allSatisfy({ $0.value >= 48 && $0.value <= 57 }),
        let port = Int(value)
    else {
        return false
    }
    return (1...AidenRemoteProtocol.maxEndpointPort).contains(port)
}

private func isCanonicalAidenAuthority(_ value: String) -> Bool {
    // Keep the raw grammar ASCII-only. This rejects C0/DEL, all Unicode
    // whitespace and normalization-sensitive host spellings before Foundation
    // can decode or normalize them.
    guard
        value.unicodeScalars.allSatisfy({
            $0.value <= 0x7F && $0.value > 0x20 && $0.value != 0x7F
        })
    else {
        return false
    }

    let host: String
    var rawPort: String?
    if value.first == "[" {
        guard let closingBracket = value.firstIndex(of: "]"),
            closingBracket > value.index(after: value.startIndex)
        else {
            return false
        }
        let hostStart = value.index(after: value.startIndex)
        guard !value[hostStart..<closingBracket].contains("["),
            !value[value.index(after: closingBracket)...].contains("]")
        else {
            return false
        }
        host = String(value[hostStart..<closingBracket])
        let suffix = String(value[value.index(after: closingBracket)...])
        if suffix.isEmpty {
            rawPort = nil
        } else {
            guard suffix.first == ":" else { return false }
            rawPort = String(suffix.dropFirst())
        }
        guard isCanonicalAidenIPv6(host) else { return false }
    } else {
        guard !value.contains("[") && !value.contains("]") else { return false }
        if let colon = value.firstIndex(of: ":") {
            guard colon == value.lastIndex(of: ":") else { return false }
            host = String(value[..<colon])
            rawPort = String(value[value.index(after: colon)...])
        } else {
            host = value
        }
        guard isCanonicalAidenDNSHost(host) else { return false }
    }

    return rawPort.map(isCanonicalAidenPort) ?? true
}

func isCanonicalAidenEndpoint(_ rawEndpoint: String) -> Bool {
    guard rawEndpoint.utf8.count <= AidenRemoteProtocol.maxEndpointLength,
        rawEndpoint.hasPrefix("https://"),
        rawEndpoint.hasSuffix(AidenRemoteProtocol.basePath)
    else {
        return false
    }
    let authorityStart = rawEndpoint.index(rawEndpoint.startIndex, offsetBy: "https://".count)
    let pathStart = rawEndpoint.index(rawEndpoint.endIndex, offsetBy: -AidenRemoteProtocol.basePath.count)
    guard pathStart > authorityStart else { return false }
    return isCanonicalAidenAuthority(String(rawEndpoint[authorityStart..<pathStart]))
}

func isCanonicalAidenEndpoint(_ endpoint: URL) -> Bool {
    isCanonicalAidenEndpoint(endpoint.absoluteString)
}

struct AidenRemoteCapability: RawRepresentable, Codable, Hashable, Sendable {
    let rawValue: String

    init(rawValue: String) {
        self.rawValue = rawValue
    }

    static let serverRead = Self(rawValue: "server:read")
    static let chatRead = Self(rawValue: "chat:read")
    static let chatWrite = Self(rawValue: "chat:write")
    static let approvalRespond = Self(rawValue: "approval:respond")
    static let workspaceRead = Self(rawValue: "workspace:read")
    static let workspaceBrowse = Self(rawValue: "workspace:browse")
    static let workspaceManage = Self(rawValue: "workspace:manage")
    static let filesRead = Self(rawValue: "files:read")
    static let filesWrite = Self(rawValue: "files:write")
    static let gitRead = Self(rawValue: "git:read")
    static let gitWrite = Self(rawValue: "git:write")
    static let scheduleRead = Self(rawValue: "schedule:read")
    static let scheduleWrite = Self(rawValue: "schedule:write")
    static let botRead = Self(rawValue: "bot:read")
    static let botWrite = Self(rawValue: "bot:write")
    static let tasksRead = Self(rawValue: "tasks:read")
    static let agentsRead = Self(rawValue: "agents:read")
    static let questionsRespond = Self(rawValue: "questions:respond")
    static let appControlsRead = Self(rawValue: "app-controls:read")
    static let appControlsRespond = Self(rawValue: "app-controls:respond")
    static let skillsInvoke = Self(rawValue: "skills:invoke")

    /// Progress grants a paired device may negotiate after pairing; every
    /// other v1Known capability stays pairing-bound.
    private static let phoneProgress: Set<Self> = [
        .tasksRead, .agentsRead, .questionsRespond, .skillsInvoke,
        .appControlsRead, .appControlsRespond,
    ]

    static let v1Known: [Self] = [
        .serverRead, .chatRead, .chatWrite, .approvalRespond,
        .workspaceRead, .workspaceBrowse, .workspaceManage,
        .filesRead, .filesWrite, .gitRead, .gitWrite,
        .scheduleRead, .scheduleWrite, .botRead, .botWrite, .tasksRead, .agentsRead,
        .questionsRespond, .skillsInvoke, .appControlsRead, .appControlsRespond,
    ]

    /// Pairing-bound grants derived from `v1Known` minus the progress grants so
    /// the allow-set never drifts from the pairing vocabulary.
    static let pairingBound: Set<Self> = Set(v1Known).subtracting(phoneProgress)

    /// Contract revision 24: the pairing vocabulary plus the phone-scoped run
    /// subset, which a phone can only negotiate (never receive at pairing).
    /// Contract revision 26 adds the phone simulator viewer grant.
    /// Contract revision 27 adds `bot:cards`, which only opts the device into
    /// the memory and routine proposal session entries.
    /// Contract revision 30 adds `bot:activity`, which only opts the device into
    /// the activity and queued session frames and Bot detail `chatActivity`.
    /// Contract revision 37 adds `bot:handoffs`, negotiated with the other advertised opt-ins.
    /// Contract revision 39 adds `schedule:cards`, negotiated with the other advertised opt-ins.
    /// Contract revision 40 adds `bot:handoff-notes`, asked for with `bot:handoffs`.
    /// Contract revision 43 adds `bot:handoff-on-mac`, asked for the same way.
    /// Contract revision 45 adds `bot:images`.
    /// Contract revision 49 adds `chat:jobs`.
    /// Contract revision 50 adds `attachments:raw`.
    /// Contract revision 53 adds `chat:new-worktree`.
    /// Contract revision 59 adds `bot:watches`.
    /// Contract revision 59 adds `bot:open-work`.
    /// Contract revision 59 adds `bot:routine-models`.
    /// Contract revision 59 adds `bot:peers`.
    /// Contract revision 64 adds `chat:continue-in-new-chat`.
    /// Contract revision 68 adds `bot:needs-you`.
    /// Contract revision 70 adds `chat:agent-slider`.
    /// Contract revision 71 adds `bot:last-active` and `bot:memory-text`.

    /// Contract revision 61 adds `approval:cards`, `approvals:settings`,
    /// `bot:settings-changes`, `bot:suggestions` and `bot:templates`.
    /// Contract revision 54 adds `bot:messaging`.
    /// Contract revision 69 adds `approval:plain-words` beside `approval:cards`.
    static let phoneNegotiable: [Self] =
        v1Known + [
            Self(rawValue: "runs:observe"), Self(rawValue: "runs:control"),
            Self(rawValue: "simulators:mobile"), Self(rawValue: "bot:cards"),
            Self(rawValue: "bot:activity"), Self(rawValue: "bot:handoffs"),
            Self(rawValue: "schedule:cards"), Self(rawValue: "bot:handoff-notes"),
            Self(rawValue: "bot:issues"), Self(rawValue: "bot:messaging"), Self(rawValue: "bot:access-requests"),
            Self(rawValue: "bot:plans"), Self(rawValue: "bot:allowed"),
            Self(rawValue: "bot:handoff-on-mac"),
            Self(rawValue: "bot:images"),
            Self(rawValue: "chat:jobs"),
            Self(rawValue: "attachments:raw"),
            Self(rawValue: "chat:new-worktree"),
            Self(rawValue: "chat:continue-in-new-chat"),
            Self(rawValue: "stream:snapshot-reasons"),
            Self(rawValue: "bot:needs-you"),
            Self(rawValue: "chat:agent-slider"),
            Self(rawValue: "bot:last-active"),
            Self(rawValue: "bot:memory-text"),
            Self(rawValue: "bot:watches"),
            Self(rawValue: "bot:open-work"),
            Self(rawValue: "bot:routine-models"),
            Self(rawValue: "bot:peers"),
            Self(rawValue: "approval:plain-words"),
            Self(rawValue: "live:voice"),
            Self(rawValue: "agents:worktrees"),
            Self(rawValue: "agents:background-v1"),
            Self(rawValue: "agents:control-v1"),
            Self(rawValue: "agents:questions-v1"),
            Self(rawValue: "agents:acceptance-v1"),
            Self(rawValue: "agents:custom-v1"),
            Self(rawValue: "agents:usage-v1"),
            Self(rawValue: "agents:watchdog-v1"),
            Self(rawValue: "agents:workflows-v1"),
            Self(rawValue: "inbox:events"),
            Self(rawValue: "runs:prompt-snapshot"),
            Self(rawValue: "app-proposals:read"),
            Self(rawValue: "push:alerts"),
        ] + botUX

    /// Every capability that `POST /api/aiden/v1/device/capabilities` may add
    /// after pairing: derived from `phoneNegotiable` minus the 15 pairing-bound
    /// grants so adding a negotiable capability never drifts out of sync.
    static let negotiable: Set<Self> = Set(phoneNegotiable).subtracting(pairingBound)

    /// Maximum serialized UTF-8 byte length for a single
    /// `POST /api/aiden/v1/device/capabilities` request body, leaving headroom
    /// below the server's 1,024-byte cap.
    static let maxNegotiationBatchBytes = 960

    /// Splits a capability list into chunks whose serialized `{"accepts":[...]}`
    /// UTF-8 byte length does not exceed `maxBytes`.
    static func chunkForDeviceCapabilitiesRequest(
        _ capabilities: [Self],
        maxBytes: Int = maxNegotiationBatchBytes
    ) -> [[Self]] {
        guard !capabilities.isEmpty else { return [] }
        let baseOverhead = 14  // {"accepts":[]}
        var chunks: [[Self]] = []
        var current: [Self] = []
        var currentBytes = baseOverhead
        for cap in capabilities {
            let itemBytes = cap.rawValue.utf8.count + 2 + (current.isEmpty ? 0 : 1)
            if !current.isEmpty && currentBytes + itemBytes > maxBytes {
                chunks.append(current)
                current = [cap]
                currentBytes = baseOverhead + cap.rawValue.utf8.count + 2
            } else {
                current.append(cap)
                currentBytes += itemBytes
            }
        }
        if !current.isEmpty {
            chunks.append(current)
        }
        return chunks
    }

    /// Revision 74: phone-only lightweight invalidation hint stream (`GET /inbox/events`).
    static let inboxEvents = Self(rawValue: "inbox:events")

    /// Revision 74: direct pending approval/question snapshot (`GET /chats/{chatId}/runs/current/prompt`).
    static let runsPromptSnapshot = Self(rawValue: "runs:prompt-snapshot")

    /// Revision 75: host-owned 1-click App Proposals (`GET`/`POST /chats/{chatId}/proposals/{proposalId}`).
    static let appProposalsRead = Self(rawValue: "app-proposals:read")

    /// Revision 76: encrypted mobile push alerts and Live Activity push updates.
    static let pushAlerts = Self(rawValue: "push:alerts")

    /// Revision 27: the device renders `memory_update` and `routine_proposal`
    /// Bot session entries. It grants no authority.
    static let botCards = Self(rawValue: "bot:cards")

    /// Revision 57: the allow list and repeated-approval offers, negotiated with the advertised opt-ins.
    static let botAllowed = Self(rawValue: "bot:allowed")
    /// Revision 56: host-owned plan cards, negotiated with the advertised opt-ins.
    static let botPlans = Self(rawValue: "bot:plans")
    /// Revision 55: access cards and folder-access issues, negotiated with the advertised opt-ins.
    static let botAccessRequests = Self(rawValue: "bot:access-requests")
    static let botMessaging = Self(rawValue: "bot:messaging")

    /// Revision 30: the device receives activity and queued frames and Bot
    /// detail `chatActivity`. It grants no authority.
    static let botActivity = Self(rawValue: "bot:activity")

    /// Revision 37: the device receives the session `handoff` field and
    /// frames, the `paused` state and Bot `paused` flags, and the `bot_paused`
    /// error, and may answer hand-offs and pause or resume the Bot (which also
    /// needs `bot:write`). A Mac that predates it refuses the whole batch that
    /// names it; phones fall back per-group so the hand-off group lands alone.
    static let botHandoffs = Self(rawValue: "bot:handoffs")

    /// Revision 40: a hand-off card that takes no note says so (`takesNote`).
    /// It grants no authority. A Mac on an earlier revision refuses the name, so phones
    /// request it only from a Mac that offers it, alongside hand-offs.
    static let botHandoffNotes = Self(rawValue: "bot:handoff-notes")

    /// Revision 43: a step on the Bot's own browser or computer says so
    /// (`onMac`), and the device offers Finish on your Mac for it. It grants no
    /// authority, and is asked for like `bot:handoff-notes`.
    static let botHandoffOnMac = Self(rawValue: "bot:handoff-on-mac")

    /// Revision 45: the device receives `shared_image` Bot session entries
    /// and may read their bytes. It grants no other authority. A Mac on an
    /// earlier revision refuses the name; phones negotiate it in the batch and fall
    /// back per-group on refusal.
    static let botImages = Self(rawValue: "bot:images")

    /// Revision 39: the device receives the display-only
    /// `schedule` card on scheduled-task approvals, which the host adds only
    /// while the device also holds `schedule:read`. It grants no authority. A
    /// host older than revision 39 refuses the whole batch that names it (`400`),
    /// and one without approvals answers `404`; phones fall back per-group so the
    /// refusal leaves every other grant in place.
    static let scheduleCards = Self(rawValue: "schedule:cards")

    /// Revision 49: the device may list a chat's background jobs on the Mac
    /// (with `chat:read`) and stop one (with `chat:write`). It widens nothing a
    /// chat grant does not already allow. A Mac on an earlier revision refuses
    /// the name; phones negotiate it in the batch and fall back per-group.
    static let chatJobs = Self(rawValue: "chat:jobs")

    /// Revision 50: the device may send a PNG or JPEG picture to the chat and
    /// Bot upload routes as its own bytes instead of base64 inside JSON, about
    /// a quarter fewer bytes. It widens nothing an upload grant does not
    /// already allow. A Mac on an earlier revision refuses the name; phones
    /// negotiate it in the batch and fall back per-group.
    static let attachmentsRaw = Self(rawValue: "attachments:raw")

    /// Revision 53: with `git:write`, the device may move an empty Workspace
    /// chat into a new worktree made from its first message
    /// (`POST /chats/{chatId}/worktree`). A Mac on an earlier revision refuses
    /// the name; phones negotiate it in the batch and fall back per-group.
    static let chatNewWorktree = Self(rawValue: "chat:new-worktree")

    /// Revision 64: a `workspace_unavailable` refusal carries why the chat's
    /// folder is gone and whether the whole chat can continue in a new chat,
    /// and `POST /chats/{chatId}/fork` accepts `{"continueIn":{"workspaceId"}}`.
    /// The Mac sends those details only to a device that holds this, because
    /// older phones refuse detail keys they don't know; phones negotiate it with the
    /// other advertised opt-ins and fall back per-group.
    static let chatContinueInNewChat = Self(rawValue: "chat:continue-in-new-chat")

    /// Revision 65: `/streams/{streamId}/events` `snapshot` payloads carry
    /// `reason` (`gap` | `reset`), distinguishing retention gaps from provider
    /// resets. Negotiated with the other advertised opt-ins, falling back per-group so
    /// older hosts do not reject the progress batch.
    static let streamSnapshotReasons = Self(rawValue: "stream:snapshot-reasons")

    /// Revision 68: `GET /bots` summaries carry `needsYou: true` for a Bot
    /// waiting on the person (an approval, a question, a hand-off or an open
    /// issue). It grants no authority. A Mac on an earlier revision refuses the
    /// name; phones negotiate it in the batch and fall back per-group.
    static let botNeedsYou = Self(rawValue: "bot:needs-you")

    /// Revision 70: a turn this device sends saves its model and thinking level
    /// as the chat's own, as a turn sent from the Mac's composer does, so the
    /// Agent Slider on `GET /models` matches what the next turn runs. Negotiated with
    /// the other advertised opt-ins, falling back per-group on refusal.
    static let chatAgentSlider = Self(rawValue: "chat:agent-slider")

    /// Revision 71: `GET /bots` summaries carry `lastActiveAt` and, when the
    /// Bot's last turn did not finish cleanly, `lastTurnEnd`. It grants no
    /// authority. Negotiated with the other advertised opt-ins, falling back per-group.
    static let botLastActive = Self(rawValue: "bot:last-active")

    /// Revision 71: `memory_update` Bot session entries carry the saved
    /// `text`, alongside `bot:cards`. It grants no authority. Negotiated with the other
    /// advertised opt-ins, with per-group fallback when older hosts refuse a name.
    static let botMemoryText = Self(rawValue: "bot:memory-text")

    /// Revision 73: delegated agent roster entries carry sanitized, host-path-free
    /// `worktree` summaries (`branch`, `disposition`, counts, relative `changedFiles`).
    /// Display-only, pairs with `agents:read`, and negotiated with the other advertised
    /// opt-ins with per-group fallback when older hosts refuse a name.
    static let agentsWorktrees = Self(rawValue: "agents:worktrees")
    /// Revision 73: live background delegated agents and optional `execution` on agent rosters.
    static let agentsBackgroundV1 = Self(rawValue: "agents:background-v1")
    /// Revision 73: live delegated agent controls (`steer`, `retry`, `detach`, `discard-worktree`), negotiated with the other advertised opt-ins.
    static let agentsControlV1 = Self(rawValue: "agents:control-v1")
    /// Revision 73: delegated agent pending questions & answers (`pendingQuestion`, `/questions/{questionId}/answer`), negotiated with the other advertised opt-ins.
    static let agentsQuestionsV1 = Self(rawValue: "agents:questions-v1")
    /// Revision 73: display-only verifying milestone and closed-enum `acceptanceStatus`, negotiated with the other advertised opt-ins.
    static let agentsAcceptanceV1 = Self(rawValue: "agents:acceptance-v1")
    /// Revision 73: display-only sanitized custom agent slug (`agentName`), negotiated with the other advertised opt-ins.
    static let agentsCustomV1 = Self(rawValue: "agents:custom-v1")
    /// Revision 73: display-only `modelLabel`, `effort`, and numeric `usage`, negotiated with the other advertised opt-ins.
    static let agentsUsageV1 = Self(rawValue: "agents:usage-v1")
    /// Revision 73: display-only closed `watchdogStatus`, negotiated with the other advertised opt-ins.
    static let agentsWatchdogV1 = Self(rawValue: "agents:watchdog-v1")
    /// Revision 73: display-only closed `workflow` summary & workflow milestones, negotiated with the other advertised opt-ins.
    static let agentsWorkflowsV1 = Self(rawValue: "agents:workflows-v1")
    /// Revision 73: workflow resume route, `stage_reused` milestone, and `canResumeWorkflow`. Not
    /// negotiable: the app has no Resume action yet, so it never takes the grant.
    static let agentsWorkflowResumeV1 = Self(rawValue: "agents:workflow-resume-v1")

    /// Revision 42: the device receives the Bot session `issues` list and
    /// `issues` frames, a summary `issueCount`, and issue items in the routine
    /// notification feed, and may answer a card through
    /// `POST /bots/{botId}/issues/{issueId}/act` (which also needs `bot:write`).
    /// It grants no authority. A Mac on an earlier revision refuses the name;
    /// phones negotiate it in the batch and fall back per-group.
    static let botIssues = Self(rawValue: "bot:issues")

    /// Connector-watch management; reads also need bot:read, changes need bot:write.
    static let botWatches = Self(rawValue: "bot:watches")

    /// Open work metadata and owned evidence; also needs Bot and chat read.
    static let botOpenWork = Self(rawValue: "bot:open-work")

    /// Revision 59: routine-only models, run facts and explicit unknown-cost Resume.
    static let botRoutineModels = Self(rawValue: "bot:routine-models")
    /// Revision 59: approved pairs and bounded linked exchanges.
    static let botPeers = Self(rawValue: "bot:peers")

    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer().decode(String.self)
        guard !value.isEmpty, value.unicodeScalars.count <= AidenRemoteProtocol.maxEventTypeLength else {
            throw AidenRemoteContractError.unsafePayloadField("capability")
        }
        self.init(rawValue: value)
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

struct AidenRemoteEventType: RawRepresentable, Codable, Hashable, Sendable {
    let rawValue: String

    init(rawValue: String) {
        self.rawValue = rawValue
    }

    static let snapshot = Self(rawValue: "snapshot")
    static let status = Self(rawValue: "status")
    static let textDelta = Self(rawValue: "text_delta")
    static let reasoningDelta = Self(rawValue: "reasoning_delta")
    static let toolStarted = Self(rawValue: "tool_started")
    static let toolFinished = Self(rawValue: "tool_finished")
    static let timeline = Self(rawValue: "timeline")
    static let approvalRequired = Self(rawValue: "approval_required")
    static let done = Self(rawValue: "done")
    static let error = Self(rawValue: "error")
    static let cancelled = Self(rawValue: "cancelled")
    static let heartbeat = Self(rawValue: "heartbeat")
    static let taskUpdate = Self(rawValue: "task_update")
    static let agentsUpdate = Self(rawValue: "agents_update")
    static let appControlsChanged = Self(rawValue: "app_controls_changed")
    static let questionRequired = Self(rawValue: "question_required")

    static let v1Known: [Self] = [
        .snapshot, .status, .textDelta, .reasoningDelta,
        .toolStarted, .toolFinished, .timeline, .approvalRequired,
        .done, .error, .cancelled, .heartbeat, .taskUpdate, .agentsUpdate, .appControlsChanged,
        .questionRequired,
    ]

    var isTerminal: Bool {
        self == .done || self == .error || self == .cancelled
    }
}

struct AidenRemoteErrorCode: RawRepresentable, Codable, Hashable, Sendable {
    let rawValue: String

    init(rawValue: String) {
        self.rawValue = rawValue
    }

    static let v1Known: [Self] = [
        Self(rawValue: "invalid_request"),
        Self(rawValue: "payload_too_large"),
        Self(rawValue: "rate_limited"),
        Self(rawValue: "authentication_required"),
        Self(rawValue: "credential_revoked"),
        Self(rawValue: "capability_denied"),
        Self(rawValue: "pairing_closed"),
        Self(rawValue: "pairing_expired"),
        Self(rawValue: "pairing_already_used"),
        Self(rawValue: "server_identity_changed"),
        Self(rawValue: "not_found"),
        Self(rawValue: "already_exists"),
        Self(rawValue: "revision_conflict"),
        Self(rawValue: "idempotency_conflict"),
        Self(rawValue: "idempotency_capacity"),
        Self(rawValue: "idempotency_in_flight"),
        Self(rawValue: "bot_archived"),
        Self(rawValue: "workspace_unavailable"),
        Self(rawValue: "workspace_changing"),
        Self(rawValue: "permission_confirmation_required"),
        Self(rawValue: "handle_invalid"),
        Self(rawValue: "handle_expired"),
        Self(rawValue: "handle_wrong_device"),
        Self(rawValue: "root_policy_changed"),
        Self(rawValue: "filesystem_identity_changed"),
        Self(rawValue: "path_outside_root"),
        Self(rawValue: "handle_capacity"),
        Self(rawValue: "turn_already_active"),
        Self(rawValue: "stream_gone"),
        Self(rawValue: "run_gone"),
        Self(rawValue: "approval_already_resolved"),
        Self(rawValue: "approval_resolved"),
        Self(rawValue: "approval_expired"),
        Self(rawValue: "question_already_resolved"),
        Self(rawValue: "question_expired"),
        Self(rawValue: "skill_unavailable"),
        Self(rawValue: "operation_in_progress"),
        Self(rawValue: "operation_stale"),
        Self(rawValue: "git_capability_denied"),
        Self(rawValue: "schedule_disabled"),
        Self(rawValue: "schedule_run_in_progress"),
        Self(rawValue: "server_interrupted"),
        Self(rawValue: "internal_error"),
        // Contract revision 27: Bot memory edits and routine proposals.
        Self(rawValue: "memory_entry_not_found"),
        Self(rawValue: "memory_over_budget"),
        Self(rawValue: "memory_blocked"),
        Self(rawValue: "routine_proposal_not_found"),
        // Contract revision 37: only a `bot:handoffs` device is sent these.
        Self(rawValue: "bot_paused"),
        Self(rawValue: "handoff_expired"),
        Self(rawValue: "access_request_expired"),
        Self(rawValue: "plan_expired"),
        // Contract revision 75: mobile push alerts.
        Self(rawValue: "push_not_enabled"),
    ]

    static let pushNotEnabled = Self(rawValue: "push_not_enabled")

    init(from decoder: Decoder) throws {
        let value = try decoder.singleValueContainer().decode(String.self)
        guard Self.v1Known.contains(Self(rawValue: value)) else {
            throw AidenRemoteContractError.unknownErrorCode(value)
        }
        self.init(rawValue: value)
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

/// Why a chat's workspace folder is gone (revision 64).
enum AidenWorkspaceUnavailableReason: String, Codable, Equatable, Sendable {
    case folderMissing = "folder_missing"
    case worktreeMissing = "worktree_missing"
}

struct AidenRemoteErrorEnvelope: Codable, Equatable, Sendable {
    struct Details: Codable, Equatable, Sendable {
        let currentRevision: String?
        let retryAfterSeconds: Int?
        let chatId: String?
        let minimumClientVersion: String?
        let limit: Int?
        let field: String?
        /// The winning decision a run-control loser receives with `approval_resolved`.
        let decision: String?
        /// The winning outcome a run-control loser receives with `question_already_resolved`.
        let outcome: String?
        let resolvedAt: Date?
        /// Revision 64, with `workspace_unavailable`: why the chat's folder is
        /// gone. A reason this build doesn't know reads as nil.
        let reason: AidenWorkspaceUnavailableReason?
        /// Revision 64, with `workspace_unavailable`: whether the Mac can copy
        /// the whole chat into a new chat in another workspace.
        let canContinueInNewChat: Bool?

        private static let decisions: Set<String> = ["allow", "deny", "expired", "cancelled"]
        private static let outcomes: Set<String> = ["answered", "expired", "cancelled"]

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
            let values = try decoder.container(keyedBy: CodingKeys.self)
            currentRevision = try boundedString(
                values,
                forKey: .currentRevision,
                maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "currentRevision"
            )
            retryAfterSeconds = try decodeOptionalNonNull(
                values,
                Int.self,
                forKey: .retryAfterSeconds
            )
            if let retryAfterSeconds {
                guard (0...86_400).contains(retryAfterSeconds) else {
                    throw AidenRemoteContractError.unsafePayloadField("retryAfterSeconds")
                }
            }
            chatId = try boundedString(
                values,
                forKey: .chatId,
                maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "chatId"
            )
            minimumClientVersion = try boundedString(
                values,
                forKey: .minimumClientVersion,
                maxLength: 40,
                field: "minimumClientVersion"
            )
            limit = try decodeOptionalNonNull(values, Int.self, forKey: .limit)
            if let limit {
                guard (0...1_000_000).contains(limit) else {
                    throw AidenRemoteContractError.unsafePayloadField("limit")
                }
            }
            field = try boundedString(
                values,
                forKey: .field,
                maxLength: 120,
                field: "field"
            )
            decision = try decodeOptionalNonNull(values, String.self, forKey: .decision)
            if let decision, !Self.decisions.contains(decision) {
                throw AidenRemoteContractError.unsafePayloadField("decision")
            }
            outcome = try decodeOptionalNonNull(values, String.self, forKey: .outcome)
            if let outcome, !Self.outcomes.contains(outcome) {
                throw AidenRemoteContractError.unsafePayloadField("outcome")
            }
            resolvedAt = try decodeOptionalNonNull(values, Date.self, forKey: .resolvedAt)
            reason = try decodeOptionalNonNull(values, String.self, forKey: .reason)
                .flatMap(AidenWorkspaceUnavailableReason.init(rawValue:))
            canContinueInNewChat = try decodeOptionalNonNull(values, Bool.self, forKey: .canContinueInNewChat)
        }

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case currentRevision, retryAfterSeconds, chatId, minimumClientVersion, limit, field
            case decision, outcome, resolvedAt, reason, canContinueInNewChat
        }
    }

    struct Body: Codable, Equatable, Sendable {
        let code: AidenRemoteErrorCode
        let message: String
        let requestId: String
        let retryable: Bool
        let details: Details?
        /// The HTTP `Retry-After` delta-seconds that came with this envelope.
        /// Set by the client from the response header, never decoded from JSON.
        var retryAfterHeaderSeconds: Int? = nil

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
            let values = try decoder.container(keyedBy: CodingKeys.self)
            code = try values.decode(AidenRemoteErrorCode.self, forKey: .code)
            message = try boundedString(
                values,
                forKey: .message,
                maxLength: AidenRemoteProtocol.maxErrorMessageLength,
                field: "message",
                required: true
            )!
            requestId = try boundedString(
                values,
                forKey: .requestId,
                maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "requestId",
                required: true
            )!
            retryable = try values.decode(Bool.self, forKey: .retryable)
            details = try decodeOptionalNonNull(values, Details.self, forKey: .details)
        }

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case code, message, requestId, retryable, details
        }
    }

    /// The shortest and longest wait the clients honor for a server-provided
    /// retry delay. A zero or missing value still waits at least a second, and
    /// a long value never parks a draft or a stream for more than a minute.
    static let retryAfterBoundsSeconds: ClosedRange<Int> = 1...60

    /// Parses an HTTP `Retry-After` header. Only the delta-seconds form is
    /// accepted; an HTTP-date or a malformed value is ignored.
    static func retryAfterHeaderSeconds(_ value: String?) -> Int? {
        guard let trimmed = value?.trimmingCharacters(in: .whitespaces),
            !trimmed.isEmpty, trimmed.count <= 6,
            trimmed.allSatisfy({ $0.isASCII && $0.isNumber }),
            let seconds = Int(trimmed), (0...86_400).contains(seconds)
        else { return nil }
        return seconds
    }

    let error: Body

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: ["error"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        error = try values.decode(Body.self, forKey: .error)
    }

    private enum CodingKeys: String, CodingKey {
        case error
    }
}

extension AidenRemoteErrorEnvelope.Body {
    /// The server's requested wait before retrying, in seconds: the envelope's
    /// `details.retryAfterSeconds` first, then the `Retry-After` header, clamped
    /// to `retryAfterBoundsSeconds`. `nil` when the server named no delay.
    var retryAfterDelaySeconds: Int? {
        guard let raw = details?.retryAfterSeconds ?? retryAfterHeaderSeconds else { return nil }
        let bounds = AidenRemoteErrorEnvelope.retryAfterBoundsSeconds
        return min(max(raw, bounds.lowerBound), bounds.upperBound)
    }
}

/// Aiden On The Go question prompts share the Mac-owned `ask_user_question`
/// grammar. Wire decoders enforce the same bounds the host validates so a
/// malformed prompt fails closed instead of reaching the card UI.
struct AidenRemoteQuestionOption: Codable, Equatable, Sendable {
    let label: String
    let description: String

    init(label: String, description: String) {
        self.label = label
        self.description = description
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        label = try boundedString(
            values,
            forKey: .label,
            maxLength: AidenRemoteProtocol.maxQuestionOptionLabelLength,
            field: "label",
            required: true
        )!
        description = try boundedString(
            values,
            forKey: .description,
            maxLength: AidenRemoteProtocol.maxQuestionOptionDescriptionLength,
            field: "description",
            required: true
        )!
        guard !AidenRemoteQuestionGrammar.reservedOptionLabels.contains(label) else {
            throw AidenRemoteContractError.unsafePayloadField("label")
        }
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case label, description
    }
}

enum AidenRemoteQuestionGrammar {
    /// Labels the host reserves for its own composer affordances; a prompt
    /// carrying one cannot be an authentic option.
    static let reservedOptionLabels: Set<String> = ["Other", "Type something.", "Next"]

    static func validate(_ questions: [AidenRemoteQuestion]) throws {
        guard (1...AidenRemoteProtocol.maxQuestionCount).contains(questions.count),
            Set(questions.map(\.question)).count == questions.count
        else {
            throw AidenRemoteContractError.unsafePayloadField("questions")
        }
    }
}

struct AidenRemoteQuestion: Codable, Equatable, Sendable {
    let question: String
    let header: String
    let multiSelect: Bool
    let options: [AidenRemoteQuestionOption]

    init(question: String, header: String, multiSelect: Bool, options: [AidenRemoteQuestionOption]) {
        self.question = question
        self.header = header
        self.multiSelect = multiSelect
        self.options = options
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        question = try boundedString(
            values,
            forKey: .question,
            maxLength: AidenRemoteProtocol.maxQuestionLength,
            field: "question",
            required: true
        )!
        header = try boundedString(
            values,
            forKey: .header,
            maxLength: AidenRemoteProtocol.maxQuestionHeaderLength,
            field: "header",
            required: true
        )!
        multiSelect = try values.decode(Bool.self, forKey: .multiSelect)
        options = try values.decode([AidenRemoteQuestionOption].self, forKey: .options)
        guard
            (AidenRemoteProtocol.minQuestionOptions...AidenRemoteProtocol.maxQuestionOptions)
                .contains(options.count),
            Set(options.map(\.label)).count == options.count
        else {
            throw AidenRemoteContractError.unsafePayloadField("options")
        }
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case question, header, multiSelect, options
    }
}

struct AidenStreamPendingQuestion: Codable, Equatable, Sendable {
    let promptId: String
    let streamId: String
    let chatId: String
    let toolCallId: String
    let questions: [AidenRemoteQuestion]
    let expiresAt: Date

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        promptId = try boundedString(
            values,
            forKey: .promptId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "promptId",
            required: true
        )!
        streamId = try boundedString(
            values,
            forKey: .streamId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "streamId",
            required: true
        )!
        chatId = try boundedString(
            values,
            forKey: .chatId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "chatId",
            required: true
        )!
        toolCallId = try boundedString(
            values,
            forKey: .toolCallId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "toolCallId",
            required: true
        )!
        questions = try values.decode([AidenRemoteQuestion].self, forKey: .questions)
        try AidenRemoteQuestionGrammar.validate(questions)
        expiresAt = try values.decode(Date.self, forKey: .expiresAt)
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case promptId, streamId, chatId, toolCallId, questions, expiresAt
    }
}

struct AidenStreamQuestionSnapshot: Codable, Equatable, Sendable {
    let question: AidenStreamPendingQuestion?
}

/// The `question_required` journal payload carries the prompt identity and the
/// bounded question list; stream/chat identity comes from the event envelope.
struct AidenQuestionRequiredPayload: Codable, Equatable, Sendable {
    let promptId: String
    let questions: [AidenRemoteQuestion]
    let expiresAt: Date

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        promptId = try boundedString(
            values,
            forKey: .promptId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "promptId",
            required: true
        )!
        questions = try values.decode([AidenRemoteQuestion].self, forKey: .questions)
        try AidenRemoteQuestionGrammar.validate(questions)
        expiresAt = try values.decode(Date.self, forKey: .expiresAt)
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case promptId, questions, expiresAt
    }
}

/// One answer per addressed question index. `option` selects a single label,
/// `multi` selects unique labels on a multi-select question, and `custom`
/// carries bounded free text.
enum AidenQuestionAnswer: Codable, Equatable, Sendable {
    case option(questionIndex: Int, answer: String)
    case custom(questionIndex: Int, answer: String)
    case multi(questionIndex: Int, selected: [String])

    var questionIndex: Int {
        switch self {
        case .option(let index, _), .custom(let index, _), .multi(let index, _):
            index
        }
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: ["questionIndex", "kind", "answer", "selected"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let index = try values.decode(Int.self, forKey: .questionIndex)
        guard index >= 0 else {
            throw AidenRemoteContractError.unsafePayloadField("questionIndex")
        }
        let kind = try values.decode(String.self, forKey: .kind)
        let expectedKeys: Set<String>
        switch kind {
        case "option", "custom":
            expectedKeys = ["questionIndex", "kind", "answer"]
        case "multi":
            expectedKeys = ["questionIndex", "kind", "selected"]
        default:
            throw AidenRemoteContractError.unsafePayloadField("kind")
        }
        guard Set(dynamic.allKeys.map(\.stringValue)) == expectedKeys else {
            throw AidenRemoteContractError.unsafePayloadField("kind")
        }
        switch kind {
        case "option":
            let answer = try boundedString(
                values,
                forKey: .answer,
                maxLength: AidenRemoteProtocol.maxQuestionOptionLabelLength,
                field: "answer",
                required: true
            )!
            self = .option(questionIndex: index, answer: answer)
        case "custom":
            let answer = try boundedString(
                values,
                forKey: .answer,
                maxLength: AidenRemoteProtocol.maxQuestionCustomAnswerLength,
                field: "answer",
                required: true
            )!
            self = .custom(questionIndex: index, answer: answer)
        default:
            let selected = try values.decode([String].self, forKey: .selected)
            guard !selected.isEmpty,
                selected.count <= AidenRemoteProtocol.maxQuestionOptions,
                Set(selected).count == selected.count,
                selected.allSatisfy({
                    !$0.isEmpty
                        && $0.unicodeScalars.count <= AidenRemoteProtocol.maxQuestionOptionLabelLength
                })
            else {
                throw AidenRemoteContractError.unsafePayloadField("selected")
            }
            self = .multi(questionIndex: index, selected: selected)
        }
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(questionIndex, forKey: .questionIndex)
        switch self {
        case .option(_, let answer):
            try values.encode("option", forKey: .kind)
            try values.encode(answer, forKey: .answer)
        case .custom(_, let answer):
            try values.encode("custom", forKey: .kind)
            try values.encode(answer, forKey: .answer)
        case .multi(_, let selected):
            try values.encode("multi", forKey: .kind)
            try values.encode(selected, forKey: .selected)
        }
    }

    private enum CodingKeys: String, CodingKey {
        case questionIndex, kind, answer, selected
    }
}

struct AidenQuestionRespondRequest: Codable, Equatable, Sendable {
    let cancelled: Bool
    let answers: [AidenQuestionAnswer]
}

struct AidenQuestionRespondResponse: Codable, Equatable, Sendable {
    let promptId: String
    let resolvedAt: Date
}

enum AidenSnapshotReason: String, Codable, Equatable, Sendable {
    case gap
    case reset
}

struct AidenRemoteEventPayload: Codable, Equatable, Sendable {
    let chatId: String?
    let turnId: String?
    let reason: AidenSnapshotReason?
    let nextSequence: Int?
    let state: String?
    let text: String?
    let toolId: String?
    let name: String?
    let status: String?
    let label: String?
    let timeline: AidenGenerationTimeline?
    let approvalId: String?
    let summary: String?
    let expiresAt: Date?
    let messageId: String?
    let code: AidenRemoteErrorCode?
    let message: String?
    let source: String?
    private let wirePresentKeys: Set<String>

    var presentKeys: Set<String> {
        wirePresentKeys
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        guard dynamic.allKeys.count <= AidenRemoteProtocol.maxEventPayloadProperties else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        wirePresentKeys = Set(dynamic.allKeys.map(\.stringValue))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        chatId = try boundedString(
            values,
            forKey: .chatId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "chatId"
        )
        turnId = try boundedString(
            values,
            forKey: .turnId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "turnId"
        )
        if let rawReason = try boundedString(values, forKey: .reason, maxLength: 16, field: "reason") {
            guard let parsed = AidenSnapshotReason(rawValue: rawReason) else {
                throw AidenRemoteContractError.unsafePayloadField("reason")
            }
            reason = parsed
        } else {
            reason = nil
        }
        nextSequence = try decodeOptionalNonNull(values, Int.self, forKey: .nextSequence)
        state = try boundedString(values, forKey: .state, maxLength: 64, field: "state")
        text = try boundedString(
            values,
            forKey: .text,
            maxLength: AidenRemoteProtocol.maxTextLength,
            field: "text"
        )
        toolId = try boundedString(
            values,
            forKey: .toolId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "toolId"
        )
        name = try boundedString(
            values,
            forKey: .name,
            maxLength: AidenRemoteProtocol.maxToolNameLength,
            field: "name"
        )
        status = try boundedString(values, forKey: .status, maxLength: 32, field: "status")
        label = try boundedString(
            values,
            forKey: .label,
            maxLength: AidenRemoteProtocol.maxTimelineLabelLength,
            field: "label"
        )
        timeline = try decodeOptionalNonNull(values, AidenGenerationTimeline.self, forKey: .timeline)
        if let timeline, !timeline.isRendererSafe {
            throw AidenRemoteContractError.unsafePayloadField("timeline")
        }
        approvalId = try boundedString(
            values,
            forKey: .approvalId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "approvalId"
        )
        summary = try boundedString(
            values,
            forKey: .summary,
            maxLength: AidenRemoteProtocol.maxApprovalSummaryLength,
            field: "summary"
        )
        expiresAt = try decodeOptionalNonNull(values, Date.self, forKey: .expiresAt)
        messageId = try boundedString(
            values,
            forKey: .messageId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "messageId"
        )
        code = try decodeOptionalNonNull(values, AidenRemoteErrorCode.self, forKey: .code)
        message = try boundedString(
            values,
            forKey: .message,
            maxLength: AidenRemoteProtocol.maxErrorMessageLength,
            field: "message"
        )
        source = try boundedString(values, forKey: .source, maxLength: 32, field: "source")
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case chatId, turnId, reason, nextSequence, state, text, toolId, name, status, label, timeline
        case approvalId, summary, expiresAt, messageId, code, message, source
    }
}

private indirect enum AidenUnknownJSONValue: Decodable {
    case object
    case array
    case scalar

    init(from decoder: Decoder) throws {
        guard decoder.codingPath.count <= AidenRemoteProtocol.maxJSONNestingDepth else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        if let values = try? decoder.container(keyedBy: AidenDynamicCodingKey.self) {
            for key in values.allKeys {
                if AidenRemoteProtocol.forbiddenWireKeys.contains(key.stringValue) {
                    throw AidenRemoteContractError.unsafePayloadField(key.stringValue)
                }
                _ = try values.decode(AidenUnknownJSONValue.self, forKey: key)
            }
            self = .object
            return
        }
        if var values = try? decoder.unkeyedContainer() {
            while !values.isAtEnd { _ = try values.decode(AidenUnknownJSONValue.self) }
            self = .array
            return
        }
        let value = try decoder.singleValueContainer()
        if value.decodeNil()
            || (try? value.decode(Bool.self)) != nil
            || (try? value.decode(Int64.self)) != nil
            || (try? value.decode(Double.self)) != nil
            || (try? value.decode(String.self)) != nil
        {
            self = .scalar
            return
        }
        throw DecodingError.dataCorruptedError(in: value, debugDescription: "Unsupported JSON value.")
    }
}

private struct AidenUnknownEventPayload: Decodable {
    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        guard values.allKeys.count <= AidenRemoteProtocol.maxEventPayloadProperties else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        for key in values.allKeys {
            if AidenRemoteProtocol.forbiddenWireKeys.contains(key.stringValue) {
                throw AidenRemoteContractError.unsafePayloadField(key.stringValue)
            }
            _ = try values.decode(AidenUnknownJSONValue.self, forKey: key)
        }
    }
}

struct AidenRemoteStreamEvent: Decodable, Equatable, Sendable {
    let protocolVersion: Int
    let streamId: String
    let sequence: Int
    let timestamp: Date
    let type: AidenRemoteEventType
    let terminal: Bool
    let payload: AidenRemoteEventPayload?
    /// Progress events carry their versioned, direct snapshot payload here.
    /// They intentionally do not share the turn transcript payload envelope.
    let taskProgress: AidenRemoteChatTaskProgress?
    let agentRoster: AidenRemoteChatAgentRoster?
    /// `question_required` carries the bounded prompt payload here rather than
    /// the flat transcript payload envelope.
    let questionPrompt: AidenQuestionRequiredPayload?

    var shouldApply: Bool { AidenRemoteEventType.v1Known.contains(type) }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case protocolVersion, streamId, sequence, timestamp, type, terminal, payload
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        guard dynamic.allKeys.count <= AidenRemoteProtocol.maxEventEnvelopeProperties else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        let envelopeKeys = Set(CodingKeys.allCases.map(\.stringValue))
        for key in dynamic.allKeys where !envelopeKeys.contains(key.stringValue) {
            if AidenRemoteProtocol.forbiddenWireKeys.contains(key.stringValue) {
                throw AidenRemoteContractError.unsafePayloadField(key.stringValue)
            }
            _ = try dynamic.decode(AidenUnknownJSONValue.self, forKey: key)
        }
        let values = try decoder.container(keyedBy: CodingKeys.self)
        protocolVersion = try values.decode(Int.self, forKey: .protocolVersion)
        guard protocolVersion == AidenRemoteProtocol.version else {
            throw AidenRemoteContractError.invalidProtocolVersion
        }
        streamId = try values.decode(String.self, forKey: .streamId)
        guard !streamId.isEmpty, streamId.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength else {
            throw AidenRemoteContractError.invalidStreamIdentity
        }
        sequence = try values.decode(Int.self, forKey: .sequence)
        guard (1...AidenRemoteProtocol.maxSafeInteger).contains(sequence) else {
            throw AidenRemoteContractError.invalidSequence
        }
        timestamp = try values.decode(Date.self, forKey: .timestamp)
        type = try values.decode(AidenRemoteEventType.self, forKey: .type)
        guard !type.rawValue.isEmpty,
            type.rawValue.unicodeScalars.count <= AidenRemoteProtocol.maxEventTypeLength
        else {
            throw AidenRemoteContractError.unsafePayloadField("type")
        }
        terminal = try values.decode(Bool.self, forKey: .terminal)
        if !AidenRemoteEventType.v1Known.contains(type) {
            guard !terminal else { throw AidenRemoteContractError.unknownTerminalEvent(type.rawValue) }
            _ = try values.decode(AidenUnknownEventPayload.self, forKey: .payload)
            payload = nil
            taskProgress = nil
            agentRoster = nil
            questionPrompt = nil
            return
        }
        guard terminal == type.isTerminal else {
            throw AidenRemoteContractError.invalidTerminalClassification
        }
        if type == .appControlsChanged {
            let invalidation = try values.decode(AidenAppControlsInvalidation.self, forKey: .payload)
            guard invalidation.revision >= 0 else { throw AidenRemoteContractError.invalidSequence }
            payload = nil
            taskProgress = nil
            agentRoster = nil
            questionPrompt = nil
            return
        }
        if type == .taskUpdate {
            let progress = try values.decode(AidenRemoteChatTaskProgress.self, forKey: .payload)
            guard progress.chatId == streamId else {
                throw AidenRemoteContractError.invalidStreamIdentity
            }
            taskProgress = progress
            agentRoster = nil
            questionPrompt = nil
            payload = nil
            return
        }
        if type == .agentsUpdate {
            let roster = try values.decode(AidenRemoteChatAgentRoster.self, forKey: .payload)
            guard roster.chatId == streamId else {
                throw AidenRemoteContractError.invalidStreamIdentity
            }
            taskProgress = nil
            agentRoster = roster
            questionPrompt = nil
            payload = nil
            return
        }
        if type == .questionRequired {
            taskProgress = nil
            agentRoster = nil
            questionPrompt = try values.decode(AidenQuestionRequiredPayload.self, forKey: .payload)
            payload = nil
            return
        }
        let decodedPayload = try values.decode(AidenRemoteEventPayload.self, forKey: .payload)
        let requiredKeys: Set<String>
        switch type {
        case .snapshot: requiredKeys = ["chatId", "turnId", "nextSequence"]
        case .status: requiredKeys = ["state"]
        case .textDelta, .reasoningDelta: requiredKeys = ["text"]
        case .toolStarted: requiredKeys = ["toolId", "name"]
        case .toolFinished: requiredKeys = ["toolId", "status"]
        case .timeline: requiredKeys = ["timeline"]
        case .approvalRequired: requiredKeys = ["approvalId", "summary", "expiresAt"]
        case .done: requiredKeys = ["messageId"]
        case .error: requiredKeys = ["code", "message"]
        case .cancelled: requiredKeys = ["source"]
        case .heartbeat: requiredKeys = []
        default: requiredKeys = []
        }
        let allowedKeys = type == .snapshot ? requiredKeys.union(["reason"]) : requiredKeys
        if let unsupported = decodedPayload.presentKeys.subtracting(allowedKeys).first {
            throw AidenRemoteContractError.unsafePayloadField(unsupported)
        }
        guard requiredKeys.isSubset(of: decodedPayload.presentKeys) else {
            throw AidenRemoteContractError.unsafePayloadField("missing-required-field")
        }
        if type == .status,
            let state = decodedPayload.state,
            !["queued", "running", "waiting_for_approval", "reconciling"].contains(state)
        {
            throw AidenRemoteContractError.unsafePayloadField("state")
        }
        if type == .snapshot,
            let nextSequence = decodedPayload.nextSequence,
            !(1...AidenRemoteProtocol.maxSafeInteger).contains(nextSequence)
        {
            throw AidenRemoteContractError.unsafePayloadField("nextSequence")
        }
        if type == .toolFinished,
            let status = decodedPayload.status,
            !["succeeded", "failed", "cancelled"].contains(status)
        {
            throw AidenRemoteContractError.unsafePayloadField("status")
        }
        if type == .cancelled,
            let source = decodedPayload.source,
            !["device", "server"].contains(source)
        {
            throw AidenRemoteContractError.unsafePayloadField("source")
        }
        payload = decodedPayload
        taskProgress = nil
        agentRoster = nil
        questionPrompt = nil
    }
}

enum AidenRemoteChatTaskStatus: String, Codable, Sendable {
    case pending
    case inProgress = "in_progress"
    case completed
    case deleted
}

enum AidenRemoteChatTaskAvailability: String, Codable, Sendable {
    case ready
    case unavailable
}

enum AidenRemoteChatTaskUnavailableReason: String, Codable, Sendable {
    case storageNotEnabled = "storage_not_enabled"
    case invalidSnapshot = "invalid_snapshot"
    case unsupported
}

struct AidenRemoteChatTask: Decodable, Equatable, Sendable, Identifiable {
    let id: Int
    let subject: String
    let status: AidenRemoteChatTaskStatus
    let activeForm: String?
    let blockedBy: [Int]?

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set(["id", "subject", "status", "activeForm", "blockedBy"])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        id = try values.decode(Int.self, forKey: .id)
        guard (1...AidenRemoteProtocol.maxSafeInteger).contains(id) else {
            throw AidenRemoteContractError.unsafePayloadField("task.id")
        }
        subject = try boundedString(
            values,
            forKey: .subject,
            maxLength: 512,
            field: "task.subject",
            required: true
        )!
        status = try values.decode(AidenRemoteChatTaskStatus.self, forKey: .status)
        activeForm = try boundedString(
            values,
            forKey: .activeForm,
            maxLength: 512,
            field: "task.activeForm"
        )
        if values.contains(.blockedBy) {
            let entries = try values.decode([Int].self, forKey: .blockedBy)
            guard entries.count <= 256,
                Set(entries).count == entries.count,
                entries.allSatisfy({ (1...AidenRemoteProtocol.maxSafeInteger).contains($0) })
            else {
                throw AidenRemoteContractError.unsafePayloadField("task.blockedBy")
            }
            blockedBy = entries
        } else {
            blockedBy = nil
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, subject, status, activeForm, blockedBy
    }
}

struct AidenRemoteChatTaskProgress: Decodable, Equatable, Sendable {
    let version: Int
    let chatId: String
    let availability: AidenRemoteChatTaskAvailability
    let unavailableReason: AidenRemoteChatTaskUnavailableReason?
    let epoch: String
    let revision: Int
    let updatedAt: AidenRemoteTimestamp
    let tasks: [AidenRemoteChatTask]

    var isAvailable: Bool { availability == .ready }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set([
                "version", "chatId", "availability", "unavailableReason", "epoch",
                "revision", "updatedAt", "tasks",
            ])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        version = try values.decode(Int.self, forKey: .version)
        guard version == 1 else { throw AidenRemoteContractError.invalidProtocolVersion }
        chatId = try boundedString(
            values,
            forKey: .chatId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "taskProgress.chatId",
            required: true
        )!
        availability = try values.decode(AidenRemoteChatTaskAvailability.self, forKey: .availability)
        epoch = try boundedProgressIdentifier(
            values,
            forKey: .epoch,
            maxLength: 64,
            field: "taskProgress.epoch",
            required: true
        )!
        revision = try values.decode(Int.self, forKey: .revision)
        guard (1...AidenRemoteProtocol.maxSafeInteger).contains(revision) else {
            throw AidenRemoteContractError.unsafePayloadField("taskProgress.revision")
        }
        updatedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt)
        tasks = try values.decode([AidenRemoteChatTask].self, forKey: .tasks)
        guard tasks.count <= 256 else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        let taskIDs = Set(tasks.map(\.id))
        guard taskIDs.count == tasks.count,
            tasks.filter({ $0.status == .inProgress }).count <= 1,
            tasks.allSatisfy({ task in
                task.blockedBy?.allSatisfy { dependency in
                    dependency != task.id && taskIDs.contains(dependency)
                } ?? true
            })
        else {
            throw AidenRemoteContractError.unsafePayloadField("taskProgress.tasks")
        }
        // Dependencies are a bounded DAG: each task may point only to a
        // listed task, and a hostile cycle must never make the UI claim a
        // meaningful order or active step.
        var indegree = Dictionary(uniqueKeysWithValues: tasks.map { ($0.id, $0.blockedBy?.count ?? 0) })
        var dependents: [Int: [Int]] = [:]
        for task in tasks {
            for dependency in task.blockedBy ?? [] {
                dependents[dependency, default: []].append(task.id)
            }
        }
        var ready = tasks.compactMap { indegree[$0.id] == 0 ? $0.id : nil }
        var visited = 0
        var nextIndex = 0
        while nextIndex < ready.count {
            let id = ready[nextIndex]
            nextIndex += 1
            visited += 1
            for dependent in dependents[id] ?? [] {
                guard let value = indegree[dependent] else { continue }
                let nextValue = value - 1
                indegree[dependent] = nextValue
                if nextValue == 0 { ready.append(dependent) }
            }
        }
        guard visited == tasks.count else {
            throw AidenRemoteContractError.unsafePayloadField("taskProgress.dependencies")
        }
        if values.contains(.unavailableReason) {
            unavailableReason = try values.decode(
                AidenRemoteChatTaskUnavailableReason.self,
                forKey: .unavailableReason
            )
        } else {
            unavailableReason = nil
        }
        switch availability {
        case .ready:
            guard unavailableReason == nil else {
                throw AidenRemoteContractError.unsafePayloadField("taskProgress.unavailableReason")
            }
        case .unavailable:
            guard unavailableReason != nil, tasks.isEmpty else {
                throw AidenRemoteContractError.unsafePayloadField("taskProgress.unavailable")
            }
        }
    }

    private enum CodingKeys: String, CodingKey {
        case version, chatId, availability, unavailableReason, epoch, revision, updatedAt, tasks
    }
}

enum AidenRemoteChatAgentState: String, Codable, Sendable {
    case queued
    case starting
    case running
    case needsAttention = "needs_attention"
    case completed
    case failed
    case timedOut = "timed_out"
    case interrupted
    case stopped
    case unknown

    var isTerminal: Bool {
        switch self {
        case .completed, .failed, .timedOut, .interrupted, .stopped, .unknown:
            return true
        case .queued, .starting, .running, .needsAttention:
            return false
        }
    }
}

enum AidenRemoteChatAgentRole: String, Codable, Sendable {
    case scout
    case planner
    case reviewer
    case implementer
}

enum AidenRemoteChatAgentMilestone: String, Codable, Sendable {
    case reading
    case listing
    case matching
    case searching
    case inspecting
    case composing
    case verifying
    case workflowStarted = "workflow_started"
    case stageCompleted = "stage_completed"
    case laneBlocked = "lane_blocked"
    case stageSkipped = "stage_skipped"
    case stageReused = "stage_reused"
}

enum AidenRemoteChatAgentAcceptanceStatus: String, Codable, Sendable {
    case pending
    case pendingReview = "pending_review"
    case accepted
    case rejected
}

enum AidenRemoteChatAgentNotice: String, Codable, Sendable {
    case taskTruncated = "task_truncated"
    case reportTruncated = "report_truncated"
    case displayFiltered = "display_filtered"
}

enum AidenRemoteChatAgentRosterUnavailableReason: String, Codable, Sendable {
    case unsupported
    case invalidSnapshot = "invalid_snapshot"
}

struct AidenRemoteChatPreviousTurn: Decodable, Equatable, Sendable, Identifiable {
    let turnId: String
    let startedAt: AidenRemoteTimestamp

    var id: String { turnId }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: ["turnId", "startedAt"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        turnId = try boundedProgressIdentifier(
            values,
            forKey: .turnId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "agentRoster.previousTurns.turnId",
            required: true
        )!
        startedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .startedAt)
    }

    private enum CodingKeys: String, CodingKey { case turnId, startedAt }
}

enum AidenRemoteChatAgentWorktreeDisposition: String, Codable, Equatable, Sendable {
    case active
    case cleaned
    case retainedDirty = "retained_dirty"
    case retainedCommits = "retained_commits"
    case discarded
}

struct AidenRemoteChatAgentWorktree: Decodable, Equatable, Sendable {
    enum CodingKeys: String, CodingKey {
        case branch
        case disposition
        case changedFileCount
        case aheadCommitCount
        case changedFiles
        case truncated
        case statLine
    }

    let branch: String
    let disposition: AidenRemoteChatAgentWorktreeDisposition
    let changedFileCount: Int
    let aheadCommitCount: Int
    let changedFiles: [String]
    let truncated: Bool
    let statLine: String?

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set([
                "branch", "disposition", "changedFileCount", "aheadCommitCount",
                "changedFiles", "truncated", "statLine",
            ])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let decodedBranch = try boundedString(
            values,
            forKey: .branch,
            maxLength: 120,
            field: "agent.worktree.branch",
            required: true
        )!
        guard !decodedBranch.hasPrefix("-"),
            !decodedBranch.contains(".."),
            !decodedBranch.contains("@{"),
            decodedBranch.rangeOfCharacter(from: .whitespacesAndNewlines) == nil
        else {
            throw AidenRemoteContractError.unsafePayloadField("agent.worktree.branch")
        }
        branch = decodedBranch
        disposition = try values.decode(AidenRemoteChatAgentWorktreeDisposition.self, forKey: .disposition)
        let decodedChangedCount = try values.decode(Int.self, forKey: .changedFileCount)
        let decodedAheadCount = try values.decode(Int.self, forKey: .aheadCommitCount)
        guard (0...AidenRemoteProtocol.maxSafeInteger).contains(decodedChangedCount),
            (0...AidenRemoteProtocol.maxSafeInteger).contains(decodedAheadCount)
        else {
            throw AidenRemoteContractError.unsafePayloadField("agent.worktree.counts")
        }
        changedFileCount = decodedChangedCount
        aheadCommitCount = decodedAheadCount
        let decodedFiles = try values.decode([String].self, forKey: .changedFiles)
        guard decodedFiles.count <= 50,
            Set(decodedFiles).count == decodedFiles.count,
            decodedFiles.count <= decodedChangedCount
        else {
            throw AidenRemoteContractError.unsafePayloadField("agent.worktree.changedFiles")
        }
        for filePath in decodedFiles {
            guard !filePath.isEmpty,
                filePath.unicodeScalars.count <= 240,
                !filePath.hasPrefix("/"),
                !filePath.hasPrefix("~"),
                !filePath.contains("\\"),
                !(filePath.count >= 2 && filePath[filePath.startIndex].isASCII && filePath[filePath.startIndex].isLetter
                    && filePath[filePath.index(after: filePath.startIndex)] == ":")
            else {
                throw AidenRemoteContractError.unsafePayloadField("agent.worktree.changedFiles")
            }
            let segments = filePath.split(separator: "/", omittingEmptySubsequences: false)
            guard !segments.contains(where: { $0.isEmpty || $0 == "." || $0 == ".." }) else {
                throw AidenRemoteContractError.unsafePayloadField("agent.worktree.changedFiles")
            }
        }
        changedFiles = decodedFiles
        let decodedTruncated = try values.decode(Bool.self, forKey: .truncated)
        if decodedChangedCount > decodedFiles.count && !decodedTruncated {
            throw AidenRemoteContractError.unsafePayloadField("agent.worktree.truncated")
        }
        truncated = decodedTruncated
        statLine = try boundedString(
            values,
            forKey: .statLine,
            maxLength: 160,
            field: "agent.worktree.statLine"
        )
    }
}

enum AidenRemoteChatAgentExecution: String, Codable, Sendable {
    case foreground
    case background
}

enum AidenRemoteChatAgentQuestionKind: String, Codable, Sendable {
    case needDecision = "need_decision"
    case interviewRequest = "interview_request"
}

struct AidenRemoteChatAgentQuestion: Decodable, Equatable, Sendable {
    let questionId: String
    let kind: AidenRemoteChatAgentQuestionKind
    let summary: String
    let options: [String]?
    let askedAt: AidenRemoteTimestamp
    let expiresAt: AidenRemoteTimestamp

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set(["questionId", "kind", "summary", "options", "askedAt", "expiresAt"])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        questionId = try boundedProgressIdentifier(
            values,
            forKey: .questionId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "agent.pendingQuestion.questionId",
            required: true
        )!
        kind = try values.decode(AidenRemoteChatAgentQuestionKind.self, forKey: .kind)
        summary = try boundedString(
            values,
            forKey: .summary,
            maxLength: 500,
            field: "agent.pendingQuestion.summary",
            required: true
        )!
        if values.contains(.options) {
            let decoded = try values.decode([String].self, forKey: .options)
            guard (2...5).contains(decoded.count) else {
                throw AidenRemoteContractError.unsafePayloadField("agent.pendingQuestion.options")
            }
            var seen = Set<String>()
            options = try decoded.map { option in
                guard !option.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                    option.unicodeScalars.count <= 120,
                    seen.insert(option).inserted
                else {
                    throw AidenRemoteContractError.unsafePayloadField("agent.pendingQuestion.options")
                }
                return option
            }
        } else {
            options = nil
        }
        askedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .askedAt)
        expiresAt = try values.decode(AidenRemoteTimestamp.self, forKey: .expiresAt)
        guard AidenRemoteTimestamp.isOrdered(createdAt: askedAt, updatedAt: expiresAt) else {
            throw AidenRemoteContractError.unsafePayloadField("agent.pendingQuestion.expiresAt")
        }
    }

    private enum CodingKeys: String, CodingKey {
        case questionId, kind, summary, options, askedAt, expiresAt
    }
}

enum AidenRemoteChatAgentEffort: String, Decodable, Equatable, Sendable {
    case off
    case low
    case medium
    case high
    case xhigh
    case max
}

struct AidenRemoteChatAgentUsage: Decodable, Equatable, Sendable {
    let inputTokens: Int
    let outputTokens: Int
    let cacheReadTokens: Int
    let cacheWriteTokens: Int
    let turns: Int
    let estimatedCostUsd: Double?

    private enum CodingKeys: String, CodingKey {
        case inputTokens
        case outputTokens
        case cacheReadTokens
        case cacheWriteTokens
        case turns
        case estimatedCostUsd
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set([
                "inputTokens", "outputTokens", "cacheReadTokens",
                "cacheWriteTokens", "turns", "estimatedCostUsd",
            ])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        func nonNeg(_ key: CodingKeys, _ field: String) throws -> Int {
            let v = try values.decode(Int.self, forKey: key)
            guard (0...AidenRemoteProtocol.maxSafeInteger).contains(v) else {
                throw AidenRemoteContractError.unsafePayloadField(field)
            }
            return v
        }
        inputTokens = try nonNeg(.inputTokens, "agent.usage.inputTokens")
        outputTokens = try nonNeg(.outputTokens, "agent.usage.outputTokens")
        cacheReadTokens = try nonNeg(.cacheReadTokens, "agent.usage.cacheReadTokens")
        cacheWriteTokens = try nonNeg(.cacheWriteTokens, "agent.usage.cacheWriteTokens")
        turns = try nonNeg(.turns, "agent.usage.turns")
        if let cost = try decodeOptionalNonNull(values, Double.self, forKey: .estimatedCostUsd) {
            guard cost.isFinite && cost >= 0 else {
                throw AidenRemoteContractError.unsafePayloadField("agent.usage.estimatedCostUsd")
            }
            estimatedCostUsd = cost
        } else {
            estimatedCostUsd = nil
        }
    }
}

enum AidenRemoteChatAgentWatchdogStatus: String, Decodable, Equatable, Sendable {
    case passed
    case concern
    case blocked
    case unavailable
}

enum AidenRemoteChatAgentWorkflowLaneStatus: String, Decodable, Equatable, Sendable {
    case running
    case completed
    case blocked
    case failed
    case skipped
}

enum AidenRemoteChatAgentWorkflowIsolation: String, Decodable, Equatable, Sendable {
    case shared
    case laneWorktree = "lane-worktree"
}

struct AidenRemoteChatAgentWorkflow: Decodable, Equatable, Sendable {
    let workflowId: String
    let workflowLabel: String?
    let laneId: String
    let laneLabel: String?
    let laneIndex: Int
    let stageKey: String
    let stageIndex: Int
    let stageCount: Int
    let laneStatus: AidenRemoteChatAgentWorkflowLaneStatus
    let blockedByStageKey: String?
    let isolation: AidenRemoteChatAgentWorkflowIsolation?

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set([
                "workflowId", "workflowLabel", "laneId", "laneLabel", "laneIndex",
                "stageKey", "stageIndex", "stageCount", "laneStatus", "blockedByStageKey", "isolation",
            ])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        workflowId = try boundedProgressIdentifier(
            values,
            forKey: .workflowId,
            maxLength: 64,
            field: "agent.workflow.workflowId",
            required: true
        )!
        if let rawWorkflowLabel = try boundedString(
            values,
            forKey: .workflowLabel,
            maxLength: 120,
            field: "agent.workflow.workflowLabel"
        ) {
            guard !rawWorkflowLabel.contains("\n"), !rawWorkflowLabel.contains("\r") else {
                throw AidenRemoteContractError.unsafePayloadField("agent.workflow.workflowLabel")
            }
            workflowLabel = rawWorkflowLabel
        } else {
            workflowLabel = nil
        }
        laneId = try boundedProgressIdentifier(
            values,
            forKey: .laneId,
            maxLength: 64,
            field: "agent.workflow.laneId",
            required: true
        )!
        if let rawLaneLabel = try boundedString(
            values,
            forKey: .laneLabel,
            maxLength: 120,
            field: "agent.workflow.laneLabel"
        ) {
            guard !rawLaneLabel.contains("\n"), !rawLaneLabel.contains("\r") else {
                throw AidenRemoteContractError.unsafePayloadField("agent.workflow.laneLabel")
            }
            laneLabel = rawLaneLabel
        } else {
            laneLabel = nil
        }
        laneIndex = try values.decode(Int.self, forKey: .laneIndex)
        guard laneIndex >= 0 && laneIndex < 8 else {
            throw AidenRemoteContractError.unsafePayloadField("agent.workflow.laneIndex")
        }
        stageKey = try boundedProgressIdentifier(
            values,
            forKey: .stageKey,
            maxLength: 64,
            field: "agent.workflow.stageKey",
            required: true
        )!
        stageCount = try values.decode(Int.self, forKey: .stageCount)
        guard stageCount >= 1 && stageCount <= 8 else {
            throw AidenRemoteContractError.unsafePayloadField("agent.workflow.stageCount")
        }
        stageIndex = try values.decode(Int.self, forKey: .stageIndex)
        guard stageIndex >= 0 && stageIndex < stageCount else {
            throw AidenRemoteContractError.unsafePayloadField("agent.workflow.stageIndex")
        }
        laneStatus = try values.decode(AidenRemoteChatAgentWorkflowLaneStatus.self, forKey: .laneStatus)
        blockedByStageKey = try boundedProgressIdentifier(
            values,
            forKey: .blockedByStageKey,
            maxLength: 64,
            field: "agent.workflow.blockedByStageKey",
            required: false
        )
        isolation = try decodeOptionalNonNull(values, AidenRemoteChatAgentWorkflowIsolation.self, forKey: .isolation)
    }

    private enum CodingKeys: String, CodingKey {
        case workflowId, workflowLabel, laneId, laneLabel, laneIndex
        case stageKey, stageIndex, stageCount, laneStatus, blockedByStageKey, isolation
    }
}

struct AidenRemoteChatAgent: Decodable, Equatable, Sendable, Identifiable {
    let agentId: String
    let parentAgentId: String?
    let depth: Int
    let revision: Int
    let role: AidenRemoteChatAgentRole
    let label: String
    let taskPreview: String
    let state: AidenRemoteChatAgentState
    let activity: String?
    let startedAt: AidenRemoteTimestamp
    let updatedAt: AidenRemoteTimestamp
    let finishedAt: AidenRemoteTimestamp?
    let modelId: String
    let turns: Int
    let tools: Int
    let tokens: Int
    let milestones: [AidenRemoteChatAgentMilestone]?
    let notices: [AidenRemoteChatAgentNotice]?
    let error: String?
    let warnings: [String]?
    let worktree: AidenRemoteChatAgentWorktree?
    let execution: AidenRemoteChatAgentExecution?
    let pendingQuestion: AidenRemoteChatAgentQuestion?
    let acceptanceStatus: AidenRemoteChatAgentAcceptanceStatus?
    let agentName: String?
    let modelLabel: String?
    let effort: AidenRemoteChatAgentEffort?
    let usage: AidenRemoteChatAgentUsage?
    let watchdogStatus: AidenRemoteChatAgentWatchdogStatus?
    let workflow: AidenRemoteChatAgentWorkflow?
    let canResumeWorkflow: Bool?

    var id: String { agentId }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set([
                "agentId", "parentAgentId", "depth", "revision", "role", "label",
                "taskPreview", "state", "activity", "startedAt", "updatedAt", "finishedAt",
                "modelId", "turns", "tools", "tokens", "milestones", "notices", "error", "warnings",
                "worktree", "execution", "pendingQuestion", "acceptanceStatus", "agentName",
                "modelLabel", "effort", "usage", "watchdogStatus", "workflow", "canResumeWorkflow",
            ])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        agentId = try boundedProgressIdentifier(
            values,
            forKey: .agentId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "agent.agentId",
            required: true
        )!
        parentAgentId = try boundedProgressIdentifier(
            values,
            forKey: .parentAgentId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "agent.parentAgentId"
        )
        depth = try values.decode(Int.self, forKey: .depth)
        guard (1...8).contains(depth),
            (depth >= 2) == (parentAgentId != nil),
            parentAgentId != agentId
        else {
            throw AidenRemoteContractError.unsafePayloadField("agent.depth")
        }
        revision = try values.decode(Int.self, forKey: .revision)
        guard (1...AidenRemoteProtocol.maxSafeInteger).contains(revision) else {
            throw AidenRemoteContractError.unsafePayloadField("agent.revision")
        }
        role = try values.decode(AidenRemoteChatAgentRole.self, forKey: .role)
        label = try boundedString(
            values,
            forKey: .label,
            maxLength: 120,
            field: "agent.label",
            required: true
        )!
        taskPreview = try boundedString(
            values,
            forKey: .taskPreview,
            maxLength: 240,
            field: "agent.taskPreview",
            required: true
        )!
        state = try values.decode(AidenRemoteChatAgentState.self, forKey: .state)
        activity = try boundedString(
            values,
            forKey: .activity,
            maxLength: 160,
            field: "agent.activity"
        )
        startedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .startedAt)
        updatedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt)
        guard AidenRemoteTimestamp.isOrdered(createdAt: startedAt, updatedAt: updatedAt) else {
            throw AidenRemoteContractError.unsafePayloadField("agent.updatedAt")
        }
        finishedAt = try decodeOptionalNonNull(values, AidenRemoteTimestamp.self, forKey: .finishedAt)
        if let finishedAt,
            !AidenRemoteTimestamp.isOrdered(createdAt: startedAt, updatedAt: finishedAt)
        {
            throw AidenRemoteContractError.unsafePayloadField("agent.finishedAt")
        }
        modelId = try boundedString(
            values,
            forKey: .modelId,
            maxLength: 160,
            field: "agent.modelId",
            required: true
        )!
        turns = try Self.nonNegativeInt(values, key: .turns, field: "agent.turns")
        tools = try Self.nonNegativeInt(values, key: .tools, field: "agent.tools")
        tokens = try Self.nonNegativeInt(values, key: .tokens, field: "agent.tokens")
        milestones = try Self.decodeUniqueEnums(
            values,
            key: .milestones,
            maxCount: 12,
            field: "agent.milestones"
        )
        notices = try Self.decodeUniqueEnums(
            values,
            key: .notices,
            maxCount: 3,
            field: "agent.notices"
        )
        error = try boundedString(
            values,
            forKey: .error,
            maxLength: 240,
            field: "agent.error"
        )
        if values.contains(.warnings) {
            let decoded = try values.decode([String].self, forKey: .warnings)
            guard decoded.count <= 5 else {
                throw AidenRemoteContractError.unsafePayloadField("agent.warnings")
            }
            warnings = try decoded.map { warning in
                guard !warning.isEmpty, warning.unicodeScalars.count <= 240 else {
                    throw AidenRemoteContractError.unsafePayloadField("agent.warning")
                }
                return warning
            }
        } else {
            warnings = nil
        }
        guard state.isTerminal == (finishedAt != nil) else {
            throw AidenRemoteContractError.unsafePayloadField("agent.finishedAt")
        }
        if !state.isTerminal,
            error != nil || (warnings?.isEmpty == false) || notices?.contains(.reportTruncated) == true
        {
            throw AidenRemoteContractError.unsafePayloadField("agent.terminal-fields")
        }
        worktree = try decodeOptionalNonNull(values, AidenRemoteChatAgentWorktree.self, forKey: .worktree)
        execution = try decodeOptionalNonNull(values, AidenRemoteChatAgentExecution.self, forKey: .execution)
        pendingQuestion = try decodeOptionalNonNull(values, AidenRemoteChatAgentQuestion.self, forKey: .pendingQuestion)
        if state.isTerminal, pendingQuestion != nil {
            throw AidenRemoteContractError.unsafePayloadField("agent.pendingQuestion")
        }
        acceptanceStatus = try decodeOptionalNonNull(
            values, AidenRemoteChatAgentAcceptanceStatus.self, forKey: .acceptanceStatus)
        if let rawAgentName = try decodeOptionalNonNull(values, String.self, forKey: .agentName) {
            let scalars = rawAgentName.unicodeScalars
            guard (1...64).contains(scalars.count),
                let first = scalars.first,
                ("a"..."z").contains(first) || ("0"..."9").contains(first),
                scalars.allSatisfy({ ("a"..."z").contains($0) || ("0"..."9").contains($0) || $0 == "_" || $0 == "-" })
            else {
                throw AidenRemoteContractError.unsafePayloadField("agent.agentName")
            }
            agentName = rawAgentName
        } else {
            agentName = nil
        }
        if let rawModelLabel = try boundedString(
            values,
            forKey: .modelLabel,
            maxLength: 120,
            field: "agent.modelLabel"
        ) {
            guard !rawModelLabel.contains("\n"), !rawModelLabel.contains("\r") else {
                throw AidenRemoteContractError.unsafePayloadField("agent.modelLabel")
            }
            modelLabel = rawModelLabel
        } else {
            modelLabel = nil
        }
        effort = try decodeOptionalNonNull(values, AidenRemoteChatAgentEffort.self, forKey: .effort)
        usage = try decodeOptionalNonNull(values, AidenRemoteChatAgentUsage.self, forKey: .usage)
        watchdogStatus = try decodeOptionalNonNull(
            values, AidenRemoteChatAgentWatchdogStatus.self, forKey: .watchdogStatus)
        workflow = try decodeOptionalNonNull(values, AidenRemoteChatAgentWorkflow.self, forKey: .workflow)
        canResumeWorkflow = try decodeOptionalNonNull(values, Bool.self, forKey: .canResumeWorkflow)
    }

    private static func nonNegativeInt(
        _ values: KeyedDecodingContainer<CodingKeys>,
        key: CodingKeys,
        field: String
    ) throws -> Int {
        let value = try values.decode(Int.self, forKey: key)
        guard (0...AidenRemoteProtocol.maxSafeInteger).contains(value) else {
            throw AidenRemoteContractError.unsafePayloadField(field)
        }
        return value
    }

    private static func decodeUniqueEnums<Value: RawRepresentable & Decodable & Hashable>(
        _ values: KeyedDecodingContainer<CodingKeys>,
        key: CodingKeys,
        maxCount: Int,
        field: String
    ) throws -> [Value]? where Value.RawValue == String {
        guard values.contains(key) else { return nil }
        let decoded = try values.decode([Value].self, forKey: key)
        guard decoded.count <= maxCount, Set(decoded).count == decoded.count else {
            throw AidenRemoteContractError.unsafePayloadField(field)
        }
        return decoded
    }

    private enum CodingKeys: String, CodingKey {
        case agentId, parentAgentId, depth, revision, role, label, taskPreview, state, activity
        case startedAt, updatedAt, finishedAt, modelId, turns, tools, tokens, milestones, notices
        case error, warnings, worktree, execution, pendingQuestion, acceptanceStatus, agentName
        case modelLabel, effort, usage, watchdogStatus, workflow, canResumeWorkflow
    }
}

struct AidenRemoteChatAgentRoster: Decodable, Equatable, Sendable {
    let version: Int
    let chatId: String
    let turnId: String?
    let previousTurns: [AidenRemoteChatPreviousTurn]
    let availability: AidenRemoteChatTaskAvailability
    let unavailableReason: AidenRemoteChatAgentRosterUnavailableReason?
    let epoch: String
    let revision: Int
    let updatedAt: AidenRemoteTimestamp
    let agents: [AidenRemoteChatAgent]

    var isAvailable: Bool { availability == .ready }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set([
                "version", "chatId", "turnId", "availability", "unavailableReason", "epoch",
                "revision", "updatedAt", "agents", "previousTurns",
            ])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        version = try values.decode(Int.self, forKey: .version)
        guard version == 1 else { throw AidenRemoteContractError.invalidProtocolVersion }
        chatId = try boundedString(
            values,
            forKey: .chatId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "agentRoster.chatId",
            required: true
        )!
        turnId = try boundedProgressIdentifier(
            values,
            forKey: .turnId,
            maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "agentRoster.turnId"
        )
        if values.contains(.previousTurns) {
            previousTurns = try values.decode(
                [AidenRemoteChatPreviousTurn].self,
                forKey: .previousTurns
            )
        } else {
            previousTurns = []
        }
        let decodedTurnId = turnId
        guard previousTurns.count <= AidenRemoteProtocol.maxChatPreviousTurns,
            Set(previousTurns.map(\.turnId)).count == previousTurns.count,
            !previousTurns.contains(where: { $0.turnId == decodedTurnId })
        else {
            throw AidenRemoteContractError.unsafePayloadField("agentRoster.previousTurns")
        }
        if previousTurns.count > 1 {
            for index in 1..<previousTurns.count {
                guard
                    AidenRemoteTimestamp.isOrdered(
                        createdAt: previousTurns[index].startedAt,
                        updatedAt: previousTurns[index - 1].startedAt
                    )
                else {
                    throw AidenRemoteContractError.unsafePayloadField("agentRoster.previousTurns")
                }
            }
        }
        availability = try values.decode(AidenRemoteChatTaskAvailability.self, forKey: .availability)
        epoch = try boundedProgressIdentifier(
            values,
            forKey: .epoch,
            maxLength: 64,
            field: "agentRoster.epoch",
            required: true
        )!
        revision = try values.decode(Int.self, forKey: .revision)
        guard (1...AidenRemoteProtocol.maxSafeInteger).contains(revision) else {
            throw AidenRemoteContractError.unsafePayloadField("agentRoster.revision")
        }
        updatedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt)
        agents = try values.decode([AidenRemoteChatAgent].self, forKey: .agents)
        guard agents.count <= 64 else { throw AidenRemoteContractError.payloadTooLarge }
        let agentIDs = Set(agents.map(\.agentId))
        guard agentIDs.count == agents.count,
            agents.allSatisfy({ agent in
                agent.parentAgentId.map(agentIDs.contains) ?? true
            })
        else {
            throw AidenRemoteContractError.unsafePayloadField("agentRoster.agents")
        }
        if values.contains(.unavailableReason) {
            unavailableReason = try values.decode(
                AidenRemoteChatAgentRosterUnavailableReason.self,
                forKey: .unavailableReason
            )
        } else {
            unavailableReason = nil
        }
        switch availability {
        case .ready:
            guard unavailableReason == nil,
                agents.isEmpty || turnId != nil
            else {
                throw AidenRemoteContractError.unsafePayloadField("agentRoster.turnId")
            }
        case .unavailable:
            guard unavailableReason != nil, agents.isEmpty else {
                throw AidenRemoteContractError.unsafePayloadField("agentRoster.unavailable")
            }
        }
    }

    private enum CodingKeys: String, CodingKey {
        case version, chatId, turnId, previousTurns, availability, unavailableReason, epoch, revision, updatedAt, agents
    }
}

/// Invocable-skill catalog (GET /chats/{chatId}/skills). Entries carry the same
/// bounded, renderer-safe projection the desktop slash palette consumes: an
/// opaque invocation lease plus safe display metadata — never skill paths,
/// instructions, fingerprints, or registry internals.
enum AidenRemoteSkillSource: String, Codable, Sendable {
    case builtin
    case configured
    case workspace
    case global
}

struct AidenRemoteSkillCatalogEntry: Decodable, Equatable, Sendable, Identifiable {
    let invocationId: String
    let name: String
    let description: String
    let source: AidenRemoteSkillSource
    let available: Bool
    let unavailableReason: String?

    var id: String { invocationId }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(
            dynamic,
            allowed: Set([
                "invocationId", "name", "description", "source", "available", "unavailableReason",
            ])
        )
        let values = try decoder.container(keyedBy: CodingKeys.self)
        invocationId = try boundedString(
            values,
            forKey: .invocationId,
            maxLength: 64,
            field: "skill.invocationId",
            required: true
        )!
        // The lease is a fixed opaque format, not a general identifier;
        // accepting anything wider would let a poisoned catalog mint client-
        // side lease shapes the host grammar never issued.
        let leaseScalars = Array(invocationId.unicodeScalars)
        let validLeaseFormat =
            invocationId.hasPrefix("sk1_") && leaseScalars.count == 47
            && leaseScalars.dropFirst(4).allSatisfy { scalar in
                (scalar.value >= 48 && scalar.value <= 57) || (scalar.value >= 65 && scalar.value <= 90)
                    || (scalar.value >= 97 && scalar.value <= 122) || scalar.value == 95 || scalar.value == 45
            }
        guard validLeaseFormat else {
            throw AidenRemoteContractError.unsafePayloadField("skill.invocationId")
        }
        name = try boundedString(
            values,
            forKey: .name,
            maxLength: 80,
            field: "skill.name",
            required: true
        )!
        // A skill with no description frontmatter legitimately projects "".
        description = try boundedString(
            values,
            forKey: .description,
            maxLength: 240,
            field: "skill.description",
            required: true,
            allowEmpty: true
        )!
        source = try values.decode(AidenRemoteSkillSource.self, forKey: .source)
        available = try values.decode(Bool.self, forKey: .available)
        unavailableReason = try boundedString(
            values,
            forKey: .unavailableReason,
            maxLength: 160,
            field: "skill.unavailableReason"
        )
        guard available == (unavailableReason == nil) else {
            throw AidenRemoteContractError.unsafePayloadField("skill.unavailableReason")
        }
    }

    private enum CodingKeys: String, CodingKey {
        case invocationId, name, description, source, available, unavailableReason
    }
}

struct AidenRemoteSkillCatalog: Decodable, Equatable, Sendable {
    let skills: [AidenRemoteSkillCatalogEntry]

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: ["skills"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        skills = try values.decode([AidenRemoteSkillCatalogEntry].self, forKey: .skills)
        guard skills.count <= 500,
            Set(skills.map(\.invocationId)).count == skills.count
        else {
            throw AidenRemoteContractError.unsafePayloadField("skillCatalog.skills")
        }
    }

    private enum CodingKeys: String, CodingKey { case skills }
}

/// Opaque invocation lease redeemed on POST /chats/{chatId}/turns. The Mac
/// resolves, expands, and binds it to the appended user message exactly like a
/// desktop slash selection; the client never expands skill content itself.
struct AidenSkillInvocation: Codable, Equatable, Sendable {
    var version = 1
    let invocationId: String
    let displayName: String
    let source: AidenRemoteSkillSource

    init(entry: AidenRemoteSkillCatalogEntry) {
        invocationId = entry.invocationId
        displayName = entry.name
        source = entry.source
    }
}

struct AidenRemoteDeviceCapabilitiesUpdateRequest: Decodable, Equatable, Sendable {
    let accepts: [AidenRemoteCapability]

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: ["accepts"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        accepts = try values.decode([AidenRemoteCapability].self, forKey: .accepts)
        let allowed = Set([
            AidenRemoteCapability.tasksRead, .agentsRead, .questionsRespond, .skillsInvoke, .appControlsRead,
            .appControlsRespond,
        ])
        guard !accepts.isEmpty,
            accepts.count <= allowed.count,
            Set(accepts).count == accepts.count,
            Set(accepts).isSubset(of: allowed)
        else {
            throw AidenRemoteContractError.unsafePayloadField("accepts")
        }
    }

    private enum CodingKeys: String, CodingKey { case accepts }
}

struct AidenRemoteDeviceCapabilitiesUpdateResponse: Decodable, Equatable, Sendable {
    let capabilities: [AidenRemoteCapability]

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: ["capabilities"])
        let values = try decoder.container(keyedBy: CodingKeys.self)
        capabilities = try values.decode([AidenRemoteCapability].self, forKey: .capabilities)
        let known = Set(AidenRemoteCapability.phoneNegotiable)
        guard capabilities.count <= known.count,
            Set(capabilities).count == capabilities.count,
            Set(capabilities).isSubset(of: known),
            !capabilities.contains(.botWrite) || capabilities.contains(.botRead)
        else {
            throw AidenRemoteContractError.unsafePayloadField("capabilities")
        }
    }

    private enum CodingKeys: String, CodingKey { case capabilities }
}

/// The pairing wire types production decodes. The full shared contract
/// fixture decoder lives in the test target (`AidenRemoteContractFixture`).
enum AidenRemotePairing {
    struct Health: Decodable {
        let ok: Bool
        let protocolVersion: Int

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
            let values = try decoder.container(keyedBy: CodingKeys.self)
            ok = try values.decode(Bool.self, forKey: .ok)
            guard ok else { throw AidenRemoteContractError.unsafePayloadField("ok") }
            protocolVersion = try values.decode(Int.self, forKey: .protocolVersion)
            guard protocolVersion == AidenRemoteProtocol.version else {
                throw AidenRemoteContractError.invalidProtocolVersion
            }
        }

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case ok, protocolVersion
        }
    }

    struct ManualPairingBootstrap: Decodable, Equatable {
        static let kindValue = "aiden-manual-pairing-v1"

        let kind: String
        let protocolVersion: Int
        let sessionId: String
        let expiresAt: Date
        let rawExpiresAt: String
        let salt: Data
        let nonce: Data
        let ciphertext: Data
        let tag: Data

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
            let values = try decoder.container(keyedBy: CodingKeys.self)
            kind = try values.decode(String.self, forKey: .kind)
            protocolVersion = try values.decode(Int.self, forKey: .protocolVersion)
            sessionId = try values.decode(String.self, forKey: .sessionId)
            rawExpiresAt = try values.decode(String.self, forKey: .expiresAt)
            guard let parsedExpiry = AidenStrictRFC3339Date.date(from: rawExpiresAt) else {
                throw AidenManualPairingError.invalidBootstrap
            }
            expiresAt = parsedExpiry
            let rawSalt = try values.decode(String.self, forKey: .salt)
            let rawNonce = try values.decode(String.self, forKey: .nonce)
            let rawCiphertext = try values.decode(String.self, forKey: .ciphertext)
            let rawTag = try values.decode(String.self, forKey: .tag)
            guard rawSalt.count == 22,
                rawNonce.count == 16,
                (2...5_462).contains(rawCiphertext.count),
                rawTag.count == 22,
                let decodedSalt = rawSalt.canonicalBase64URLDecoded,
                let decodedNonce = rawNonce.canonicalBase64URLDecoded,
                let decodedCiphertext = rawCiphertext.canonicalBase64URLDecoded,
                let decodedTag = rawTag.canonicalBase64URLDecoded
            else {
                throw AidenManualPairingError.invalidBootstrap
            }
            salt = decodedSalt
            nonce = decodedNonce
            ciphertext = decodedCiphertext
            tag = decodedTag
        }

        @discardableResult
        func validated(at now: Date = Date()) throws -> Self {
            guard kind == Self.kindValue,
                protocolVersion == AidenRemoteProtocol.version,
                sessionId.range(
                    of: "^pairing_[A-Za-z0-9_-]{32}$",
                    options: .regularExpression
                ) != nil,
                expiresAt > now,
                expiresAt.timeIntervalSince(now) <= 5 * 60,
                salt.count == 16,
                nonce.count == 12,
                !ciphertext.isEmpty,
                ciphertext.count <= AidenRemoteProtocol.maxPairingPayloadBytes,
                tag.count == 16
            else {
                throw AidenManualPairingError.invalidBootstrap
            }
            return self
        }

        var keyDerivationInfo: Data {
            Data("\(Self.kindValue)\n\(sessionId)".utf8)
        }

        var additionalAuthenticatedData: Data {
            Data("\(Self.kindValue)\n\(sessionId)\n\(rawExpiresAt)".utf8)
        }

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case kind, protocolVersion, sessionId, expiresAt, salt, nonce, ciphertext, tag
        }
    }

    struct PairingBootstrap: Codable, Equatable {
        let protocolVersion: Int
        let instanceId: String
        let endpoint: URL
        fileprivate let rawEndpoint: String
        let serverSpkiSha256: String
        let secret: String
        let expiresAt: Date

        init(
            protocolVersion: Int,
            instanceId: String,
            endpoint: URL,
            serverSpkiSha256: String,
            secret: String,
            expiresAt: Date
        ) {
            self.protocolVersion = protocolVersion
            self.instanceId = instanceId
            self.endpoint = endpoint
            self.rawEndpoint = endpoint.absoluteString
            self.serverSpkiSha256 = serverSpkiSha256
            self.secret = secret
            self.expiresAt = expiresAt
        }

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
            let values = try decoder.container(keyedBy: CodingKeys.self)
            protocolVersion = try values.decode(Int.self, forKey: .protocolVersion)
            instanceId = try boundedString(
                values,
                forKey: .instanceId,
                maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "instanceId",
                required: true
            )!
            let rawEndpoint = try values.decode(String.self, forKey: .endpoint)
            guard isCanonicalAidenEndpoint(rawEndpoint), let endpoint = URL(string: rawEndpoint) else {
                throw AidenPairingBootstrapError.invalidEndpoint
            }
            self.endpoint = endpoint
            self.rawEndpoint = rawEndpoint
            serverSpkiSha256 = try values.decode(String.self, forKey: .serverSpkiSha256)
            secret = try values.decode(String.self, forKey: .secret)
            expiresAt = try values.decode(Date.self, forKey: .expiresAt)
        }

        @discardableResult
        func validated(at now: Date = Date()) throws -> Self {
            guard protocolVersion == AidenRemoteProtocol.version else {
                throw AidenPairingBootstrapError.unsupportedProtocol
            }
            guard !instanceId.isEmpty,
                instanceId.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength
            else {
                throw AidenPairingBootstrapError.invalidInstance
            }
            guard isCanonicalAidenEndpoint(rawEndpoint) else {
                throw AidenPairingBootstrapError.invalidEndpoint
            }
            guard
                serverSpkiSha256.range(
                    of: "^sha256/[A-Za-z0-9+/]{43}=$",
                    options: .regularExpression
                ) != nil
            else {
                throw AidenPairingBootstrapError.invalidFingerprint
            }
            let encodedFingerprint = String(serverSpkiSha256.dropFirst("sha256/".count))
            guard serverSpkiSha256.hasPrefix("sha256/"),
                let fingerprint = Data(base64Encoded: encodedFingerprint),
                fingerprint.count == 32
            else {
                throw AidenPairingBootstrapError.invalidFingerprint
            }
            guard secret.base64URLDecoded?.count == 32,
                secret.range(of: "^[A-Za-z0-9_-]{43}$", options: .regularExpression) != nil
            else {
                throw AidenPairingBootstrapError.weakSecret
            }
            guard expiresAt > now else { throw AidenPairingBootstrapError.expired }
            guard expiresAt.timeIntervalSince(now) <= 5 * 60 else {
                throw AidenPairingBootstrapError.excessiveTTL
            }
            return self
        }

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case protocolVersion, instanceId, endpoint, serverSpkiSha256, secret, expiresAt
        }
    }

    struct PairingTrust: Codable, Equatable, Sendable {
        enum Mode: String, Codable, Sendable {
            case privateCA = "private-ca"
            case system
        }

        let mode: Mode
        let caCertificateDerBase64: String?

        init(mode: Mode, caCertificateDerBase64: String? = nil) {
            self.mode = mode
            self.caCertificateDerBase64 = caCertificateDerBase64
        }

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
            let values = try decoder.container(keyedBy: CodingKeys.self)
            mode = try values.decode(Mode.self, forKey: .mode)
            caCertificateDerBase64 = try values.decodeIfPresent(
                String.self,
                forKey: .caCertificateDerBase64
            )
            _ = try validated()
        }

        @discardableResult
        func validated() throws -> Self {
            switch mode {
            case .system:
                guard caCertificateDerBase64 == nil else {
                    throw AidenPairingPayloadError.invalidTrust
                }
            case .privateCA:
                guard let value = caCertificateDerBase64,
                    !value.isEmpty,
                    let data = Data(base64Encoded: value),
                    data.count <= AidenRemoteProtocol.maxPairingPayloadBytes,
                    data.base64EncodedString() == value
                else {
                    throw AidenPairingPayloadError.invalidCACertificateData
                }
            }
            return self
        }

        var caCertificateDER: Data? {
            guard mode == .privateCA,
                let value = caCertificateDerBase64
            else { return nil }
            return Data(base64Encoded: value)
        }

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case mode, caCertificateDerBase64
        }
    }

    struct PairingPayload: Codable, Equatable {
        static let kindValue = "aiden-pairing-v1"

        let kind: String
        let bootstrap: PairingBootstrap
        let trust: PairingTrust

        init(bootstrap: PairingBootstrap, trust: PairingTrust) {
            kind = Self.kindValue
            self.bootstrap = bootstrap
            self.trust = trust
        }

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
            let values = try decoder.container(keyedBy: CodingKeys.self)
            kind = try values.decode(String.self, forKey: .kind)
            guard kind == Self.kindValue else { throw AidenPairingPayloadError.invalidKind }
            bootstrap = try values.decode(PairingBootstrap.self, forKey: .bootstrap)
            trust = try values.decode(PairingTrust.self, forKey: .trust)
        }

        @discardableResult
        func validated(at now: Date = Date()) throws -> Self {
            guard kind == Self.kindValue else { throw AidenPairingPayloadError.invalidKind }
            _ = try bootstrap.validated(at: now)
            _ = try trust.validated()
            return self
        }

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case kind, bootstrap, trust
        }
    }

    struct PairingExchange: Codable, Equatable {
        let protocolVersion: Int
        let instanceId: String
        let deviceId: String
        let credential: String
        let capabilities: [AidenRemoteCapability]
        let endpoint: URL
        fileprivate let rawEndpoint: String
        let serverSpkiSha256: String
        let displayName: String?

        init(
            protocolVersion: Int,
            instanceId: String,
            deviceId: String,
            credential: String,
            capabilities: [AidenRemoteCapability],
            endpoint: URL,
            serverSpkiSha256: String,
            displayName: String? = nil
        ) {
            self.protocolVersion = protocolVersion
            self.instanceId = instanceId
            self.deviceId = deviceId
            self.credential = credential
            self.capabilities = capabilities
            self.endpoint = endpoint
            self.rawEndpoint = endpoint.absoluteString
            self.serverSpkiSha256 = serverSpkiSha256
            self.displayName = displayName
        }

        init(from decoder: Decoder) throws {
            let values = try decoder.container(keyedBy: CodingKeys.self)
            protocolVersion = try values.decode(Int.self, forKey: .protocolVersion)
            instanceId = try boundedString(
                values,
                forKey: .instanceId,
                maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "instanceId",
                required: true
            )!
            deviceId = try boundedString(
                values,
                forKey: .deviceId,
                maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "deviceId",
                required: true
            )!
            credential = try values.decode(String.self, forKey: .credential)
            capabilities = try values.decode([AidenRemoteCapability].self, forKey: .capabilities)
            guard !capabilities.contains(.botWrite) || capabilities.contains(.botRead) else {
                throw AidenRemoteContractError.invalidPairingExchange
            }
            let rawEndpoint = try values.decode(String.self, forKey: .endpoint)
            guard isCanonicalAidenEndpoint(rawEndpoint), let endpoint = URL(string: rawEndpoint) else {
                throw AidenRemoteContractError.invalidPairingExchange
            }
            self.endpoint = endpoint
            self.rawEndpoint = rawEndpoint
            serverSpkiSha256 = try values.decode(String.self, forKey: .serverSpkiSha256)
            displayName = try boundedString(
                values,
                forKey: .displayName,
                maxLength: 80,
                field: "displayName",
                required: false
            )
        }

        func validated(against bootstrap: PairingBootstrap) throws -> Self {
            guard protocolVersion == AidenRemoteProtocol.version,
                !instanceId.isEmpty,
                instanceId.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength,
                !deviceId.isEmpty,
                deviceId.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength,
                instanceId == bootstrap.instanceId,
                isCanonicalAidenEndpoint(rawEndpoint),
                rawEndpoint == bootstrap.rawEndpoint,
                endpoint == bootstrap.endpoint,
                endpoint.absoluteString.utf8.count <= AidenRemoteProtocol.maxEndpointLength,
                serverSpkiSha256 == bootstrap.serverSpkiSha256,
                credential.base64URLDecoded?.count == 32,
                credential.range(of: "^[A-Za-z0-9_-]{43}$", options: .regularExpression) != nil,
                Set(capabilities).count == capabilities.count,
                Set(capabilities).isSubset(of: Set(AidenRemoteCapability.v1Known)),
                !capabilities.contains(.botWrite) || capabilities.contains(.botRead)
            else {
                throw AidenRemoteContractError.invalidPairingExchange
            }
            return self
        }

        private enum CodingKeys: String, CodingKey, CaseIterable {
            case protocolVersion, instanceId, deviceId, credential, capabilities, endpoint, serverSpkiSha256,
                displayName
        }
    }

}

extension String {
    var base64URLDecoded: Data? {
        var value = replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        value += String(repeating: "=", count: (4 - value.count % 4) % 4)
        return Data(base64Encoded: value)
    }

    var canonicalBase64URLDecoded: Data? {
        guard !isEmpty,
            unicodeScalars.allSatisfy({ $0.isASCII }),
            range(of: "^[A-Za-z0-9_-]+$", options: .regularExpression) != nil,
            count % 4 != 1,
            let decoded = base64URLDecoded
        else { return nil }
        let canonical = decoded.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
        return canonical == self ? decoded : nil
    }
}

enum AidenBotPrivateResponseScope {
    case root(String)
    case botClassifiedChat
    case chatList
    case messagesWindow
    case sharedFixture
}

protocol AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { get }
}

/// Bot response DTOs remain additively extensible, but additive data must not
/// become a side channel for Mac-only authority, context, or credential
/// material. Keep this validator scoped to Bot and transcript-free summary
/// responses so the pairing contract's known credential fields remain valid.
private enum AidenBotPrivateResponseValidator {
    private static let chatSummaryForbiddenKeys: Set<String> = [
        "messages", "attachments", "htmlartifacts", "outcome", "timeline", "reasoning",
        "botid", "providerid", "modelid", "preview",
    ]

    private static let childProjectionBases = [
        "children", "subagents", "subagent", "child",
    ]

    // Keep this list aligned with the server's private child-projection
    // segmentation. It intentionally recognizes schema compounds without
    // treating a generic `agent` substring as private.
    private static let childProjectionPartBytes: [[UInt8]] = [
        "lifecycles", "histories", "snapshots", "messages", "controls", "projections",
        "generations", "workspaces", "milestones", "interrupted", "completed", "authority",
        "projection", "generation", "workspace", "terminal", "execution", "warnings",
        "finished", "updated", "started", "lifecycle", "history", "snapshot", "message",
        "counts", "states", "results", "reports", "subagents", "children", "milestone",
        "notices", "activities", "activity", "markdown", "context", "revision", "version",
        "latest", "timed", "failed", "parent", "retry", "models", "turns", "tools",
        "tokens", "items", "count", "state", "control", "result", "report", "subagent",
        "child", "notice", "warning", "preview", "model", "group", "label", "role",
        "depth", "text", "error", "total", "item", "turn", "tool", "token", "tasks",
        "runs", "task", "run", "chat", "at", "out", "of", "ids", "id",
    ].map { Array($0.utf8) }

    private static let normalizedPrivateKeys: Set<String> = {
        var keys: Set<String> = [
            "credential", "credentials", "secret", "secrets", "apikey", "token",
            "accesstoken", "refreshtoken", "header", "headers", "endpoint", "path",
            "prompt", "instructions", "openinggreeting", "argument", "arguments", "args",
            "toolargument", "toolarguments", "toolargs", "result", "results", "toolresult",
            "toolresults", "reasoning", "reasoningcontent", "subagentprojectionnotices",
        ]
        keys.formUnion(AidenRemoteProtocol.forbiddenWireKeys.map(normalize))
        return keys
    }()

    private static let fixtureBotRoots: Set<String> = [
        "chat", "chatSummaries", "botSummary", "botList", "botDetail", "botAvatar", "botCreate",
        "botIdentity", "botConversation", "botConversations",
        "botConversationQuery", "botChatCreate", "botCapabilityCatalog", "botPolicy",
        "botPolicyUpdate", "botAvatarUpload", "botAvatarMetadata",
        "botSession", "botSessionNeedsModel", "botSessionEvents", "botSessionSend",
        "botSessionResume", "botSessionDismiss", "botRoutines", "botRoutineCreate",
        "botRoutineUpdate", "botConnectionRequest", "botPresets", "botPresetCreate",
        "botSessionCards", "botHandoffs", "botAccessRequests", "botPlans", "botAllowed", "botIssues",
        "botMessagingDetail", "botMessagingPatch", "botMessagingSettings", "botMessageNotification",
    ]

    static func validate(_ data: Data, scope: AidenBotPrivateResponseScope) throws {
        let value: Any
        do {
            value = try JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed])
        } catch {
            throw AidenRemoteContractError.invalidJSON
        }

        switch scope {
        case .root(let root):
            try validate(value, root: root, path: [])
        case .botClassifiedChat:
            try validateChildProjectionFields(value)
            if let object = value as? [String: Any] {
                try validate(value, root: object["botId"] is String ? "chat" : "regularChat", path: [])
            }
        case .chatList:
            try validateChildProjectionFields(value)
            if let object = value as? [String: Any], let chats = object["chats"] as? [[String: Any]] {
                for chat in chats {
                    try validate(chat, root: chat["botId"] is String ? "chat" : "regularChat", path: [])
                }
            }
        case .messagesWindow:
            // A window page carries the same message projection as a chat
            // read, so it is held to the same private-field rules, including
            // the Bot classification its revision-23 metadata names.
            try validateChildProjectionFields(value)
            if let object = value as? [String: Any] {
                try validate(value, root: object["botId"] is String ? "chat" : "regularChat", path: [])
            }
        case .sharedFixture:
            guard let object = value as? [String: Any] else {
                throw AidenRemoteContractError.invalidJSON
            }
            for root in fixtureBotRoots {
                if let botValue = object[root] {
                    try validate(botValue, root: root, path: [])
                }
            }
        }
    }

    private static func validate(_ value: Any, root: String, path: [String]) throws {
        if let object = value as? [String: Any] {
            for (key, child) in object {
                let normalizedKey = normalize(key)
                if normalizedPrivateKeys.contains(normalizedKey)
                    || (root.hasPrefix("botOpenWork")
                        && [
                            "url", "filepath", "sourcepath", "resultpath", "transcript", "rawresponse", "rawentries",
                            "messages", "binding", "bindings", "toolname",
                        ].contains(normalizedKey))
                    || (root.hasPrefix("botWatch")
                        && [
                            "accountid", "resourceid", "serverid", "toolname", "binding", "bindings", "sourceid",
                            "fingerprint",
                        ].contains(normalizedKey))
                    || isPrivateChildProjectionKey(normalizedKey)
                    || (root == "chatSummaries" && chatSummaryForbiddenKeys.contains(normalizedKey)),
                    !isAllowedKnownIdentityKey(key, root: root, parentPath: path),
                    !isAllowedRoutineProposalPrompt(key, root: root, object: object),
                    !isAllowedBotUXKey(key, root: root, object: object, parentPath: path)
                {
                    throw AidenRemoteContractError.unsafePayloadField(key)
                }
                try validate(child, root: root, path: path + [key])
            }
            return
        }
        if let array = value as? [Any] {
            for child in array {
                try validate(child, root: root, path: path + ["[]"])
            }
        }
    }

    private static func validateChildProjectionFields(_ value: Any) throws {
        if let object = value as? [String: Any] {
            for (key, child) in object {
                if isPrivateChildProjectionKey(normalize(key)) {
                    throw AidenRemoteContractError.unsafePayloadField(key)
                }
                try validateChildProjectionFields(child)
            }
            return
        }
        if let array = value as? [Any] {
            for child in array {
                try validateChildProjectionFields(child)
            }
        }
    }

    private static func isPrivateChildProjectionKey(_ normalized: String) -> Bool {
        if normalized.hasPrefix("subagentrun") { return true }
        for base in childProjectionBases {
            if normalized == base { return true }
            guard normalized.hasPrefix(base) else { continue }
            let remainder = Array(normalized.dropFirst(base.count).utf8)
            var reachable = Set([0])
            for offset in remainder.indices where reachable.contains(offset) {
                for part in childProjectionPartBytes {
                    let end = offset + part.count
                    guard end <= remainder.count,
                        remainder[offset..<end].elementsEqual(part)
                    else { continue }
                    reachable.insert(end)
                }
            }
            if reachable.contains(remainder.count) { return true }
        }
        return false
    }

    private static func normalize(_ key: String) -> String {
        let scalars = key.unicodeScalars.filter { scalar in
            switch scalar.value {
            case 0x2D, 0x2E, 0x5F,  // -, ., _
                0x0009...0x000D, 0x0020, 0x00A0, 0x1680,
                0x2000...0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000, 0xFEFF:
                return false
            default:
                return true
            }
        }
        return String(String.UnicodeScalarView(scalars))
            .lowercased(with: Locale(identifier: "en_US"))
    }

    /// Revision 27: a `routine_proposal` session entry shows the person the
    /// routine's own prompt before they choose to add it. Only that entry's
    /// `prompt`, inside a Bot session or session event, is allowed.
    private static func isAllowedRoutineProposalPrompt(
        _ key: String,
        root: String,
        object: [String: Any]
    ) -> Bool {
        key == "prompt"
            && ["botSession", "botSessionEvents", "botSessionCards"].contains(root)
            && object["type"] as? String == "routine_proposal"
            && object["proposalId"] is String
    }

    /// Revision 61: a held settings change's proposed `instructions`, a typed
    /// approval card's `arguments` (labelled display rows the card shows), and
    /// a template's `instructions` beside its version.
    private static func isAllowedBotUXKey(
        _ key: String,
        root: String,
        object: [String: Any],
        parentPath: [String]
    ) -> Bool {
        let sessionRoots = ["botSession", "botSessionEvents", "botSessionCards"]
        if key == "instructions", sessionRoots.contains(root) {
            return object["type"] as? String == "settings_change" && object["changeId"] is String
        }
        if key == "arguments", sessionRoots.contains(root) {
            return parentPath.last == "card" && object["kind"] is String && object["buttons"] is [Any]
        }
        if key == "instructions", root == "botPresets" {
            return parentPath == ["presets", "[]"] && object["version"] is NSNumber
        }
        return false
    }

    private static func isAllowedKnownIdentityKey(
        _ key: String,
        root: String,
        parentPath: [String]
    ) -> Bool {
        // A waiting question's `header` is the card's short label, not an HTTP header.
        if key == "header",
            ["botSession", "botSessionNeedsModel", "botSessionEvents"].contains(root),
            Array(parentPath.suffix(3)) == ["question", "questions", "[]"]
        {
            return true
        }
        if key == "reasoning", root == "regularChat", parentPath == ["messages", "[]"] {
            return true
        }
        // Revision 42: the issue act route's receipt is `{ result: ... }`, not a tool result.
        if root == "botIssues", key == "result" {
            return parentPath.isEmpty
                || ["act.response.result", "notOpen.result"].contains((parentPath + [key]).joined(separator: "."))
        }
        if key == "prompt",
            root == "botWatch" && parentPath.isEmpty
                || root == "botWatches" && parentPath == ["watches", "[]"]
        {
            return true
        }
        if key == "result", root == "botWatchTest", parentPath.isEmpty { return true }
        if key == "result" {
            if root == "botOpenWork", parentPath == ["items", "[]", "completion"] { return true }
            if root == "botOpenWorkResult", parentPath == ["snapshot", "items", "[]", "completion"] { return true }
            if root == "botOpenWorkItem", parentPath == ["completion"] { return true }
        }
        guard key == "instructions" || key == "openingGreeting" else { return false }
        if root == "botDetail" || root == "botMessagingDetail" {
            return parentPath.isEmpty
        }
        // Revision 37: the paused Bot detail a `bot:handoffs` device reads.
        if root == "botHandoffs" {
            return key == "instructions" && parentPath == ["pausedDetail"]
        }
        if ["botCreate", "botIdentity"].contains(root) {
            return parentPath.count == 1
                && (parentPath[0] == "request" || parentPath[0] == "response")
        }
        return false
    }
}

extension AidenChat: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope {
        .botClassifiedChat
    }
}

struct AidenChatListResponse: Decodable {
    let chats: [AidenChat]
}

/// One page of `GET /chats/{chatId}/messages` (`chat-messages-window-v1`):
/// messages oldest first, ending just before the requested cursor (or at the
/// newest message), plus whether older visible messages exist. Since contract
/// revision 23 (`chat-messages-window-metadata-v1`) a page also carries the
/// chat metadata a whole-chat read returns, so a refresh from the newest page
/// stays as authoritative for the title and model as `GET /chats/{chatId}`.
struct AidenChatMessagesWindow: Decodable, Equatable, Sendable {
    static let defaultLimit = 50
    static let maximumLimit = 200

    /// The chat metadata carried by a revision-23 page.
    struct Metadata: Equatable, Sendable {
        var workspaceId: String
        var botId: String?
        var title: String
        var titlePending: Bool?
        var providerId: String?
        var modelId: String?
        var createdAt: Date
        var updatedAt: Date
        /// Revision 70: the chat's own thinking level, with its model.
        var thinkingLevel: String? = nil
    }

    let chatId: String
    let revision: String
    let messages: [AidenChatMessage]
    let hasOlder: Bool
    /// Nil from a Mac that predates `chat-messages-window-metadata-v1`.
    let metadata: Metadata?
    /// Fork lineage (revision 21), present on a fork's pages as on its
    /// whole-chat read, so a windowed refresh keeps the lineage row.
    let forkedFrom: AidenChatForkLineage?

    init(
        chatId: String,
        revision: String,
        messages: [AidenChatMessage],
        hasOlder: Bool,
        metadata: Metadata? = nil,
        forkedFrom: AidenChatForkLineage? = nil
    ) {
        self.chatId = chatId
        self.revision = revision
        self.messages = messages
        self.hasOlder = hasOlder
        self.metadata = metadata
        self.forkedFrom = forkedFrom
    }

    /// The chat this page describes, with the page's messages, or nil when the
    /// page carries no metadata and only a whole-chat read can say it.
    var chat: AidenChat? {
        guard let metadata else { return nil }
        return AidenChat(
            id: chatId,
            workspaceId: metadata.workspaceId,
            botId: metadata.botId,
            title: metadata.title,
            providerId: metadata.providerId,
            modelId: metadata.modelId,
            messages: messages,
            createdAt: metadata.createdAt,
            updatedAt: metadata.updatedAt,
            revision: revision,
            titlePending: metadata.titlePending,
            forkedFrom: forkedFrom,
            thinkingLevel: metadata.thinkingLevel
        )
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        chatId = try values.decode(String.self, forKey: .chatId)
        revision = try values.decode(String.self, forKey: .revision)
        messages = try values.decode([AidenChatMessage].self, forKey: .messages)
        hasOlder = try values.decode(Bool.self, forKey: .hasOlder)
        guard !chatId.isEmpty, chatId.utf8.count <= AidenRemoteProtocol.maxIdentifierLength else {
            throw DecodingError.dataCorruptedError(forKey: .chatId, in: values, debugDescription: "Expected a chat ID.")
        }
        guard !revision.isEmpty, revision.utf8.count <= AidenRemoteProtocol.maxIdentifierLength else {
            throw DecodingError.dataCorruptedError(
                forKey: .revision, in: values, debugDescription: "Expected a chat revision.")
        }
        guard messages.count <= Self.maximumLimit,
            Set(messages.map(\.id)).count == messages.count
        else {
            throw DecodingError.dataCorruptedError(
                forKey: .messages,
                in: values,
                debugDescription: "A messages window holds at most 200 unique messages."
            )
        }
        metadata = try Self.decodeMetadata(from: values)
        // Additive lineage, dropped rather than rejecting the page when
        // invalid, as on a whole-chat read.
        forkedFrom = try? values.decodeIfPresent(AidenChatForkLineage.self, forKey: .forkedFrom)
    }

    private static let metadataKeys: [CodingKeys] = [
        .workspaceId, .botId, .title, .titlePending, .providerId, .modelId, .createdAt, .updatedAt,
        .thinkingLevel,
    ]

    /// Revision-23 metadata is all-or-nothing and held to the chat
    /// projection's bounds: a partial set fails closed rather than leaving a
    /// refresh to mix the page's title with a stale model.
    private static func decodeMetadata(
        from values: KeyedDecodingContainer<CodingKeys>
    ) throws -> Metadata? {
        guard metadataKeys.contains(where: { values.contains($0) }) else { return nil }
        func invalid(_ key: CodingKeys, _ reason: String) -> DecodingError {
            DecodingError.dataCorruptedError(forKey: key, in: values, debugDescription: reason)
        }
        func bounded(_ value: String, _ maximum: Int, allowEmpty: Bool = false) -> Bool {
            (allowEmpty || !value.isEmpty) && value.unicodeScalars.count <= maximum
        }
        let workspaceId = try values.decode(String.self, forKey: .workspaceId)
        guard bounded(workspaceId, AidenRemoteProtocol.maxIdentifierLength) else {
            throw invalid(.workspaceId, "Expected a workspace ID.")
        }
        let botId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .botId)
        if let botId {
            guard bounded(botId, AidenRemoteProtocol.maxBotIdentifierLength),
                AidenChat.isPathSafeOpaqueIdentifier(botId)
            else {
                throw invalid(.botId, "Expected a path-safe Bot ID.")
            }
        }
        let title = try values.decode(String.self, forKey: .title)
        guard bounded(title, 1_024, allowEmpty: true) else { throw invalid(.title, "Expected a bounded title.") }
        let titlePending = try aidenDecodeOptionalNonNull(Bool.self, from: values, forKey: .titlePending)
        guard titlePending != false else {
            throw invalid(.titlePending, "titlePending may be omitted or true, but never false.")
        }
        let providerId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .providerId)
        let modelId = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .modelId)
        guard (providerId == nil) == (modelId == nil) else {
            throw invalid(
                providerId == nil ? .providerId : .modelId, "providerId and modelId must be supplied together.")
        }
        if let providerId, !bounded(providerId, 256) { throw invalid(.providerId, "Expected a bounded provider ID.") }
        if let modelId, !bounded(modelId, 512) { throw invalid(.modelId, "Expected a bounded model ID.") }
        let createdAt = try values.decode(AidenRemoteTimestamp.self, forKey: .createdAt)
        let updatedAt = try values.decode(AidenRemoteTimestamp.self, forKey: .updatedAt)
        guard AidenRemoteTimestamp.isOrdered(createdAt: createdAt, updatedAt: updatedAt) else {
            throw invalid(.updatedAt, "updatedAt cannot precede createdAt.")
        }
        let thinkingLevel = try aidenDecodeOptionalNonNull(String.self, from: values, forKey: .thinkingLevel)
        guard AidenChatThinkingLevel.isValid(thinkingLevel, modelId: modelId, botId: botId) else {
            throw invalid(.thinkingLevel, "A chat's thinking level needs its model and is regular-chat-only.")
        }
        return Metadata(
            workspaceId: workspaceId,
            botId: botId,
            title: title,
            titlePending: titlePending,
            providerId: providerId,
            modelId: modelId,
            createdAt: createdAt.date,
            updatedAt: updatedAt.date,
            thinkingLevel: thinkingLevel
        )
    }

    private enum CodingKeys: String, CodingKey {
        case chatId, revision, messages, hasOlder
        case workspaceId, botId, title, titlePending, providerId, modelId, createdAt, updatedAt
        case thinkingLevel
        case forkedFrom
    }
}

extension AidenChatMessagesWindow: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .messagesWindow }
}

extension AidenChatListResponse: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .chatList }
}

extension AidenChatSummaryPage: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope {
        .root("chatSummaries")
    }
}

extension AidenBotAvatarRecipe: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botAvatar") }
}

extension AidenBotSemanticAvatar: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botAvatar") }
}

extension AidenBotAvatarAsset: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botAvatarMetadata") }
}

extension AidenBotAvatarView: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botAvatar") }
}

extension AidenBotSummary: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botSummary") }
}

extension AidenBotList: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botList") }
}

extension AidenBotDetail: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botDetail") }
}

extension AidenBotConversationItem: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botConversation") }
}

extension AidenBotConversationPage: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botConversations") }
}

extension AidenBotChatCreateResponse: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botChatCreate") }
}

extension AidenBotCapabilityOption: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botCapabilityCatalog") }
}

extension AidenBotFileScopeOption: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botCapabilityCatalog") }
}

extension AidenBotModelOption: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botCapabilityCatalog") }
}

extension AidenBotProviderOption: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botCapabilityCatalog") }
}

extension AidenBotCapabilityCatalog: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botCapabilityCatalog") }
}

extension AidenBotCustomSelection: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botPolicy") }
}

extension AidenBotAccessView: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botPolicy") }
}

extension AidenBotSession: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botSession") }
}

extension AidenBotSessionEvent: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botSessionEvents") }
}

extension AidenBotMessageReceipt: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botSessionSend") }
}

extension AidenBotSessionStateView: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botSessionResume") }
}

extension AidenBotRoutine: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botRoutines") }
}

extension AidenBotRoutineList: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botRoutines") }
}

extension AidenBotConnectionRequestReceipt: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botConnectionRequest") }
}

extension AidenBotPresetList: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botPresets") }
}

extension AidenBotPresetCreateResult: AidenBotPrivateResponseScoped {
    static var aidenBotPrivateResponseScope: AidenBotPrivateResponseScope { .root("botPresetCreate") }
}

enum AidenRemoteJSONDecoder {
    static func decode<Value: Decodable>(
        _ type: Value.Type,
        from data: Data,
        maximumBytes: Int = AidenRemoteProtocol.maxJSONBodyBytes
    ) throws -> Value {
        try JSONDecoder.aidenRemote().decodeAidenRemote(type, from: data, maximumBytes: maximumBytes)
    }

    static func decodeSSEEvent(from data: Data) throws -> AidenRemoteStreamEvent {
        try JSONDecoder.aidenRemote().decodeAidenRemoteStreamEvent(from: data)
    }

    static func decodePairingBootstrap(
        from data: Data
    ) throws -> AidenRemotePairing.PairingBootstrap {
        try decode(AidenRemotePairing.PairingBootstrap.self, from: data)
    }

    static func decodePairingPayload(
        from data: Data
    ) throws -> AidenRemotePairing.PairingPayload {
        guard data.count <= AidenRemoteProtocol.maxPairingPayloadBytes else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        return try decode(AidenRemotePairing.PairingPayload.self, from: data)
    }

    static func decodeManualPairingBootstrap(
        from data: Data
    ) throws -> AidenRemotePairing.ManualPairingBootstrap {
        try decode(
            AidenRemotePairing.ManualPairingBootstrap.self,
            from: data,
            maximumBytes: AidenRemoteProtocol.maxPairingPayloadBytes * 2
        )
    }
}

extension JSONDecoder {
    static func aidenRemote() -> JSONDecoder {
        let decoder = JSONDecoder()
        decoder.dateDecodingStrategy = .strictRFC3339
        return decoder
    }

    func decodeAidenRemote<Value: Decodable>(
        _ type: Value.Type,
        from data: Data,
        maximumBytes: Int = AidenRemoteProtocol.maxJSONBodyBytes
    ) throws -> Value {
        guard data.count <= maximumBytes else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        try AidenRawJSONDuplicateKeyScanner.validate(data)
        _ = try decode(AidenUnknownJSONValue.self, from: data)
        if let scopedType = type as? any AidenBotPrivateResponseScoped.Type {
            try AidenBotPrivateResponseValidator.validate(
                data,
                scope: scopedType.aidenBotPrivateResponseScope
            )
        }
        return try decode(type, from: data)
    }

    func decodeAidenRemoteStreamEvent(from data: Data) throws -> AidenRemoteStreamEvent {
        guard data.count <= AidenRemoteProtocol.maxSSEFrameBytes else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        return try decodeAidenRemote(AidenRemoteStreamEvent.self, from: data)
    }
}

/// Retains the exact wire representation alongside Foundation's `Date` value.
/// `Date` does not reliably preserve arbitrary fractional-second precision, so
/// DTO invariants that compare two timestamps must compare their wire values.
struct AidenRemoteTimestamp: Decodable, Equatable, Sendable {
    let rawValue: String
    let date: Date

    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        rawValue = try container.decode(String.self)
        guard let date = AidenStrictRFC3339Date.date(from: rawValue) else {
            throw DecodingError.dataCorruptedError(
                in: container,
                debugDescription: "Expected a strict RFC 3339 timestamp."
            )
        }
        self.date = date
    }

    /// Validates a wire string that was already decoded elsewhere, with the
    /// same strict RFC 3339 rules as `init(from:)`.
    init?(rawValue: String) {
        guard let date = AidenStrictRFC3339Date.date(from: rawValue) else { return nil }
        self.rawValue = rawValue
        self.date = date
    }

    static func isOrdered(createdAt: Self, updatedAt: Self) -> Bool {
        guard
            let comparison = AidenStrictRFC3339Date.compare(
                updatedAt.rawValue,
                createdAt.rawValue
            )
        else {
            return false
        }
        return comparison >= 0
    }
}

private enum AidenStrictRFC3339Date {
    private struct Parsed {
        let date: Date
        let epochSecond: Int64
        let fractionDigits: String
    }

    private static let pattern = try! NSRegularExpression(
        pattern:
            #"^([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2}):([0-9]{2}):([0-9]{2})(\.[0-9]+)?(Z|[+-][0-9]{2}:[0-9]{2})$"#
    )

    static func date(from value: String) -> Date? {
        parsed(from: value)?.date
    }

    static func compare(_ left: String, _ right: String) -> Int? {
        guard let left = parsed(from: left),
            let right = parsed(from: right)
        else {
            return nil
        }
        if left.epochSecond != right.epochSecond {
            return left.epochSecond < right.epochSecond ? -1 : 1
        }

        let width = max(left.fractionDigits.count, right.fractionDigits.count)
        let leftFraction = left.fractionDigits.padding(
            toLength: width,
            withPad: "0",
            startingAt: 0
        )
        let rightFraction = right.fractionDigits.padding(
            toLength: width,
            withPad: "0",
            startingAt: 0
        )
        if leftFraction == rightFraction { return 0 }
        return leftFraction < rightFraction ? -1 : 1
    }

    private static func parsed(from value: String) -> Parsed? {
        let range = NSRange(value.startIndex..<value.endIndex, in: value)
        guard let match = pattern.firstMatch(in: value, options: [], range: range),
            match.range.location == range.location,
            match.range.length == range.length
        else {
            return nil
        }

        func capture(_ index: Int) -> String? {
            let captureRange = match.range(at: index)
            guard captureRange.location != NSNotFound,
                let swiftRange = Range(captureRange, in: value)
            else {
                return nil
            }
            return String(value[swiftRange])
        }

        guard let year = capture(1).flatMap(Int.init),
            let month = capture(2).flatMap(Int.init),
            let day = capture(3).flatMap(Int.init),
            let hour = capture(4).flatMap(Int.init),
            let minute = capture(5).flatMap(Int.init),
            let second = capture(6).flatMap(Int.init),
            let offset = capture(8)
        else {
            return nil
        }

        let leapYear = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
        let daysInMonth: [Int] = [
            31, leapYear ? 29 : 28, 31, 30, 31, 30,
            31, 31, 30, 31, 30, 31,
        ]
        guard (1...12).contains(month),
            (1...daysInMonth[month - 1]).contains(day),
            (0...23).contains(hour),
            (0...59).contains(minute),
            (0...59).contains(second)
        else {
            return nil
        }

        let fractionDigits = capture(7).map { String($0.dropFirst()) } ?? ""
        let milliseconds = Int(String((fractionDigits + "000").prefix(3))) ?? 0
        let offsetHours: Int
        let offsetMinutes: Int
        let offsetSign: Int
        if offset == "Z" {
            offsetHours = 0
            offsetMinutes = 0
            offsetSign = 1
        } else {
            offsetHours = Int(offset.dropFirst().prefix(2)) ?? 0
            offsetMinutes = Int(offset.dropFirst(4).prefix(2)) ?? 0
            offsetSign = offset.first == "+" ? 1 : -1
        }
        guard offsetHours <= 23, offsetMinutes <= 59 else { return nil }

        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(secondsFromGMT: 0)!
        var components = DateComponents()
        components.calendar = calendar
        components.timeZone = calendar.timeZone
        components.year = year
        components.month = month
        components.day = day
        components.hour = hour
        components.minute = minute
        components.second = second
        components.nanosecond = 0
        guard let localWholeSecond = calendar.date(from: components) else { return nil }

        let offsetSeconds = offsetSign * (offsetHours * 60 + offsetMinutes) * 60
        let wholeSecond = localWholeSecond.addingTimeInterval(-TimeInterval(offsetSeconds))
        let epochSecond = wholeSecond.timeIntervalSince1970.rounded()
        guard epochSecond >= Double(Int64.min), epochSecond <= Double(Int64.max) else {
            return nil
        }
        return Parsed(
            date: wholeSecond.addingTimeInterval(TimeInterval(milliseconds) / 1_000),
            epochSecond: Int64(epochSecond),
            fractionDigits: fractionDigits
        )
    }
}

extension JSONDecoder.DateDecodingStrategy {
    fileprivate static let strictRFC3339 = custom { decoder in
        let container = try decoder.singleValueContainer()
        let value = try container.decode(String.self)
        if let date = AidenStrictRFC3339Date.date(from: value) { return date }
        throw DecodingError.dataCorruptedError(
            in: container,
            debugDescription: "Expected a strict RFC 3339 timestamp."
        )
    }
}

// MARK: - Contract revision 24: phone run observation and control

extension AidenRemoteCapability {
    /// Phone-scoped run observation, negotiated only behind `phone-run-control-v1`.
    static let runsObserve = Self(rawValue: "runs:observe")
    /// Phone-scoped run control (Stop, approvals, questions, Steer/Queue).
    static let runsControl = Self(rawValue: "runs:control")
}

enum AidenRemoteRunEndState: String, Codable, Equatable, Sendable {
    case done
    case failed
    case cancelled
}

// MARK: - Scheduled-task approval cards (contract revision 39, `schedule:cards`)

/// The display-only card a host adds to a `schedule_task` approval for a device
/// holding `schedule:cards` and `schedule:read`. It mirrors the host's wire
/// validator exactly: exact keys, enum values, and trimmed, bounded text free of
/// control and bidirectional characters, with lengths in UTF-16 code units.
/// Decoding throws on any violation; approval decoders wrap it with `try?` so an
/// invalid card is dropped and never fails the approval or changes what it allows.
struct AidenApprovalSchedule: Codable, Equatable, Sendable {
    enum Action: String, Codable, CaseIterable, Sendable {
        case create, update, pause, resume, remove
        case runNow = "run_now"
    }

    enum Mode: String, Codable, Sendable {
        case llm, script
    }

    enum Permission: String, Codable, Sendable {
        case readOnly = "read-only"
        case full
    }

    static let nameLimit = 120
    static let cadenceLimit = 200
    static let timezoneLimit = 128
    static let nextRunLimit = 40
    static let workspaceNameLimit = 120
    static let connectorLimit = 16
    static let connectorNameLimit = 120
    static let providerNameLimit = 120
    static let modelNameLimit = 256
    static let contentLimit = 2_000

    let action: Action
    let name: String
    /// Human cadence such as "Every day at 9:00 AM"; never cron syntax.
    let cadence: String
    let timezone: String
    /// The exact RFC 3339 UTC wire value, present only while the task will run on its own.
    let nextRunAt: String?
    let mode: Mode
    let permission: Permission
    let workspaceName: String?
    let connectors: [String]
    let providerName: String?
    let modelName: String?
    let notify: Bool
    /// The task's state once approved: true for a resume, false for a pause.
    let enabled: Bool
    let schedulerEnabled: Bool
    let prompt: String?
    let script: String?
    /// The prompt or script was shortened to fit. Sent only as `true`.
    let truncated: Bool

    /// The next run as an instant, read the way the host's `Date.parse` reads it.
    var nextRun: Date? { nextRunAt.flatMap(Self.utcInstant) }

    /// The card a `schedule_task` approval may show. Any other tool never gets one.
    static func card(_ schedule: AidenApprovalSchedule?, toolName: String) -> AidenApprovalSchedule? {
        toolName == "schedule_task" ? schedule : nil
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case action, name, cadence, timezone, nextRunAt, mode, permission, workspaceName
        case connectors, providerName, modelName, notify, enabled, schedulerEnabled, prompt, script, truncated
    }

    init(
        action: Action,
        name: String,
        cadence: String,
        timezone: String,
        nextRunAt: String? = nil,
        mode: Mode,
        permission: Permission,
        workspaceName: String? = nil,
        connectors: [String] = [],
        providerName: String? = nil,
        modelName: String? = nil,
        notify: Bool,
        enabled: Bool,
        schedulerEnabled: Bool,
        prompt: String? = nil,
        script: String? = nil,
        truncated: Bool = false
    ) {
        self.action = action
        self.name = name
        self.cadence = cadence
        self.timezone = timezone
        self.nextRunAt = nextRunAt
        self.mode = mode
        self.permission = permission
        self.workspaceName = workspaceName
        self.connectors = connectors
        self.providerName = providerName
        self.modelName = modelName
        self.notify = notify
        self.enabled = enabled
        self.schedulerEnabled = schedulerEnabled
        self.prompt = prompt
        self.script = script
        self.truncated = truncated
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        action = try values.decode(Action.self, forKey: .action)
        mode = try values.decode(Mode.self, forKey: .mode)
        permission = try values.decode(Permission.self, forKey: .permission)
        let connectors = try values.decode([String].self, forKey: .connectors)
        guard connectors.count <= Self.connectorLimit,
            connectors.allSatisfy({ Self.isSafeText($0, limit: Self.connectorNameLimit) })
        else {
            throw AidenRemoteContractError.unsafePayloadField("schedule.connectors")
        }
        self.connectors = connectors
        nextRunAt = try Self.optionalText(values, .nextRunAt, limit: Self.nextRunLimit)
        if let nextRunAt, Self.utcInstant(nextRunAt) == nil {
            throw AidenRemoteContractError.unsafePayloadField("schedule.nextRunAt")
        }
        providerName = try Self.optionalText(values, .providerName, limit: Self.providerNameLimit)
        modelName = try Self.optionalText(values, .modelName, limit: Self.modelNameLimit)
        prompt = try Self.optionalText(values, .prompt, limit: Self.contentLimit, multiline: true)
        script = try Self.optionalText(values, .script, limit: Self.contentLimit, multiline: true)
        let matchesMode =
            mode == .llm
            ? script == nil
            : prompt == nil && providerName == nil && modelName == nil
        guard matchesMode else { throw AidenRemoteContractError.unsafePayloadField("schedule.mode") }
        if values.contains(.truncated) {
            guard try values.decode(Bool.self, forKey: .truncated), prompt != nil || script != nil else {
                throw AidenRemoteContractError.unsafePayloadField("schedule.truncated")
            }
            truncated = true
        } else {
            truncated = false
        }
        workspaceName = try Self.optionalText(values, .workspaceName, limit: Self.workspaceNameLimit)
        name = try Self.text(values, .name, limit: Self.nameLimit)
        cadence = try Self.text(values, .cadence, limit: Self.cadenceLimit)
        timezone = try Self.text(values, .timezone, limit: Self.timezoneLimit)
        notify = try values.decode(Bool.self, forKey: .notify)
        enabled = try values.decode(Bool.self, forKey: .enabled)
        schedulerEnabled = try values.decode(Bool.self, forKey: .schedulerEnabled)
    }

    func encode(to encoder: Encoder) throws {
        var values = encoder.container(keyedBy: CodingKeys.self)
        try values.encode(action, forKey: .action)
        try values.encode(name, forKey: .name)
        try values.encode(cadence, forKey: .cadence)
        try values.encode(timezone, forKey: .timezone)
        try values.encodeIfPresent(nextRunAt, forKey: .nextRunAt)
        try values.encode(mode, forKey: .mode)
        try values.encode(permission, forKey: .permission)
        try values.encodeIfPresent(workspaceName, forKey: .workspaceName)
        try values.encode(connectors, forKey: .connectors)
        try values.encodeIfPresent(providerName, forKey: .providerName)
        try values.encodeIfPresent(modelName, forKey: .modelName)
        try values.encode(notify, forKey: .notify)
        try values.encode(enabled, forKey: .enabled)
        try values.encode(schedulerEnabled, forKey: .schedulerEnabled)
        try values.encodeIfPresent(prompt, forKey: .prompt)
        try values.encodeIfPresent(script, forKey: .script)
        if truncated { try values.encode(true, forKey: .truncated) }
    }

    private static func text(
        _ values: KeyedDecodingContainer<CodingKeys>,
        _ key: CodingKeys,
        limit: Int,
        multiline: Bool = false
    ) throws -> String {
        let value = try values.decode(String.self, forKey: key)
        guard isSafeText(value, limit: limit, multiline: multiline) else {
            throw AidenRemoteContractError.unsafePayloadField("schedule.\(key.stringValue)")
        }
        return value
    }

    /// Absent is nil; a present key must hold valid text (`null` included is invalid).
    private static func optionalText(
        _ values: KeyedDecodingContainer<CodingKeys>,
        _ key: CodingKeys,
        limit: Int,
        multiline: Bool = false
    ) throws -> String? {
        guard values.contains(key) else { return nil }
        return try text(values, key, limit: limit, multiline: multiline)
    }

    /// The host's `safeApprovalText`: non-empty, at most `limit` UTF-16 code
    /// units, equal to its own JavaScript `trim()`, and free of control and
    /// bidirectional characters (tab, line feed and carriage return only when
    /// multiline).
    static func isSafeText(_ value: String, limit: Int, multiline: Bool = false) -> Bool {
        let length = value.utf16.count
        guard length > 0, length <= limit,
            let first = value.unicodeScalars.first, let last = value.unicodeScalars.last,
            !isJavaScriptWhitespace(first.value), !isJavaScriptWhitespace(last.value)
        else { return false }
        return !value.unicodeScalars.contains { isUnsafeScalar($0.value, multiline: multiline) }
    }

    /// What JavaScript's `String.prototype.trim` removes. Unlike Foundation's
    /// whitespace set it includes U+FEFF and excludes U+0085.
    private static func isJavaScriptWhitespace(_ value: UInt32) -> Bool {
        switch value {
        case 0x09...0x0D, 0x20, 0xA0, 0x1680, 0x2000...0x200A, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000, 0xFEFF:
            true
        default:
            false
        }
    }

    private static func isUnsafeScalar(_ value: UInt32, multiline: Bool) -> Bool {
        if multiline && (value == 0x09 || value == 0x0A || value == 0x0D) { return false }
        switch value {
        case 0x00...0x1F, 0x7F...0x9F, 0x061C, 0x200E, 0x200F, 0x202A...0x202E, 0x2028, 0x2029, 0x2066...0x2069:
            return true
        default:
            return false
        }
    }

    /// `^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,9})?Z$` read with the
    /// host's `Date.parse` field ranges: day 1...31 rolls into the next month
    /// as JavaScript does, and hour 24 is accepted only as exactly midnight.
    static func utcInstant(_ value: String) -> Date? {
        let bytes = Array(value.utf8)
        guard bytes.count == 20 || (22...30).contains(bytes.count),
            bytes[4] == UInt8(ascii: "-"), bytes[7] == UInt8(ascii: "-"), bytes[10] == UInt8(ascii: "T"),
            bytes[13] == UInt8(ascii: ":"), bytes[16] == UInt8(ascii: ":"), bytes.last == UInt8(ascii: "Z")
        else { return nil }
        func number(_ range: Range<Int>) -> Int? {
            var result = 0
            for index in range {
                guard (UInt8(ascii: "0")...UInt8(ascii: "9")).contains(bytes[index]) else { return nil }
                result = result * 10 + Int(bytes[index] - UInt8(ascii: "0"))
            }
            return result
        }
        guard let year = number(0..<4), let month = number(5..<7), let day = number(8..<10),
            let hour = number(11..<13), let minute = number(14..<16), let second = number(17..<19)
        else { return nil }
        var fractionDigits = 0..<0
        if bytes.count > 20 {
            guard bytes[19] == UInt8(ascii: ".") else { return nil }
            fractionDigits = 20..<(bytes.count - 1)
        }
        // Hour 24 needs every fraction digit zero, as in `Date.parse`.
        guard let fraction = number(fractionDigits),
            (1...12).contains(month), (1...31).contains(day), (0...24).contains(hour),
            (0...59).contains(minute), (0...59).contains(second),
            hour < 24 || (minute == 0 && second == 0 && fraction == 0)
        else { return nil }
        // Like `Date.parse`, keep milliseconds and drop finer digits.
        var milliseconds = 0
        for offset in 0..<3 {
            let index = fractionDigits.lowerBound + offset
            milliseconds =
                milliseconds * 10 + (index < fractionDigits.upperBound ? Int(bytes[index] - UInt8(ascii: "0")) : 0)
        }
        let seconds = daysFromCivil(year: year, month: month, day: day) * 86_400 + hour * 3_600 + minute * 60 + second
        return Date(timeIntervalSince1970: Double(seconds) + Double(milliseconds) / 1_000)
    }

    /// Days since 1970-01-01 in the proleptic Gregorian calendar; linear in `day`.
    private static func daysFromCivil(year: Int, month: Int, day: Int) -> Int {
        let shiftedYear = month <= 2 ? year - 1 : year
        let era = (shiftedYear >= 0 ? shiftedYear : shiftedYear - 399) / 400
        let yearOfEra = shiftedYear - era * 400
        let dayOfYear = (153 * (month + (month > 2 ? -3 : 9)) + 2) / 5 + day - 1
        let dayOfEra = yearOfEra * 365 + yearOfEra / 4 - yearOfEra / 100 + dayOfYear
        return era * 146_097 + dayOfEra - 719_468
    }
}

/// The phone projection of a run approval (contract revision 24). It never
/// carries tool details; `canAllow` is false for approvals only the desktop may
/// allow, and `scopes` appears only when the phone may allow.
struct AidenRemoteRunApproval: Decodable, Equatable, Sendable {
    let approvalId: String
    let summary: String
    let toolCallId: String?
    let toolName: String
    let canAllow: Bool
    let scopes: [AidenApprovalScope]?
    /// Contract revision 39 (`schedule:cards`): display-only, nil when absent or invalid.
    let schedule: AidenApprovalSchedule?
    /// Contract revision 61 (`approval:cards`): the typed card. When present,
    /// `canAllow` and `scopes` agree with its buttons, or the payload is refused.
    var card: AidenApprovalCardModel? = nil

    init(
        approvalId: String,
        summary: String,
        toolCallId: String?,
        toolName: String,
        canAllow: Bool,
        scopes: [AidenApprovalScope]?,
        schedule: AidenApprovalSchedule? = nil
    ) {
        self.approvalId = approvalId
        self.summary = summary
        self.toolCallId = toolCallId
        self.toolName = toolName
        self.canAllow = canAllow
        self.scopes = scopes
        self.schedule = schedule
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        approvalId = try boundedString(
            values, forKey: .approvalId, maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "approvalId", required: true
        )!
        summary = try boundedString(
            values, forKey: .summary, maxLength: AidenRemoteProtocol.maxApprovalSummaryLength,
            field: "summary", required: true, allowEmpty: true
        )!
        toolCallId = try boundedString(
            values, forKey: .toolCallId, maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "toolCallId", allowEmpty: true
        )
        toolName = try boundedString(
            values, forKey: .toolName, maxLength: AidenRemoteProtocol.maxToolNameLength,
            field: "toolName", required: true
        )!
        canAllow = try values.decode(Bool.self, forKey: .canAllow)
        if values.contains(.scopes) {
            guard canAllow else { throw AidenRemoteContractError.unsafePayloadField("scopes") }
            let raw = try values.decode([String].self, forKey: .scopes)
            let parsed = raw.compactMap(AidenApprovalScope.init(rawValue:))
            guard !parsed.isEmpty, parsed.count == raw.count, Set(parsed).count == parsed.count else {
                throw AidenRemoteContractError.unsafePayloadField("scopes")
            }
            scopes = parsed
        } else {
            scopes = nil
        }
        // A card that fails validation is dropped; the approval still decodes.
        schedule = try? values.decodeIfPresent(AidenApprovalSchedule.self, forKey: .schedule)
        // Revision 61: strict, like the host's `parseAidenRemotePhoneRunApproval`.
        card = try values.decodeIfPresent(AidenApprovalCardModel.self, forKey: .card)
        try card?.validateSummary(canAllow: canAllow, scopes: scopes?.map(\.rawValue))
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case approvalId, summary, toolCallId, toolName, canAllow, scopes, schedule, card
    }
}

/// A run question prompt. Unlike a phone-owned stream prompt, `expiresAt` is
/// present only when the host set one.
struct AidenRemoteRunQuestion: Decodable, Equatable, Sendable {
    let promptId: String
    let questions: [AidenRemoteQuestion]
    let toolCallId: String
    let expiresAt: Date?

    init(promptId: String, questions: [AidenRemoteQuestion], toolCallId: String, expiresAt: Date?) {
        self.promptId = promptId
        self.questions = questions
        self.toolCallId = toolCallId
        self.expiresAt = expiresAt
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        promptId = try boundedString(
            values, forKey: .promptId, maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "promptId", required: true
        )!
        questions = try values.decode([AidenRemoteQuestion].self, forKey: .questions)
        try AidenRemoteQuestionGrammar.validate(questions)
        toolCallId = try boundedString(
            values, forKey: .toolCallId, maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "toolCallId", required: true
        )!
        expiresAt = values.contains(.expiresAt) ? try values.decode(Date.self, forKey: .expiresAt) : nil
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case promptId, questions, toolCallId, expiresAt
    }
}

/// A run snapshot. `reason: "gap"` means the observer missed retained events:
/// the run's pending prompts are restated and its transcript must be
/// reconciled from the chat. `reason: "reset"` restarts the live projection.
/// The gap frame's sequence is `nextSequence - 1`, which is 0 when nothing
/// earlier was retained.
struct AidenRemoteRunSnapshot: Decodable, Equatable, Sendable {
    let runId: String
    let chatId: String
    let replyText: String?
    let replyReasoning: String?
    let timeline: AidenGenerationTimeline?
    let reason: String
    let state: String?
    let approvals: [AidenRemoteRunApproval]
    let questions: [AidenRemoteRunQuestion]
    let nextSequence: Int

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        runId = try values.decode(String.self, forKey: .runId)
        chatId = try values.decode(String.self, forKey: .chatId)
        reason = try boundedString(values, forKey: .reason, maxLength: 32, field: "reason", required: true)!
        replyText = try boundedString(
            values, forKey: .replyText, maxLength: 32_768, field: "replyText", allowEmpty: true)
        replyReasoning = try boundedString(
            values, forKey: .replyReasoning, maxLength: 32_768, field: "replyReasoning", allowEmpty: true)
        timeline = try decodeOptionalNonNull(values, AidenGenerationTimeline.self, forKey: .timeline)
        guard timeline?.isRendererSafe != false else { throw AidenRemoteContractError.unsafePayloadField("timeline") }
        state = try boundedString(values, forKey: .state, maxLength: 32, field: "state")
        if values.contains(.pendingApprovalIds) {
            _ = try values.decode([String].self, forKey: .pendingApprovalIds)
        }
        if values.contains(.pendingQuestionIds) {
            _ = try values.decode([String].self, forKey: .pendingQuestionIds)
        }
        approvals =
            values.contains(.approvals)
            ? try values.decode([AidenRemoteRunApproval].self, forKey: .approvals)
            : []
        questions =
            values.contains(.questions)
            ? try values.decode([AidenRemoteRunQuestion].self, forKey: .questions)
            : []
        nextSequence = try values.decode(Int.self, forKey: .nextSequence)
        if values.contains(.epoch) { _ = try values.decode(AidenUnknownJSONValue.self, forKey: .epoch) }
        guard (1...AidenRemoteProtocol.maxSafeInteger).contains(nextSequence) else {
            throw AidenRemoteContractError.unsafePayloadField("nextSequence")
        }
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case runId, chatId, reason, epoch, state, pendingApprovalIds, pendingQuestionIds
        case approvals, questions, nextSequence, replyText, replyReasoning, timeline
    }
}

/// One frame of `/chats/{id}/runs/current/events` or `/runs/{id}/events`, as a
/// phone holding the phone-scoped run subset receives it. Content events reuse
/// the strict `/streams` decoder unchanged; run-only events (lifecycle,
/// resolutions and the phone approval projection) are decoded here.
/// `run.ended` repeats the last event's sequence.
struct AidenRemoteRunEvent: Decodable, Equatable, Sendable {
    enum Kind: Equatable, Sendable {
        case started(chatId: String, origin: String)
        case content(AidenRemoteStreamEvent)
        case approvalRequired(AidenRemoteRunApproval)
        case approvalResolved(approvalId: String, decision: AidenApprovalDecision?)
        case questionRequired(AidenRemoteRunQuestion)
        case questionResolved(promptId: String, outcome: String?)
        case snapshot(AidenRemoteRunSnapshot)
        case ended(chatId: String, state: AidenRemoteRunEndState)
    }

    let streamId: String
    let sequence: Int
    let timestamp: Date
    let terminal: Bool
    let kind: Kind

    var runId: String { streamId }

    static let runOnlyTypes: Set<String> = [
        "run.started", "run.ended", "snapshot", "approval_required", "approval_resolved",
        "question_required", "question_resolved",
    ]

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case protocolVersion, streamId, sequence, timestamp, type, terminal, payload
    }

    private struct LifecyclePayload: Decodable {
        let runId: String
        let chatId: String
        let origin: String?
        let state: AidenRemoteRunEndState?

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: ["runId", "chatId", "origin", "state"])
            let values = try decoder.container(keyedBy: CodingKeys.self)
            runId = try values.decode(String.self, forKey: .runId)
            chatId = try values.decode(String.self, forKey: .chatId)
            origin = try boundedString(values, forKey: .origin, maxLength: 64, field: "origin")
            state = values.contains(.state) ? try values.decode(AidenRemoteRunEndState.self, forKey: .state) : nil
        }

        private enum CodingKeys: String, CodingKey { case runId, chatId, origin, state }
    }

    private struct ApprovalResolvedPayload: Decodable {
        let approvalId: String
        let decision: AidenApprovalDecision?

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: ["approvalId", "decision"])
            let values = try decoder.container(keyedBy: CodingKeys.self)
            approvalId = try boundedString(
                values, forKey: .approvalId, maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "approvalId", required: true
            )!
            decision = try boundedString(values, forKey: .decision, maxLength: 16, field: "decision")
                .map { raw in
                    guard let decision = AidenApprovalDecision(rawValue: raw) else {
                        throw AidenRemoteContractError.unsafePayloadField("decision")
                    }
                    return decision
                }
        }

        private enum CodingKeys: String, CodingKey { case approvalId, decision }
    }

    private struct QuestionResolvedPayload: Decodable {
        let promptId: String
        let outcome: String?

        init(from decoder: Decoder) throws {
            let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
            try assertKnownKeys(dynamic, allowed: ["promptId", "outcome"])
            let values = try decoder.container(keyedBy: CodingKeys.self)
            promptId = try boundedString(
                values, forKey: .promptId, maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "promptId", required: true
            )!
            outcome = try boundedString(values, forKey: .outcome, maxLength: 32, field: "outcome")
        }

        private enum CodingKeys: String, CodingKey { case promptId, outcome }
    }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let type = try values.decode(String.self, forKey: .type)
        guard Self.runOnlyTypes.contains(type) else {
            let content = try AidenRemoteStreamEvent(from: decoder)
            guard content.type != .taskUpdate, content.type != .agentsUpdate, content.type != .appControlsChanged else {
                throw AidenRemoteContractError.unsafePayloadField("type")
            }
            streamId = content.streamId
            sequence = content.sequence
            timestamp = content.timestamp
            terminal = content.terminal
            kind = .content(content)
            return
        }
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        guard try values.decode(Int.self, forKey: .protocolVersion) == AidenRemoteProtocol.version else {
            throw AidenRemoteContractError.invalidProtocolVersion
        }
        streamId = try values.decode(String.self, forKey: .streamId)
        guard !streamId.isEmpty, streamId.unicodeScalars.count <= AidenRemoteProtocol.maxIdentifierLength else {
            throw AidenRemoteContractError.invalidStreamIdentity
        }
        sequence = try values.decode(Int.self, forKey: .sequence)
        let minimumSequence = type == "snapshot" ? 0 : 1
        guard (minimumSequence...AidenRemoteProtocol.maxSafeInteger).contains(sequence) else {
            throw AidenRemoteContractError.invalidSequence
        }
        timestamp = try values.decode(Date.self, forKey: .timestamp)
        terminal = try values.decode(Bool.self, forKey: .terminal)
        guard terminal == (type == "run.ended") else {
            throw AidenRemoteContractError.invalidTerminalClassification
        }
        switch type {
        case "run.started":
            let payload = try values.decode(LifecyclePayload.self, forKey: .payload)
            guard payload.runId == streamId else { throw AidenRemoteContractError.invalidStreamIdentity }
            guard let origin = payload.origin, payload.state == nil else {
                throw AidenRemoteContractError.unsafePayloadField("origin")
            }
            kind = .started(chatId: payload.chatId, origin: origin)
        case "run.ended":
            let payload = try values.decode(LifecyclePayload.self, forKey: .payload)
            guard payload.runId == streamId else { throw AidenRemoteContractError.invalidStreamIdentity }
            guard let state = payload.state, payload.origin == nil else {
                throw AidenRemoteContractError.unsafePayloadField("state")
            }
            kind = .ended(chatId: payload.chatId, state: state)
        case "snapshot":
            let snapshot = try values.decode(AidenRemoteRunSnapshot.self, forKey: .payload)
            guard snapshot.runId == streamId else { throw AidenRemoteContractError.invalidStreamIdentity }
            kind = .snapshot(snapshot)
        case "approval_required":
            kind = .approvalRequired(try values.decode(AidenRemoteRunApproval.self, forKey: .payload))
        case "approval_resolved":
            let payload = try values.decode(ApprovalResolvedPayload.self, forKey: .payload)
            kind = .approvalResolved(approvalId: payload.approvalId, decision: payload.decision)
        case "question_required":
            kind = .questionRequired(try values.decode(AidenRemoteRunQuestion.self, forKey: .payload))
        default:
            let payload = try values.decode(QuestionResolvedPayload.self, forKey: .payload)
            kind = .questionResolved(promptId: payload.promptId, outcome: payload.outcome)
        }
    }
}

struct AidenRemoteRunCancelResult: Decodable, Equatable, Sendable {
    let runId: String
    let chatId: String
    let state: String
    let cancelRequested: Bool
}

struct AidenRemoteRunApprovalResult: Decodable, Equatable, Sendable {
    let runId: String
    let approvalId: String
    let decision: AidenApprovalDecision
    let scope: AidenApprovalScope?
    let resolvedAt: Date
}

struct AidenRemoteRunQuestionResult: Decodable, Equatable, Sendable {
    let runId: String
    let promptId: String
    let outcome: String
    let resolvedAt: Date
}

extension JSONDecoder {
    func decodeAidenRemoteRunEvent(from data: Data) throws -> AidenRemoteRunEvent {
        guard data.count <= AidenRemoteProtocol.maxSSEFrameBytes else {
            throw AidenRemoteContractError.payloadTooLarge
        }
        return try decodeAidenRemote(AidenRemoteRunEvent.self, from: data)
    }
}

extension AidenRemoteJSONDecoder {
    static func decodeRunSSEEvent(from data: Data) throws -> AidenRemoteRunEvent {
        try JSONDecoder.aidenRemote().decodeAidenRemoteRunEvent(from: data)
    }
}

// MARK: - Conversation app control invalidation (contract revision 32)

private struct AidenAppControlsInvalidation: Decodable {
    let revision: Int
    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: ["revision"])
        let values = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        revision = try values.decode(Int.self, forKey: AidenDynamicCodingKey(stringValue: "revision")!)
        guard (0...AidenRemoteProtocol.maxSafeInteger).contains(revision) else {
            throw AidenRemoteContractError.invalidSequence
        }
    }
}

extension AidenRemoteProtocol {
    /// A `theme` query value the Mac accepts: `^[a-z][a-z0-9-]{0,31}$`.
    /// An id the Mac does not know falls back to its default preset.
    static func isVisualThemeIdentifier(_ value: String) -> Bool {
        let bytes = Array(value.utf8)
        guard (1...32).contains(bytes.count), (97...122).contains(bytes[0]) else { return false }
        return bytes.allSatisfy { (97...122).contains($0) || (48...57).contains($0) || $0 == 45 }
    }

    /// ASCII letters, digits, `-`, `.`, `:` or `_`.
    static func isSafeIdentifierScalar(_ scalar: Unicode.Scalar) -> Bool {
        let code = scalar.value
        return (48...57).contains(code) || (65...90).contains(code) || (97...122).contains(code) || code == 45
            || code == 46 || code == 58 || code == 95
    }
}

// MARK: - Seamless desktop ↔ mobile sync (contract revision 73)

/// Revision 73 (`inbox:events`): invalidation hint domains emitted on `GET /inbox/events`.
enum AidenInboxHintDomain: String, Decodable, Hashable, CaseIterable, Sendable {
    case chats
    case bots
    case workspaces
    case runs
    case models
    case schedules
    case keepAwake = "keep_awake"
    case routineFeed = "routine_feed"
}

/// Revision 73 (`inbox:events`): one frame of `GET /inbox/events`.
enum AidenInboxHintEvent: Decodable, Equatable, Sendable {
    case ready
    case hint(domains: [AidenInboxHintDomain])

    var wireType: String {
        switch self {
        case .ready: "ready"
        case .hint: "hint"
        }
    }

    private enum CodingKeys: String, CodingKey {
        case protocolVersion, type, domains
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        let values = try decoder.container(keyedBy: CodingKeys.self)
        let protocolVersion = try values.decode(Int.self, forKey: .protocolVersion)
        guard protocolVersion == AidenRemoteProtocol.version else {
            throw AidenRemoteContractError.invalidProtocolVersion
        }
        let type = try values.decode(String.self, forKey: .type)
        switch type {
        case "ready":
            try assertKnownKeys(dynamic, allowed: ["protocolVersion", "type"])
            self = .ready
        case "hint":
            try assertKnownKeys(dynamic, allowed: ["protocolVersion", "type", "domains"])
            let rawDomains = try values.decode([String].self, forKey: .domains)
            guard (1...AidenInboxHintDomain.allCases.count).contains(rawDomains.count) else {
                throw AidenRemoteContractError.unsafePayloadField("domains")
            }
            var seen = Set<AidenInboxHintDomain>()
            var parsed: [AidenInboxHintDomain] = []
            parsed.reserveCapacity(rawDomains.count)
            for raw in rawDomains {
                guard let domain = AidenInboxHintDomain(rawValue: raw), seen.insert(domain).inserted else {
                    throw AidenRemoteContractError.unsafePayloadField("domains")
                }
                parsed.append(domain)
            }
            self = .hint(domains: parsed)
        default:
            throw AidenRemoteContractError.unsafePayloadField("type")
        }
    }
}

/// Parses `GET /inbox/events` (contract revision 73). Frames carry no SSE `id:`
/// cursor; an optional `event:` line must match the JSON `type`.
struct AidenInboxHintSSEParser: AidenSSEEventParsing {
    private var eventName: String?
    private var dataLines: [String] = []
    private var frameBytes = 0

    init() {}

    mutating func consume(line: String) throws -> AidenInboxHintEvent? {
        frameBytes += line.utf8.count + 1
        guard frameBytes <= AidenRemoteProtocol.maxSSEFrameBytes else {
            throw AidenSSEParserError.frameTooLarge
        }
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

    private mutating func finishFrame() throws -> AidenInboxHintEvent? {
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
            AidenInboxHintEvent.self,
            from: Data(dataLines.joined(separator: "\n").utf8),
            maximumBytes: AidenRemoteProtocol.maxSSEFrameBytes
        )
        if let eventName, eventName != event.wireType {
            throw AidenSSEParserError.eventNameMismatch
        }
        return event
    }
}

/// Revision 73 (`runs:prompt-snapshot`): `GET /chats/{chatId}/runs/current/prompt`
/// response. `runId` and `state` are both nil when the chat has no active run.
struct AidenCurrentRunPendingPrompt: Decodable, Equatable, Sendable {
    private static let validStates: Set<String> = [
        "working", "needs_approval", "needs_input", "done", "failed", "cancelled",
    ]

    let protocolVersion: Int
    let chatId: String
    let runId: String?
    let state: String?
    let approvals: [AidenRemoteRunApproval]
    let questions: [AidenRemoteRunQuestion]

    init(
        protocolVersion: Int = AidenRemoteProtocol.version,
        chatId: String,
        runId: String?,
        state: String?,
        approvals: [AidenRemoteRunApproval],
        questions: [AidenRemoteRunQuestion]
    ) {
        self.protocolVersion = protocolVersion
        self.chatId = chatId
        self.runId = runId
        self.state = state
        self.approvals = approvals
        self.questions = questions
    }

    init(from decoder: Decoder) throws {
        let dynamic = try decoder.container(keyedBy: AidenDynamicCodingKey.self)
        try assertKnownKeys(dynamic, allowed: Set(CodingKeys.allCases.map(\.stringValue)))
        let values = try decoder.container(keyedBy: CodingKeys.self)
        protocolVersion = try values.decode(Int.self, forKey: .protocolVersion)
        guard protocolVersion == AidenRemoteProtocol.version else {
            throw AidenRemoteContractError.invalidProtocolVersion
        }
        chatId = try boundedString(
            values, forKey: .chatId, maxLength: AidenRemoteProtocol.maxIdentifierLength,
            field: "chatId", required: true
        )!
        guard values.contains(.runId), values.contains(.state) else {
            throw AidenRemoteContractError.invalidJSON
        }
        if try values.decodeNil(forKey: .runId) {
            runId = nil
        } else {
            runId = try boundedString(
                values, forKey: .runId, maxLength: AidenRemoteProtocol.maxIdentifierLength,
                field: "runId", required: true
            )!
        }
        if try values.decodeNil(forKey: .state) {
            state = nil
        } else {
            let decodedState = try boundedString(
                values, forKey: .state, maxLength: 32, field: "state", required: true
            )!
            guard Self.validStates.contains(decodedState) else {
                throw AidenRemoteContractError.unsafePayloadField("state")
            }
            state = decodedState
        }
        guard (runId == nil) == (state == nil) else {
            throw AidenRemoteContractError.unsafePayloadField("state")
        }
        approvals = try values.decode([AidenRemoteRunApproval].self, forKey: .approvals)
        questions = try values.decode([AidenRemoteRunQuestion].self, forKey: .questions)
        if runId == nil, !approvals.isEmpty || !questions.isEmpty {
            throw AidenRemoteContractError.unsafePayloadField("approvals")
        }
    }

    private enum CodingKeys: String, CodingKey, CaseIterable {
        case protocolVersion, chatId, runId, state, approvals, questions
    }
}

// MARK: - Revision 75: Mobile push alerts and end-to-end sealed previews

struct AidenPushPreview: Codable, Equatable, Sendable {
    let title: String
    let body: String
    let deepLink: String
    let category: String?
    let userInfo: [String: String]?
}

enum AidenPushSeal {
    static let maxPlaintextBytes = 2_048
    static let maxSealedChars = 4_096

    static func pairingTag(key: SymmetricKey) -> String {
        precondition(key.bitCount == 256, "Aiden push preview key must be 256 bits")
        let keyData = key.withUnsafeBytes { Data($0) }
        let digest = SHA256.hash(data: keyData)
        return digest.prefix(8).map { String(format: "%02x", $0) }.joined()
    }

    static func open(key: SymmetricKey, kind: String, sealed: String) -> AidenPushPreview? {
        guard key.bitCount == 256,
            !sealed.isEmpty, sealed.count <= maxSealedChars,
            let combined = Data(base64Encoded: sealed),
            combined.count >= 28
        else {
            return nil
        }
        let aad = Data("aiden-push-v1|\(kind)|\(pairingTag(key: key))".utf8)
        do {
            let box = try AES.GCM.SealedBox(combined: combined)
            let plaintext = try AES.GCM.open(box, using: key, authenticating: aad)
            guard plaintext.count <= maxPlaintextBytes else { return nil }
            return try JSONDecoder().decode(AidenPushPreview.self, from: plaintext)
        } catch {
            return nil
        }
    }
}

struct AidenRemotePushPreferences: Codable, Equatable, Sendable {
    let needsAnswer: Bool
    let responseReady: Bool
    let runFailed: Bool
    let botNeedsMe: Bool
    let scheduledTasks: Bool
    let showMessageText: Bool
}

struct AidenRemotePushRegistration: Encodable, Equatable, Sendable {
    let platform: String
    let token: String
    let apnsEnvironment: String
    let previewKey: String
    let preferences: AidenRemotePushPreferences
}

struct AidenRemotePushRegistrationResponse: Decodable, Equatable, Sendable {
    let enabled: Bool
    let pairing: String
    let updatedAt: String
}

struct AidenRemotePushDisableResponse: Decodable, Equatable, Sendable {
    let enabled: Bool
}

struct AidenRemotePushTestResponse: Decodable, Equatable, Sendable {
    let queued: Bool
}

struct AidenRemoteLiveActivityTokenRequest: Encodable, Equatable, Sendable {
    let token: String
}
