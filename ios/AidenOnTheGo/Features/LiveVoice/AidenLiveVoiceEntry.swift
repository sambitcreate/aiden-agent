import SwiftUI

/// Where a Live call goes: the first paired computer that's connected now and
/// offers Live calls to this phone. Nil hides the Live button.
struct AidenLiveVoiceTarget: Equatable {
    let instanceId: String
    let name: String

    @MainActor
    static func first(in coordinator: AidenRemoteCoordinator) -> AidenLiveVoiceTarget? {
        coordinator.hosts.ordered
            .first { connection in
                connection.connectionState == .connected
                    && !connection.isRevoked
                    && connection.installation.hasNegotiatedAccess(to: .liveVoice)
            }
            .map { AidenLiveVoiceTarget(instanceId: $0.instanceId, name: $0.installation.name) }
    }
}

extension AidenLiveVoiceCallModel: Identifiable {
    nonisolated var id: ObjectIdentifier { ObjectIdentifier(self) }
}

/// Home's Live button: shown only while a connected computer offers Live
/// calls, and the call starts only when the person taps it.
struct AidenLiveVoiceHomeButton: View {
    let coordinator: AidenRemoteCoordinator

    @State private var call: AidenLiveVoiceCallModel?
    @State private var didAutoOpen = false

    var body: some View {
        // The cover hangs on a view that stays when the button goes, so a
        // computer dropping off mid-call shows why rather than vanishing.
        VStack(spacing: 0) { button }
            .fullScreenCover(item: $call) { model in
                AidenLiveVoiceCallView(model: model)
            }
    }

    @ViewBuilder
    private var button: some View {
        if let target = AidenLiveVoiceTarget.first(in: coordinator) {
            Button {
                open(target)
            } label: {
                Label("Start a Live call", systemImage: "waveform")
            }
            .buttonStyle(AidenChromeIconButtonStyle())
            .accessibilityHint("Talk with Aiden through \(target.name).")
            .accessibilityIdentifier("home.live")
            .task(id: target) {
                #if DEBUG
                // Screenshots open the demo's call straight away; a real call never opens itself.
                if AidenDemoLiveVoice.opensOnLaunch, !didAutoOpen, AidenDemoLiveVoice.isDemo(coordinator, target) {
                    didAutoOpen = true
                    open(target)
                }
                #endif
            }
        }
    }

    private func open(_ target: AidenLiveVoiceTarget) {
        guard call == nil, let model = Self.model(for: target, coordinator: coordinator) else { return }
        call = model
    }

    @MainActor
    static func model(for target: AidenLiveVoiceTarget, coordinator: AidenRemoteCoordinator) -> AidenLiveVoiceCallModel? {
        #if DEBUG
        if AidenDemoLiveVoice.isDemo(coordinator, target) {
            return AidenLiveVoiceCallModel(
                machineName: target.name,
                transport: AidenDemoLiveVoiceTransport(endsWithTimeLimit: AidenDemoLiveVoice.endsOnItsOwn),
                audio: AidenDemoLiveVoiceAudio()
            )
        }
        #endif
        guard let context = try? coordinator.ownerContext(for: target.instanceId),
              let client = try? coordinator.remoteClient(for: context) else { return nil }
        return AidenLiveVoiceCallModel(machineName: target.name, transport: client, audio: AidenLiveVoiceAudioEngine())
    }
}
