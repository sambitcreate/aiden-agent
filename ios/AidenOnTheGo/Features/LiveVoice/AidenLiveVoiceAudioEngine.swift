import AVFoundation
import Foundation

/// The phone's side of a Live call: the microphone, converted to 16 kHz mono
/// 16-bit audio with the system's echo cancelling on, and a player for the
/// 24 kHz replies. It opens only when the person starts a call and closes
/// with it.
@MainActor
final class AidenLiveVoiceAudioEngine: AidenLiveVoiceAudioIO {
    private var engine: AVAudioEngine?
    private var player: AVAudioPlayerNode?
    private var continuation: AsyncStream<AidenLiveVoiceAudioSignal>.Continuation?
    private var watchers: [Task<Void, Never>] = []
    /// Bumped by every start and stop, so a start that was waiting on the
    /// permission prompt while another start or a stop came along builds
    /// nothing: only the newest start ever owns the microphone.
    private var generation = 0
    /// True while a phone call or Siri holds the audio. The engine is stopped
    /// then and the session inactive, so a route or format change in that time
    /// waits for the interruption to end instead of restarting the microphone
    /// into a session it can't have yet.
    private var isInterrupted = false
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
        stop()
        let mine = generation
        let granted = await askForMicrophone()
        // Superseded while asking: the newer start or the stop owns the audio now.
        guard mine == generation else { throw AidenLiveVoiceAudioError.unavailable }
        guard granted else { throw AidenLiveVoiceAudioError.microphoneDenied }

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
        self.engine = engine
        self.player = player
        self.continuation = continuation
        watch(engine)
        return stream
    }

    func play(_ pcm16: Data) -> Float {
        guard let engine, let player, let playbackFormat, engine.isRunning else { return 0 }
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
        player.scheduleBuffer(buffer, completionHandler: nil)
        if !player.isPlaying { player.play() }
        return Self.level(rms: (sumOfSquares / Float(frames)).squareRoot())
    }

    func flushPlayback() {
        guard let player else { return }
        player.stop()
        if engine?.isRunning == true { player.play() }
    }

    func stop() {
        generation += 1
        isInterrupted = false
        watchers.forEach { $0.cancel() }
        watchers = []
        player?.stop()
        if let engine {
            engine.inputNode.removeTap(onBus: 0)
            engine.stop()
        }
        engine = nil
        player = nil
        continuation?.finish()
        continuation = nil
        deactivate()
    }

    private func deactivate() {
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    /// Follows the audio session: a phone call or Siri pauses the call until
    /// it's given back, and a route change (headphones in or out) restarts the
    /// microphone on the new route.
    private func watch(_ engine: AVAudioEngine) {
        let center = NotificationCenter.default
        watchers = [
            Task { [weak self] in
                for await note in center.notifications(named: AVAudioSession.interruptionNotification) {
                    let raw = note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
                    guard let self, let raw, let type = AVAudioSession.InterruptionType(rawValue: raw) else { continue }
                    self.interruption(began: type == .began)
                }
            },
            Task { [weak self] in
                for await _ in center.notifications(named: .AVAudioEngineConfigurationChange, object: engine) {
                    // The end of the interruption restarts on whatever route is current then.
                    guard let self, !self.isInterrupted else { continue }
                    self.restartCapture()
                }
            },
            Task { [weak self] in
                for await _ in center.notifications(named: AVAudioSession.mediaServicesWereResetNotification) {
                    self?.continuation?.yield(.failed)
                }
            },
        ]
    }

    private func interruption(began: Bool) {
        isInterrupted = began
        if began {
            player?.stop()
        } else {
            try? AVAudioSession.sharedInstance().setActive(true, options: .notifyOthersOnDeactivation)
            restartCapture()
        }
        continuation?.yield(.interruption(began: began))
    }

    private func restartCapture() {
        guard let engine, let continuation else { return }
        engine.inputNode.removeTap(onBus: 0)
        guard Self.installTap(on: engine.inputNode, yieldingTo: continuation) else {
            continuation.yield(.failed)
            return
        }
        if !engine.isRunning {
            engine.prepare()
            do { try engine.start() } catch { continuation.yield(.failed) }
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
