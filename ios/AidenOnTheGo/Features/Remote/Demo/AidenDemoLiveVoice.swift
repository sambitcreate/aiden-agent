#if DEBUG
    import Foundation

    /// The demo Mac's Live calls (contract revision 72), only with
    /// `-AidenDemoLiveVoice`, so no other launch changes. Every demo machine then
    /// offers `live:voice` and this phone holds it, so Home shows the Live button.
    /// A call opens no microphone and reaches no network: the levels and captions
    /// are simulated.
    ///
    /// `-AidenDemoLiveVoiceOpen` opens the call as Home appears, for screenshots;
    /// `-AidenDemoLiveVoiceEnded` has the computer end it at its time limit;
    /// `-AidenDemoLiveVoiceLongReply` has Aiden give a long spoken answer.
    enum AidenDemoLiveVoice {
        static var isRequested: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoLiveVoice")
        }

        static var opensOnLaunch: Bool {
            isRequested && ProcessInfo.processInfo.arguments.contains("-AidenDemoLiveVoiceOpen")
        }

        static var endsOnItsOwn: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoLiveVoiceEnded")
        }

        static var longReply: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoLiveVoiceLongReply")
        }

        /// A demo machine's endpoint ends in the demo host suffix, so a real one never matches.
        @MainActor
        static func isDemo(_ coordinator: AidenRemoteCoordinator, _ target: AidenLiveVoiceTarget) -> Bool {
            guard let host = coordinator.hosts.connection(for: target.instanceId)?.installation.endpoint.host else {
                return false
            }
            return host.hasSuffix(AidenDemoResponder.hostSuffix)
        }

        static let question = "Why are phones timing out?"
        static let answer =
            "Discovery can take 8 seconds, so a 10-second limit is too tight. Want me to raise it to 30?"
        /// About half a minute of speech, as one caption line.
        static let longAnswer =
            "Here's what I found. Phones on the office network find your computer through local discovery first, "
            + "and that step alone can take up to 8 seconds when the router is busy. The pairing check then waits for "
            + "the first reply, so with a 10-second limit there's almost no room left, and any slow moment ends the "
            + "attempt. Raising the limit to 30 seconds leaves plenty of margin without making a real failure feel slow, "
            + "because a computer that's switched off still answers within a second or two. I'd also retry discovery "
            + "once before giving up. Want me to raise it to 30?"
    }

    /// A scripted call: ready, the person's question, a spoken reply with its
    /// caption, then the call holds until it's hung up (or the time limit, when asked).
    struct AidenDemoLiveVoiceTransport: AidenLiveVoiceTransport {
        var endsWithTimeLimit = false
        var longReply = false

        func liveVoiceStatus() async throws -> AidenLiveVoiceStatus {
            .available(camera: true, maxDurationSeconds: 900)
        }

        func startLiveVoice() async throws -> AidenLiveVoiceSession {
            try await Task.sleep(for: .milliseconds(300))
            return AidenLiveVoiceSession(
                sessionId: "live_demo_session_00000001",
                chunkMs: AidenLiveVoiceWire.chunkMs,
                maxBytesPerPost: AidenLiveVoiceWire.maxBytesPerPost,
                camera: true,
                maxDurationSeconds: 900
            )
        }

        func sendLiveVoiceAudio(sessionId: String, pcm16: Data) async throws {}
        func sendLiveVoiceFrame(sessionId: String, jpeg: Data) async throws {}
        func endLiveVoice(sessionId: String) async throws {}

        func liveVoiceEvents(sessionId: String) -> AsyncThrowingStream<AidenLiveVoiceEvent, Error> {
            let endsWithTimeLimit = endsWithTimeLimit
            let answer = longReply ? AidenDemoLiveVoice.longAnswer : AidenDemoLiveVoice.answer
            return AsyncThrowingStream { continuation in
                let script = Task {
                    do {
                        continuation.yield(.ready)
                        try await Task.sleep(for: .milliseconds(400))
                        continuation.yield(
                            .caption(line: 1, role: .user, text: AidenDemoLiveVoice.question, isFinal: true))
                        try await Task.sleep(for: .milliseconds(300))
                        continuation.yield(.caption(line: 2, role: .model, text: answer, isFinal: true))
                        // Half a second of a soft tone, so the rings move as Aiden speaks.
                        for index in 0..<12 {
                            continuation.yield(
                                .audio(Self.tone(frames: 1_000, amplitude: 0.15 + 0.03 * Float(index % 4))))
                            try await Task.sleep(for: .milliseconds(40))
                        }
                        continuation.yield(.turnComplete)
                        if endsWithTimeLimit {
                            try await Task.sleep(for: .milliseconds(400))
                            continuation.yield(.ended(reason: .timeLimit, message: nil))
                            continuation.finish()
                            return
                        }
                        // Held open, as a live call is, until the phone hangs up.
                        while !Task.isCancelled {
                            try await Task.sleep(for: .seconds(60))
                        }
                    } catch {}
                    continuation.finish()
                }
                continuation.onTermination = { _ in script.cancel() }
            }
        }

        /// 24 kHz mono 16-bit little-endian sine audio.
        static func tone(frames: Int, amplitude: Float) -> Data {
            var data = Data(capacity: frames * 2)
            for index in 0..<frames {
                let value = sin(Float(index) * 2 * .pi * 220 / Float(AidenLiveVoiceWire.outputSampleRate)) * amplitude
                let sample = Int16(max(-1, min(1, value)) * Float(Int16.max))
                withUnsafeBytes(of: sample.littleEndian) { data.append(contentsOf: $0) }
            }
            return data
        }
    }

    /// A microphone that hears a gentle swell every 40 ms and plays nothing.
    @MainActor
    final class AidenDemoLiveVoiceAudio: AidenLiveVoiceAudioIO {
        private var feed: Task<Void, Never>?

        func start() async throws -> AsyncStream<AidenLiveVoiceAudioSignal> {
            stop()
            let (stream, continuation) = AsyncStream.makeStream(
                of: AidenLiveVoiceAudioSignal.self, bufferingPolicy: .bufferingNewest(16))
            let silence = Data(count: AidenLiveVoiceWire.chunkMs * AidenLiveVoiceWire.inputSampleRate / 1_000 * 2)
            feed = Task {
                var tick = 0
                while !Task.isCancelled {
                    let level = 0.35 + 0.25 * sin(Float(tick) / 3)
                    continuation.yield(.input(silence, level: level))
                    tick += 1
                    try? await Task.sleep(for: .milliseconds(AidenLiveVoiceWire.chunkMs))
                }
                continuation.finish()
            }
            return stream
        }

        func play(_ pcm16: Data) -> Float {
            var sumOfSquares: Float = 0
            let frames = pcm16.count / 2
            guard frames > 0 else { return 0 }
            pcm16.withUnsafeBytes { raw in
                for index in 0..<frames {
                    let sample =
                        Float(Int16(littleEndian: raw.loadUnaligned(fromByteOffset: index * 2, as: Int16.self)))
                        / 32_768
                    sumOfSquares += sample * sample
                }
            }
            return AidenLiveVoiceAudioEngine.level(rms: (sumOfSquares / Float(frames)).squareRoot())
        }

        func flushPlayback() {}

        func stop() {
            feed?.cancel()
            feed = nil
        }
    }
#endif
