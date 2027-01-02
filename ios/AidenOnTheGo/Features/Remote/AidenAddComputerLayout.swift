import SwiftUI

/// Where the phone's camera stands on the Add Computer page.
enum AidenPairingCamera: Equatable, Sendable {
    /// Asking for access, or waiting for the first frame.
    case starting
    /// Live and looking for a pairing code.
    case scanning
    /// The person turned camera access off for the app.
    case denied
    /// This device has no camera the app can use.
    case unavailable
}

/// What the Add Computer page shows, worked out from its state so the page
/// only lays it out: the camera first, then computers nearby, then the
/// address and code fields, which stay folded behind one button until
/// something calls for them.
struct AidenAddComputerLayout: Equatable, Sendable {
    /// The line under the viewfinder.
    enum Caption: Equatable, Sendable {
        case pointAtCode
        case connecting
        case cameraOff
        case noCamera
    }

    /// The camera feed shows and the sweep runs.
    let viewfinderScans: Bool
    let caption: Caption
    /// A way into Settings, where camera access is turned back on.
    let offersCameraSettings: Bool
    /// The address and code fields are open, not folded behind
    /// "Enter address and code".
    let showsManualEntry: Bool

    /// - Parameters:
    ///   - isPairing: a pairing attempt is out, from the camera or the fields.
    ///   - openedManualEntry: the person pressed "Enter address and code".
    ///   - pickedNearby: a nearby computer's Use put its address in the field.
    ///   - hasTypedEntry: either field holds text.
    ///   - hasEntryError: a field's text was refused, and the fields say why.
    ///   - pairingFailed: the last attempt failed, and the fields say why.
    static func resolve(
        camera: AidenPairingCamera,
        isPairing: Bool,
        openedManualEntry: Bool,
        pickedNearby: Bool,
        hasTypedEntry: Bool,
        hasEntryError: Bool,
        pairingFailed: Bool
    ) -> Self {
        let caption: Caption
        if isPairing {
            caption = .connecting
        } else {
            switch camera {
            case .starting, .scanning: caption = .pointAtCode
            case .denied: caption = .cameraOff
            case .unavailable: caption = .noCamera
            }
        }
        // Once the fields hold anything the person needs to see or finish,
        // they stay open; folding them away would hide the text or the reason.
        let showsManualEntry = openedManualEntry || pickedNearby || hasTypedEntry || hasEntryError || pairingFailed
        return Self(
            viewfinderScans: camera == .scanning && !isPairing,
            caption: caption,
            offersCameraSettings: camera == .denied && !isPairing,
            showsManualEntry: showsManualEntry
        )
    }
}

/// A computer found on this Wi-Fi: a desktop symbol, its name and "Use",
/// which fills the address and moves to the code.
struct AidenNearbyComputerRow: View {
    let agent: AidenDiscoveredAgent
    let isSelected: Bool
    let onUse: () -> Void

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        AidenSettingsRow(
            icon: "desktopcomputer",
            title: "\(agent.name)",
            action: onUse
        ) {
            if isSelected {
                Image(systemName: "checkmark")
                    .aidenType(.rowValue)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.accent)
                    .accessibilityHidden(true)
            } else if agent.endpoint == nil {
                ProgressView()
                    .accessibilityHidden(true)
            } else {
                Text("Use")
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.accent)
                    .accessibilityHidden(true)
            }
        }
        .disabled(agent.endpoint == nil)
        .accessibilityLabel(Text(verbatim: agent.name))
        .accessibilityValue(
            isSelected
                ? Text("Selected")
                : agent.endpoint.map { Text(verbatim: AidenPairingInputParser.compactDisplayAddress($0)) }
                    ?? Text("Finding its address")
        )
        .accessibilityHint(isSelected ? Text("") : Text("Fills in this computer's address"))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}
