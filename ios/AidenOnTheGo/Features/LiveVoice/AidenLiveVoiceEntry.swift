import SwiftUI

/// Where a Live call goes: the computer picked on Home, while it's connected
/// and offers Live calls to this phone. Nil hides the Live button, so a call
/// never lands on a computer the person didn't pick.
struct AidenLiveVoiceTarget: Equatable {
    let instanceId: String
    let name: String

    @MainActor
    static func picked(by picker: AidenNewWorkPicker, in coordinator: AidenRemoteCoordinator) -> AidenLiveVoiceTarget? {
        guard let machine = picker.pickedMachine,
            let connection = coordinator.hosts.connection(for: machine.id),
            connection.connectionState == .connected,
            !connection.isRevoked,
            connection.installation.hasNegotiatedAccess(to: .liveVoice)
        else { return nil }
        return AidenLiveVoiceTarget(instanceId: connection.instanceId, name: connection.installation.name)
    }
}

/// A call is always the dark call screen (concept 09), in the person's own
/// dark theme, whatever the rest of the app shows. The preference holds for
/// the call's own presentation only.
private struct AidenLiveVoiceDarkAppearance: ViewModifier {
    @Environment(AidenAppearanceStore.self) private var appearance
    @Environment(\.colorSchemeContrast) private var contrast

    func body(content: Content) -> some View {
        let palette = appearance.palette(for: .dark, systemHighContrast: contrast == .increased)
        content
            .environment(\.aidenPalette, palette)
            .environment(\.aidenThemePreset, appearance.darkPreset)
            .environment(\.colorScheme, .dark)
            .preferredColorScheme(.dark)
            .tint(palette.accent)
    }
}

extension AidenLiveVoiceCallModel: Identifiable {
    nonisolated var id: ObjectIdentifier { ObjectIdentifier(self) }
}

/// Home's Live call: offered in the composer's Send place while the field is
/// empty and the computer picked on Home offers Live calls (concept 09, as on Home's
/// concept). A call starts only when the person taps it.
@MainActor
@Observable
final class AidenLiveVoiceLauncher {
    var call: AidenLiveVoiceCallModel?
    @ObservationIgnored private var didAutoOpen = false

    static func idleAction(for target: AidenLiveVoiceTarget) -> AidenComposerIdleAction {
        AidenComposerIdleAction(
            label: String(localized: "Start a Live call"),
            hint: String(localized: "Talk with Aiden through \(target.name)."),
            systemImage: "waveform",
            identifier: "home.live"
        )
    }

    func open(_ target: AidenLiveVoiceTarget, coordinator: AidenRemoteCoordinator) {
        guard call == nil, let model = Self.model(for: target, coordinator: coordinator) else { return }
        call = model
    }

    /// Screenshots open the demo's call straight away; a real call never opens itself.
    func openDemoOnLaunch(_ target: AidenLiveVoiceTarget?, coordinator: AidenRemoteCoordinator) {
        #if DEBUG
            guard let target, AidenDemoLiveVoice.opensOnLaunch, !didAutoOpen,
                AidenDemoLiveVoice.isDemo(coordinator, target)
            else { return }
            didAutoOpen = true
            open(target, coordinator: coordinator)
        #endif
    }

    static func model(for target: AidenLiveVoiceTarget, coordinator: AidenRemoteCoordinator) -> AidenLiveVoiceCallModel?
    {
        #if DEBUG
            if AidenDemoLiveVoice.isDemo(coordinator, target) {
                return AidenLiveVoiceCallModel(
                    machineName: target.name,
                    transport: AidenDemoLiveVoiceTransport(
                        endsWithTimeLimit: AidenDemoLiveVoice.endsOnItsOwn,
                        longReply: AidenDemoLiveVoice.longReply
                    ),
                    audio: AidenDemoLiveVoiceAudio()
                )
            }
        #endif
        guard let context = try? coordinator.ownerContext(for: target.instanceId),
            let client = try? coordinator.remoteClient(for: context)
        else { return nil }
        return AidenLiveVoiceCallModel(machineName: target.name, transport: client, audio: AidenLiveVoiceAudioEngine())
    }
}

/// The call's full-screen cover. It hangs on the composer, which stays when
/// the Live action goes, so a computer dropping off mid-call shows why rather
/// than vanishing.
private struct AidenLiveVoiceCover: ViewModifier {
    @Bindable var launcher: AidenLiveVoiceLauncher

    func body(content: Content) -> some View {
        content.fullScreenCover(item: $launcher.call) { model in
            AidenLiveVoiceCallView(model: model)
                .modifier(AidenLiveVoiceDarkAppearance())
        }
    }
}

extension View {
    func aidenLiveVoiceCover(_ launcher: AidenLiveVoiceLauncher) -> some View {
        modifier(AidenLiveVoiceCover(launcher: launcher))
    }
}
