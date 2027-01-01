import AVFoundation
import Foundation

/// Who has the microphone: nobody, a start waiting on the permission prompt, or
/// one run of the engine. Only the newest start ever gets it.
struct AidenLiveVoiceAudioMachine: Equatable, Sendable {
    /// Never reused, so an answer or a notice meant for an older run names no later one.
    typealias RunID = Int

    enum State: Equatable, Sendable {
        case stopped
        case askingPermission(RunID)
        case running(RunID)
        /// A phone call or Siri holds the audio. The engine is stopped then and
        /// the session inactive, so a route or format change in that time waits
        /// for the interruption to end instead of restarting the microphone into
        /// a session it can't have yet.
        case interrupted(RunID)
    }

    enum Event: Equatable, Sendable {
        case start
        case opened(RunID)
        /// Not allowed, or the microphone wouldn't open.
        case refused(RunID)
        case interruptionBegan(RunID)
        case interruptionEnded(RunID)
        case routeChanged(RunID)
        case mediaServicesReset(RunID)
        case stop

        var run: RunID? {
            switch self {
            case .start, .stop: nil
            case .opened(let id), .refused(let id), .interruptionBegan(let id), .interruptionEnded(let id),
                 .routeChanged(let id), .mediaServicesReset(let id): id
            }
        }
    }

    enum Effect: Equatable, Sendable {
        case release
        case silencePlayer
        case reactivateSession
        case restartCapture
        case report(AidenLiveVoiceAudioSignal)
    }

    private(set) var state: State = .stopped
    private var lastRunID: RunID = 0

    var run: RunID? {
        switch state {
        case .stopped: nil
        case .askingPermission(let id), .running(let id), .interrupted(let id): id
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        if let id = event.run, id != run { return [] }
        switch (event, state) {
        case (.start, _):
            lastRunID += 1
            state = .askingPermission(lastRunID)
            return [.release]
        case (.stop, _):
            state = .stopped
            return [.release]

        case (.opened(let id), .askingPermission):
            state = .running(id)
            return []
        case (.refused, .askingPermission):
            state = .stopped
            return []

        case (.interruptionBegan(let id), .running), (.interruptionBegan(let id), .interrupted):
            state = .interrupted(id)
            return [.silencePlayer, .report(.interruption(began: true))]
        // The system can skip the notice that one began.
        case (.interruptionEnded(let id), .running), (.interruptionEnded(let id), .interrupted):
            state = .running(id)
            return [.reactivateSession, .restartCapture, .report(.interruption(began: false))]
        case (.routeChanged, .running):
            return [.restartCapture]
        // The end of the interruption restarts on whatever route is current then.
        case (.routeChanged, .interrupted):
            return []
        case (.mediaServicesReset, .running), (.mediaServicesReset, .interrupted):
            return [.report(.failed)]

        case (.opened, .running), (.opened, .interrupted), (.opened, .stopped),
             (.refused, .running), (.refused, .interrupted), (.refused, .stopped),
             (.interruptionBegan, .askingPermission), (.interruptionBegan, .stopped),
             (.interruptionEnded, .askingPermission), (.interruptionEnded, .stopped),
             (.routeChanged, .askingPermission), (.routeChanged, .stopped),
             (.mediaServicesReset, .askingPermission), (.mediaServicesReset, .stopped):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }
}

/// The phone's side of a Live call: the microphone, converted to 16 kHz mono
/// 16-bit audio with the system's echo cancelling on, and a player for the
/// 24 kHz replies. It opens only when the person starts a call and closes
/// with it.
@MainActor
final class AidenLiveVoiceAudioEngine: AidenLiveVoiceAudioIO {
    /// What one run holds, from when its engine starts until it's let go.
    private struct Capture {
        let engine: AVAudioEngine
        let player: AVAudioPlayerNode
        let continuation: AsyncStream<AidenLiveVoiceAudioSignal>.Continuation
        var watchers: [Task<Void, Never>] = []
    }

    private var machine = AidenLiveVoiceAudioMachine()
    private var capture: Capture?
    private let playbackFormat = AVAudioFormat(
        standardFormatWithSampleRate: Double(AidenLiveVoiceWire.outputSampleRate),
        channels: 1
    )
    private let askForMicrophone: @MainActor () async -> Bool

    init(
        askForMicrophone: @escaping @MainActor () async -> Bool = {
            await withCheckedContinuation { continuation in
                AVAudioApplication.requestRecordPermission { continuation.resume(returning: $0) }
            }
        }
    ) {
        self.askForMicrophone = askForMicrophone
    }

    func start() async throws -> AsyncStream<AidenLiveVoiceAudioSignal> {
        send(.start)
        guard let run = machine.run else { throw AidenLiveVoiceAudioError.unavailable }
        let granted = await askForMicrophone()
        // Superseded while asking: the newer start or the stop owns the audio now.
        guard machine.run == run else { throw AidenLiveVoiceAudioError.unavailable }
        do {
            guard granted else { throw AidenLiveVoiceAudioError.microphoneDenied }
            let stream = try open(run)
            send(.opened(run))
            return stream
        } catch {
            send(.refused(run))
            throw error
        }
    }

    private func open(_ run: AidenLiveVoiceAudioMachine.RunID) throws -> AsyncStream<AidenLiveVoiceAudioSignal> {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playAndRecord, mode: .voiceChat, options: [.defaultToSpeaker, .allowBluetoothHFP])
            try session.setActive(true, options: .notifyOthersOnDeactivation)
        } catch {
            throw AidenLiveVoiceAudioError.unavailable
        }
        guard session.isInputAvailable, let playbackFormat else { throw AidenLiveVoiceAudioError.unavailable }

        let engine = AVAudioEngine()
        // Echo cancelling, so the speaker's reply isn't heard as the person talking.
        try? engine.inputNode.setVoiceProcessingEnabled(true)
        let player = AVAudioPlayerNode()
        engine.attach(player)
        engine.connect(player, to: engine.mainMixerNode, format: playbackFormat)

        let (stream, continuation) = AsyncStream.makeStream(of: AidenLiveVoiceAudioSignal.self, bufferingPolicy: .bufferingNewest(64))
        guard Self.installTap(on: engine.inputNode, yieldingTo: continuation) else {
            deactivate()
            throw AidenLiveVoiceAudioError.unavailable
        }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            engine.inputNode.removeTap(onBus: 0)
            deactivate()
            throw AidenLiveVoiceAudioError.unavailable
        }
        capture = Capture(engine: engine, player: player, continuation: continuation, watchers: watch(engine, run))
        return stream
    }

    func play(_ pcm16: Data) -> Float {
        guard let capture, let playbackFormat, capture.engine.isRunning else { return 0 }
        let frames = pcm16.count / 2
        guard frames > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: playbackFormat, frameCapacity: AVAudioFrameCount(frames)),
              let channel = buffer.floatChannelData?[0] else { return 0 }
        buffer.frameLength = AVAudioFrameCount(frames)
        var sumOfSquares: Float = 0
        pcm16.withUnsafeBytes { raw in
            for index in 0..<frames {
                let sample = Float(Int16(littleEndian: raw.loadUnaligned(fromByteOffset: index * 2, as: Int16.self))) / 32_768
                channel[index] = sample
                sumOfSquares += sample * sample
            }
        }
        capture.player.scheduleBuffer(buffer, completionHandler: nil)
        if !capture.player.isPlaying { capture.player.play() }
        return Self.level(rms: (sumOfSquares / Float(frames)).squareRoot())
    }

    func flushPlayback() {
        guard let capture else { return }
        capture.player.stop()
        if capture.engine.isRunning { capture.player.play() }
    }

    func stop() { send(.stop) }

    private func send(_ event: AidenLiveVoiceAudioMachine.Event) {
        for effect in machine.handle(event) { perform(effect) }
    }

    private func perform(_ effect: AidenLiveVoiceAudioMachine.Effect) {
        switch effect {
        case .release: release()
        case .silencePlayer: capture?.player.stop()
        case .reactivateSession:
            try? AVAudioSession.sharedInstance().setActive(true, options: .notifyOthersOnDeactivation)
        case .restartCapture: restartCapture()
        case .report(let signal): capture?.continuation.yield(signal)
        }
    }

    private func release() {
        if let capture {
            capture.watchers.forEach { $0.cancel() }
            capture.player.stop()
            capture.engine.inputNode.removeTap(onBus: 0)
            capture.engine.stop()
            capture.continuation.finish()
        }
        capture = nil
        deactivate()
    }

    private func deactivate() {
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    /// Follows the audio session: a phone call or Siri pauses the call until
    /// it's given back, and a route change (headphones in or out) restarts the
    /// microphone on the new route.
    private func watch(_ engine: AVAudioEngine, _ run: AidenLiveVoiceAudioMachine.RunID) -> [Task<Void, Never>] {
        let center = NotificationCenter.default
        return [
            Task { [weak self] in
                for await note in center.notifications(named: AVAudioSession.interruptionNotification) {
                    let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
                    guard let raw, let type = AVAudioSession.InterruptionType(rawValue: raw) else { continue }
                    self?.send(type == .began ? .interruptionBegan(run) : .interruptionEnded(run))
                }
            },
            Task { [weak self] in
                for await _ in center.notifications(named: .AVAudioEngineConfigurationChange, object: engine) {
                    self?.send(.routeChanged(run))
                }
            },
            Task { [weak self] in
                for await _ in center.notifications(named: AVAudioSession.mediaServicesWereResetNotification) {
                    self?.send(.mediaServicesReset(run))
                }
            },
        ]
    }

    private func restartCapture() {
        guard let capture else { return }
        let engine = capture.engine
        engine.inputNode.removeTap(onBus: 0)
        guard Self.installTap(on: engine.inputNode, yieldingTo: capture.continuation) else {
            capture.continuation.yield(.failed)
            return
        }
        if !engine.isRunning {
            engine.prepare()
            do { try engine.start() } catch { capture.continuation.yield(.failed) }
        }
    }

    /// Built away from the main actor: the tap runs on the audio thread, and
    /// hands each converted buffer over through the stream alone.
    private nonisolated static func installTap(
        on input: AVAudioInputNode,
        yieldingTo continuation: AsyncStream<AidenLiveVoiceAudioSignal>.Continuation
    ) -> Bool {
        let source = input.outputFormat(forBus: 0)
        guard source.sampleRate > 0, source.channelCount > 0,
              let target = AVAudioFormat(
                  commonFormat: .pcmFormatInt16,
                  sampleRate: Double(AidenLiveVoiceWire.inputSampleRate),
                  channels: 1,
                  interleaved: true
              ),
              let converter = AVAudioConverter(from: source, to: target) else { return false }
        converter.downmix = true
        let ratio = target.sampleRate / source.sampleRate
        input.installTap(onBus: 0, bufferSize: 2_048, format: source) { buffer, _ in
            let capacity = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 32
            guard let converted = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: capacity) else { return }
            var handedOver = false
            var error: NSError?
            let status = converter.convert(to: converted, error: &error) { _, inputStatus in
                if handedOver {
                    inputStatus.pointee = .noDataNow
                    return nil
                }
                handedOver = true
                inputStatus.pointee = .haveData
                return buffer
            }
            guard status != .error, converted.frameLength > 0, let samples = converted.int16ChannelData?[0] else { return }
            let count = Int(converted.frameLength)
            var sumOfSquares: Float = 0
            var data = Data(capacity: count * 2)
            for index in 0..<count {
                let sample = samples[index]
                let scaled = Float(sample) / 32_768
                sumOfSquares += scaled * scaled
                withUnsafeBytes(of: sample.littleEndian) { data.append(contentsOf: $0) }
            }
            continuation.yield(.input(data, level: level(rms: (sumOfSquares / Float(count)).squareRoot())))
        }
        return true
    }

    /// A level for the rings and meter, 0...1, from -50 dBFS (silence) to 0.
    nonisolated static func level(rms: Float) -> Float {
        guard rms > 0 else { return 0 }
        let decibels = 20 * log10(rms)
        return max(0, min(1, (decibels + 50) / 50))
    }
}
