import Foundation
import Observation

/// The kinds of computer a phone user can show a machine as. Each is drawn as
/// Aiden's own pixel art (`AidenMachinePixelArt`), never an SF Symbol.
enum AidenMachineKind: String, CaseIterable, Sendable {
    case imac
    case macbook
    case macMini = "mac-mini"
    case macStudio = "mac-studio"
    case linuxMini = "linux-mini"
    case linuxWorkstation = "linux-workstation"
    case linuxDesktop = "linux-desktop"

    /// Reads a stored value, including the SF Symbol names saved before the
    /// kinds existed. Anything else is shown as an iMac, so no saved value can
    /// fail to load.
    init(stored value: String) {
        if let kind = Self(rawValue: value) {
            self = kind
            return
        }
        switch value {
        case "laptopcomputer": self = .macbook
        case "macmini": self = .macMini
        case "macstudio": self = .macStudio
        case "server.rack": self = .linuxWorkstation
        default: self = .imac
        }
    }
}

extension AidenMachineKind: Codable {
    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        self.init(stored: (try? container.decode(String.self)) ?? "")
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

/// The finishes a machine can wear: the iMac's colours, then the MacBook's.
/// Every kind can take every finish.
enum AidenMachineFinish: String, CaseIterable, Sendable {
    case green, yellow, orange, pink, purple, blue, silver
    case blush, citrus, indigo
    case spaceBlack = "space-black"

    /// The order a machine seen for the first time takes a finish in: the
    /// brightest, most distinct ones first, the quiet ones last.
    static let assignmentOrder: [Self] = [
        .blue, .orange, .green, .purple, .yellow, .pink, .indigo, .citrus, .blush, .spaceBlack, .silver,
    ]

    /// Reads a stored value, including the colours saved before the finishes
    /// existed, each moved to the nearest finish. Anything else is Silver.
    init(stored value: String) {
        if let finish = Self(rawValue: value) {
            self = finish
            return
        }
        switch value {
        case "teal": self = .green
        case "amber": self = .yellow
        case "red": self = .orange
        case "slate": self = .spaceBlack
        default: self = .silver
        }
    }

    /// The colours the art is drawn in, as 0xRRGGBB. They are the same in light
    /// and dark, so the chip reads alike in every theme.
    struct Tones: Equatable, Sendable {
        /// The pale front: the iMac's face and chin, the body of the others.
        let body: UInt32
        /// The deeper colour of the back, the stand and the sides.
        let accent: UInt32
        /// Outlines and small dark details.
        let ink: UInt32
        /// The tile the art sits on.
        let wash: UInt32
        /// The screen, tinted toward the finish.
        let screen: UInt32
    }

    var tones: Tones {
        switch self {
        case .green: Tones(body: 0xCDE8D2, accent: 0x4FA37E, ink: 0x24503E, wash: 0xE5F2E7, screen: 0x1B2A25)
        case .yellow: Tones(body: 0xF9E7A8, accent: 0xEBB83C, ink: 0x5E4710, wash: 0xFBF1CF, screen: 0x2D2715)
        case .orange: Tones(body: 0xF9CDB6, accent: 0xE8703F, ink: 0x6B2B17, wash: 0xFCE4D7, screen: 0x2E1E19)
        case .pink: Tones(body: 0xF7CFD6, accent: 0xE2678A, ink: 0x6A2236, wash: 0xFBE5E9, screen: 0x2E1C21)
        case .purple: Tones(body: 0xDCD4F0, accent: 0x8270C8, ink: 0x3A2F6A, wash: 0xEDE9F8, screen: 0x221F30)
        case .blue: Tones(body: 0xC8DEF2, accent: 0x3F7FCB, ink: 0x1E3E6A, wash: 0xE3EEF8, screen: 0x18222F)
        case .silver: Tones(body: 0xE7E8EA, accent: 0xB6B9BE, ink: 0x494C52, wash: 0xF1F2F3, screen: 0x22252A)
        case .blush: Tones(body: 0xF2DAD4, accent: 0xD8A59B, ink: 0x5E3B35, wash: 0xF8EAE6, screen: 0x2A2122)
        case .citrus: Tones(body: 0xE9EEC2, accent: 0xBFCB66, ink: 0x474E1C, wash: 0xF3F6DD, screen: 0x24261A)
        case .indigo: Tones(body: 0x5C6890, accent: 0x3D4769, ink: 0x1B2033, wash: 0xE2E5EE, screen: 0x14171F)
        case .spaceBlack: Tones(body: 0x4B4C51, accent: 0x2F3034, ink: 0x151618, wash: 0xE4E5E7, screen: 0x0E0F10)
        }
    }

    /// The finish as text-safe colour on the page, 0xRRGGBB: at least 4.5:1 on
    /// every theme's canvas and raised surface in that appearance.
    func tint(dark: Bool) -> UInt32 {
        switch self {
        case .green: dark ? 0x8FD3B0 : 0x2B6B51
        case .yellow: dark ? 0xF2CD62 : 0x7A5A0E
        case .orange: dark ? 0xF6A27C : 0xA8431F
        case .pink: dark ? 0xF39AB3 : 0xA8355A
        case .purple: dark ? 0xB5A6EC : 0x5F4BB0
        case .blue: dark ? 0x8EB8EC : 0x2C62A8
        case .silver: dark ? 0xC4C7CC : 0x5C6067
        case .blush: dark ? 0xE4B7AD : 0x8A5249
        case .citrus: dark ? 0xCBD77A : 0x5E6A16
        case .indigo: dark ? 0xA7B2D8 : 0x45507A
        case .spaceBlack: dark ? 0xB9BABF : 0x47484D
        }
    }
}

extension AidenMachineFinish: Codable {
    init(from decoder: Decoder) throws {
        let container = try decoder.singleValueContainer()
        self.init(stored: (try? container.decode(String.self)) ?? "")
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(rawValue)
    }
}

/// Phone-local presentation choices for one machine. Never sent to the machine.
struct AidenMachinePreferences: Codable, Equatable, Sendable {
    var nameOverride: String?
    var kind: AidenMachineKind = .imac
    var finish: AidenMachineFinish
    var isHidden = false

    init(nameOverride: String? = nil, kind: AidenMachineKind = .imac, finish: AidenMachineFinish, isHidden: Bool = false) {
        self.nameOverride = nameOverride
        self.kind = kind
        self.finish = finish
        self.isHidden = isHidden
    }

    // The keys predate kinds and finishes; the values are read leniently above.
    private enum CodingKeys: String, CodingKey {
        case nameOverride
        case kind = "symbol"
        case finish = "color"
        case isHidden
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        nameOverride = try? container.decodeIfPresent(String.self, forKey: .nameOverride)
        kind = (try? container.decodeIfPresent(AidenMachineKind.self, forKey: .kind)) ?? .imac
        finish = (try? container.decodeIfPresent(AidenMachineFinish.self, forKey: .finish)) ?? .silver
        isHidden = (try? container.decodeIfPresent(Bool.self, forKey: .isHidden)) ?? false
    }
}

/// Phone-local machine name, kind and finish, keyed by instance ID.
@MainActor
@Observable
final class AidenMachinePreferencesStore {
    private static let storageKey = "aiden.machine-preferences.v1"

    @ObservationIgnored private let defaults: UserDefaults
    private var stored: [String: AidenMachinePreferences]

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        if let data = defaults.data(forKey: Self.storageKey),
           let decoded = try? JSONDecoder().decode([String: AidenMachinePreferences].self, from: data) {
            stored = decoded
        } else {
            // Missing or corrupt: start empty. The next write replaces the blob.
            stored = [:]
        }
    }

    /// Returns the stored preferences. A machine seen for the first time is
    /// assigned the finish the fewest stored machines wear, earliest in
    /// `AidenMachineFinish.assignmentOrder` on a tie, so the first eleven are
    /// all different and the twelfth starts the order again. The assignment is
    /// persisted so it stays stable.
    ///
    /// This is not a pure read: the first call for an unknown instance assigns
    /// and persists a finish, which mutates observable state. Do not make that
    /// first call from a SwiftUI `body`. Model or store code must call it when
    /// machines load or are added, so views only ever read settled values.
    func preferences(for instanceId: String) -> AidenMachinePreferences {
        if let existing = stored[instanceId] { return existing }
        var worn: [AidenMachineFinish: Int] = [:]
        for value in stored.values { worn[value.finish, default: 0] += 1 }
        // The least-worn finish, earliest in the order on a tie.
        let order = AidenMachineFinish.assignmentOrder
        let fewest = order.map { worn[$0] ?? 0 }.min() ?? 0
        let finish = order.first { (worn[$0] ?? 0) == fewest } ?? order[0]
        let created = AidenMachinePreferences(finish: finish)
        stored[instanceId] = created
        persist()
        return created
    }

    /// What's saved for a machine, without assigning anything to one seen for the
    /// first time. A view can call this from `body`.
    func saved(for instanceId: String) -> AidenMachinePreferences? {
        stored[instanceId]
    }

    /// Whether the person hid the machine. Unlike `preferences(for:)` this
    /// assigns nothing, so a view body can read it.
    func isHidden(_ instanceId: String) -> Bool {
        stored[instanceId]?.isHidden ?? false
    }

    func update(_ instanceId: String, _ change: (inout AidenMachinePreferences) -> Void) {
        var value = preferences(for: instanceId)
        change(&value)
        let trimmed = value.nameOverride?.trimmingCharacters(in: .whitespacesAndNewlines)
        value.nameOverride = (trimmed?.isEmpty ?? true) ? nil : trimmed
        stored[instanceId] = value
        persist()
    }

    func remove(_ instanceId: String) {
        guard stored.removeValue(forKey: instanceId) != nil else { return }
        persist()
    }

    private func persist() {
        guard let data = try? JSONEncoder().encode(stored) else { return }
        defaults.set(data, forKey: Self.storageKey)
    }
}

extension AidenMachinePreferencesStore {
    /// The one store the app reads and writes. Each store keeps its own copy of
    /// the saved choices, so two of them over the same defaults would overwrite
    /// each other's edits.
    static let shared: AidenMachinePreferencesStore = {
#if DEBUG
        // A demo run keeps its edits out of the person's real ones.
        if AidenDemoScenario.requested(in: ProcessInfo.processInfo.arguments) != nil {
            return AidenMachinePreferencesStore(defaults: AidenDemoHosts.isolatedDefaults())
        }
#endif
        return AidenMachinePreferencesStore()
    }()
}
