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
        guard let host = coordinator.hosts.connection(for: target.instanceId)?.installation.endpoint.host else { return false }
        return host.hasSuffix(AidenDemoResponder.hostSuffix)
    }

    static let question = "Why are phones timing out?"
    static let answer = "Discovery can take 8 seconds, so a 10-second limit is too tight. Want me to raise it to 30?"
    /// About half a minute of speech, as one caption line.
    static let longAnswer = "Here's what I found. Phones on the office network find your computer through local discovery first, "
        + "and that step alone can take up to 8 seconds when the router is busy. The pairing check then waits for "
        + "the first reply, so with a 10-second limit there's almost no room left, and any slow moment ends the "
        + "attempt. Raising the limit to 30 seconds leaves plenty of margin without making a real failure feel slow, "
        + "because a computer that's switched off still answers within a second or two. I'd also retry discovery "
        + "once before giving up. Want me to raise it to 30?"
}

/// A scripted call: ready, the person's question as they say it, a reply that
/// arrives faster than it plays, as a real one does, then the call holds until
/// it's hung up (or the time limit, when asked).
struct AidenDemoLiveVoiceTransport: AidenLiveVoiceTransport {
    var endsWithTimeLimit = false
    var longReply = false

    /// When the person starts to speak and for how long, after the microphone opens.
    static let questionStart = 1.0
    static let questionSeconds = 1.8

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
                    // The session itself took 0.3 s.
                    try await Task.sleep(for: .milliseconds(400))
                    continuation.yield(.ready)
                    try await Task.sleep(for: .seconds(Self.questionStart - 0.7 + 0.2))
                    try await Self.say(AidenDemoLiveVoice.question, line: 1, role: .user, over: Self.questionSeconds - 0.2, to: continuation)
                    try await Task.sleep(for: .milliseconds(500))

                    let replySeconds = endsWithTimeLimit ? 1.0 : 3.6
                    continuation.yield(.audio(Self.speech(seconds: replySeconds)))
                    if longReply {
                        continuation.yield(.caption(line: 2, role: .model, text: answer, isFinal: true))
                    } else {
                        try await Self.say(answer, line: 2, role: .model, over: replySeconds * 0.6, to: continuation)
                    }
                    try await Task.sleep(for: .seconds(replySeconds * 0.5))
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

    /// A caption that grows word by word.
    private static func say(
        _ text: String, line: Int, role: AidenLiveVoiceCaptionRole, over seconds: Double,
        to continuation: AsyncThrowingStream<AidenLiveVoiceEvent, Error>.Continuation
    ) async throws {
        let words = text.split(separator: " ")
        for count in 1...words.count {
            let said = words.prefix(count).joined(separator: " ")
            continuation.yield(.caption(line: line, role: role, text: said, isFinal: count == words.count))
            try await Task.sleep(for: .seconds(seconds / Double(words.count)))
        }
    }

    /// How loud speech is at a moment: syllables, with a breath between phrases.
    static func loudness(at time: Double) -> Double {
        let syllable = abs(sin(time * 3.4 * .pi))
        let stress = 0.65 + 0.35 * sin(time * 5.3)
        let breath = time.truncatingRemainder(dividingBy: 1.7) < 1.45 ? 1.0 : 0
        return syllable * stress * breath
    }

    /// 24 kHz mono 16-bit little-endian audio as loud as speech.
    private static func speech(seconds: Double) -> Data {
        let rate = Double(AidenLiveVoiceWire.outputSampleRate)
        let frames = Int(seconds * rate)
        var data = Data(capacity: frames * 2)
        for frame in 0..<frames {
            let time = Double(frame) / rate
            let sample = Int16(sin(time * 2 * .pi * 220) * 0.4 * loudness(at: time) * Double(Int16.max))
            withUnsafeBytes(of: sample.littleEndian) { data.append(contentsOf: $0) }
        }
        return data
    }
}

/// A microphone that hears the scripted question, then a quiet room, and plays nothing.
@MainActor
final class AidenDemoLiveVoiceAudio: AidenLiveVoiceAudioIO {
    private var feed: Task<Void, Never>?

    func start() async throws -> AsyncStream<AidenLiveVoiceAudioSignal> {
        stop()
        let (stream, continuation) = AsyncStream.makeStream(of: AidenLiveVoiceAudioSignal.self, bufferingPolicy: .bufferingNewest(16))
        let silence = Data(count: AidenLiveVoiceWire.chunkMs * AidenLiveVoiceWire.inputSampleRate / 1_000 * 2)
        feed = Task {
            let opened = ContinuousClock.now
            while !Task.isCancelled {
                let said = (ContinuousClock.now - opened) / .seconds(1) - AidenDemoLiveVoiceTransport.questionStart
                let isSpeaking = (0..<AidenDemoLiveVoiceTransport.questionSeconds).contains(said)
                let level = isSpeaking ? 0.2 + 0.6 * AidenDemoLiveVoiceTransport.loudness(at: said) : 0.05
                continuation.yield(.input(silence, level: Float(level)))
                try? await Task.sleep(for: .milliseconds(AidenLiveVoiceWire.chunkMs))
            }
            continuation.finish()
        }
        return stream
    }

    func play(_ pcm16: Data) {}
    func flushPlayback() {}

    func stop() {
        feed?.cancel()
        feed = nil
    }
}
#endif
