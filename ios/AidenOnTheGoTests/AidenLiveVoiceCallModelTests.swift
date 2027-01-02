import SwiftUI
import Synchronization
import XCTest
@testable import AidenOnTheGo

/// A Live call from tap to hang-up, against a scripted computer and a fake
/// microphone: what reaches the computer, what the screen says, and that a
/// call which ended doesn't leave a session open on the computer.
@MainActor
final class AidenLiveVoiceCallModelTests: XCTestCase {
    private static let chunk = 1_280

    // MARK: - Fakes

    private final class Computer: AidenLiveVoiceTransport {
        struct State {
            var starts = 0
            var posts: [Data] = []
            var inFlight = 0
            var mostInFlight = 0
            var hungUp: [String] = []
            var stills: [Data] = []
            var startError: (any Error)?
            var postError: (any Error)?
        }

        let state = Mutex(State())
        let session: AidenLiveVoiceSession
        let events: AsyncThrowingStream<AidenLiveVoiceEvent, Error>
        let feed: AsyncThrowingStream<AidenLiveVoiceEvent, Error>.Continuation
        /// While set, a start waits until `releaseStart()`.
        private let startGate: AsyncStream<Void>?
        private let opensStart: AsyncStream<Void>.Continuation?

        init(holdsStart: Bool = false, camera: Bool = false) {
            session = AidenLiveVoiceSession(
                sessionId: "live_test_session_0000001", chunkMs: 40, maxBytesPerPost: 12_800, camera: camera, maxDurationSeconds: 900
            )
            (events, feed) = AsyncThrowingStream.makeStream(of: AidenLiveVoiceEvent.self)
            if holdsStart {
                let (gate, opens) = AsyncStream.makeStream(of: Void.self)
                startGate = gate
                opensStart = opens
            } else {
                startGate = nil
                opensStart = nil
            }
        }

        func releaseStart() { opensStart?.yield() }

        func liveVoiceStatus() async throws -> AidenLiveVoiceStatus { .available(camera: false, maxDurationSeconds: 900) }

        func startLiveVoice() async throws -> AidenLiveVoiceSession {
            let error = state.withLock { state in
                state.starts += 1
                return state.startError
            }
            if let startGate { for await _ in startGate { break } }
            if let error { throw error }
            return session
        }

        func sendLiveVoiceAudio(sessionId: String, pcm16: Data) async throws {
            let error = state.withLock { state in
                state.inFlight += 1
                state.mostInFlight = max(state.mostInFlight, state.inFlight)
                return state.postError
            }
            // A post takes a moment, so a second one could overlap if the model let it.
            try? await Task.sleep(for: .milliseconds(2))
            state.withLock { state in
                state.inFlight -= 1
                if error == nil { state.posts.append(pcm16) }
            }
            if let error { throw error }
        }

        func sendLiveVoiceFrame(sessionId: String, jpeg: Data) async throws {
            state.withLock { $0.stills.append(jpeg) }
        }

        func endLiveVoice(sessionId: String) async throws {
            state.withLock { $0.hungUp.append(sessionId) }
        }

        func liveVoiceEvents(sessionId: String) -> AsyncThrowingStream<AidenLiveVoiceEvent, Error> { events }

        var posted: Data { state.withLock { $0.posts.reduce(Data(), +) } }
    }

    @MainActor
    private final class Microphone: AidenLiveVoiceAudioIO {
        var startError: AidenLiveVoiceAudioError?
        /// While set, opening waits until `finishOpening()`.
        var holdsStart = false
        private(set) var isOpening = false
        private var startGate: CheckedContinuation<Void, Never>?
        private(set) var played: [Data] = []
        private(set) var flushes = 0
        private(set) var stops = 0
        private var continuation: AsyncStream<AidenLiveVoiceAudioSignal>.Continuation?

        func start() async throws -> AsyncStream<AidenLiveVoiceAudioSignal> {
            if holdsStart {
                isOpening = true
                await withCheckedContinuation { startGate = $0 }
                isOpening = false
            }
            if let startError { throw startError }
            let (stream, continuation) = AsyncStream.makeStream(of: AidenLiveVoiceAudioSignal.self)
            self.continuation = continuation
            return stream
        }

        func finishOpening() {
            startGate?.resume()
            startGate = nil
        }

        func play(_ pcm16: Data) { played.append(pcm16) }

        func flushPlayback() { flushes += 1 }

        func stop() {
            stops += 1
            continuation?.finish()
            continuation = nil
        }

        var isOpen: Bool { continuation != nil }

        /// One 40 ms chunk, every byte `marker`, so the order on the wire can be checked.
        func hear(_ marker: UInt8, level: Float = 0.4) {
            continuation?.yield(.input(Data(repeating: marker, count: AidenLiveVoiceCallModelTests.chunk), level: level))
        }

        func signal(_ signal: AidenLiveVoiceAudioSignal) { continuation?.yield(signal) }
    }

    private func eventually(
        _ what: String,
        file: StaticString = #filePath,
        line: UInt = #line,
        _ condition: () -> Bool
    ) async {
        for _ in 0..<400 {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("timed out waiting for \(what)", file: file, line: line)
    }

    /// A call that's connected and has said it's ready.
    private func readyCall(
        computer: Computer? = nil,
        microphone: Microphone? = nil,
        keepAliveInterval: Duration = .seconds(60)
    ) async -> AidenLiveVoiceCallModel {
        let computer = computer ?? Computer()
        let microphone = microphone ?? Microphone()
        let model = AidenLiveVoiceCallModel(
            machineName: "Studio Mac", transport: computer, audio: microphone, keepAliveInterval: keepAliveInterval
        )
        model.start()
        XCTAssertEqual(model.phase, .connecting)
        await eventually("the microphone to open") { microphone.isOpen && computer.state.withLock { $0.starts } == 1 }
        computer.feed.yield(.ready)
        await eventually("the call to be ready") { model.phase == .listening }
        return model
    }

    /// Call again is still on screen for the second tap of a double tap.
    func testASecondTapWhileACallConnectsStartsNothing() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        XCTAssertTrue(model.start())
        XCTAssertFalse(model.start())
        await eventually("the call to connect") { microphone.isOpen && computer.state.withLock { $0.starts } == 1 }
        XCTAssertFalse(model.start())
        XCTAssertEqual(computer.state.withLock { $0.starts }, 1)
        model.end()
        XCTAssertTrue(model.start(), "a call that ended can be made again")
        model.end()
    }

    // MARK: - Sending audio

    func testAudioWaitsForReadyKeepingItsLastMomentThenGoesInWholeChunksOnePostAtATimeAndInOrder() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        model.start()
        await eventually("the call to connect") { microphone.isOpen && computer.state.withLock { $0.starts } == 1 }
        // Eight hundred milliseconds of talk while the call connects.
        for marker in UInt8(1)...20 { microphone.hear(marker) }
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertTrue(computer.posted.isEmpty, "nothing is sent before the computer says it's ready")

        computer.feed.yield(.ready)
        await eventually("the call to be ready") { model.phase == .listening }
        for marker in UInt8(21)...45 { microphone.hear(marker) }
        // Only the last 200 ms from before ready goes, so the call opens close to live.
        let heard = (UInt8(16)...45).reduce(into: Data()) { $0.append(Data(repeating: $1, count: Self.chunk)) }
        // Whatever is left is under four chunks and waits for more.
        await eventually("most of the audio to be posted") { computer.posted.count > heard.count - 4 * Self.chunk }

        let state = computer.state.withLock { $0 }
        XCTAssertEqual(state.mostInFlight, 1)
        for post in state.posts {
            XCTAssertEqual(post.count % Self.chunk, 0, "a post holds whole chunks")
            XCTAssertLessThanOrEqual(post.count, 12_800)
            XCTAssertGreaterThanOrEqual(post.count, 4 * Self.chunk, "chunks are gathered, not posted every 40 ms")
        }
        XCTAssertEqual(computer.posted, heard.prefix(computer.posted.count), "audio arrives in the order it was heard")
        model.end()
    }

    func testMutedAudioReachesTheComputerOnlyAsSilence() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)

        model.toggleMute()
        XCTAssertTrue(model.isMuted)
        for marker in UInt8(1)...8 { microphone.hear(marker) }
        // Each muted chunk shows as silence on the meter once it's been heard.
        await eventually("the muted chunks to be heard") { model.levels.count == 8 }
        XCTAssertEqual(Set(model.levels), [0])
        // The words stay on the phone, but the call keeps sending, so the
        // computer never takes a muted call for an idle one.
        await eventually("the muted stretch to be posted") { computer.posted.count == 8 * Self.chunk }
        XCTAssertEqual(computer.posted, Data(count: 8 * Self.chunk))
        model.toggleMute()
        for marker in UInt8(9)...12 { microphone.hear(marker) }

        await eventually("the unmuted audio to be posted") { computer.posted.count == 12 * Self.chunk }
        XCTAssertEqual(
            computer.posted.suffix(4 * Self.chunk),
            (UInt8(9)...12).reduce(into: Data()) { $0.append(Data(repeating: $1, count: Self.chunk)) }
        )
        model.end()
    }

    func testAHeldCallWithAQuietMicrophoneStillReachesTheComputer() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone, keepAliveInterval: .milliseconds(20))

        // Live and unmuted with nothing heard: nothing is invented.
        try? await Task.sleep(for: .milliseconds(80))
        XCTAssertTrue(computer.posted.isEmpty)

        // iOS stops the microphone while a phone call has the audio.
        microphone.signal(.interruption(began: true))
        await eventually("the pause") { model.isPausedBySystem }
        await eventually("silence to reach the computer") { computer.posted.count >= 4 * Self.chunk }
        XCTAssertEqual(computer.posted, Data(count: computer.posted.count), "a held call sends only silence")
        XCTAssertTrue(model.phase.isLive)

        microphone.signal(.interruption(began: false))
        await eventually("the resume") { !model.isPausedBySystem }
        model.toggleMute()
        let beforeMute = computer.state.withLock { $0.posts.count }
        await eventually("a muted call to keep reaching the computer") { computer.state.withLock { $0.posts.count } > beforeMute }
        model.end()
    }

    func testAPostTheComputerNoLongerKnowsEndsTheCallWithoutAHangUp() async throws {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)
        let gone = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(#"{"code":"stream_gone","message":"Gone.","requestId":"req-410","retryable":false}"#.utf8)
        )
        computer.state.withLock { $0.postError = AidenRemoteClientError.server(statusCode: 410, body: gone) }
        for marker in UInt8(1)...4 { microphone.hear(marker) }

        await eventually("the call to end") { !model.phase.isLive }
        XCTAssertEqual(model.phase, .ended(message: "The connection to your computer was lost."))
        XCTAssertGreaterThan(microphone.stops, 0, "the microphone closes with the call")
        XCTAssertTrue(computer.state.withLock { $0.hungUp }.isEmpty)
    }

    // MARK: - What the computer says

    func testRepliesPlayAndTalkingOverOneDropsWhatIsQueued() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)

        computer.feed.yield(.audio(Data(count: 480)))
        await eventually("the reply to play") { model.phase == .speaking }
        XCTAssertEqual(microphone.played, [Data(count: 480)])

        computer.feed.yield(.interrupted)
        await eventually("the reply to stop") { model.phase == .listening }
        XCTAssertEqual(microphone.flushes, 1)

        computer.feed.yield(.audio(Data(count: 480)))
        computer.feed.yield(.turnComplete)
        microphone.hear(1)
        await eventually("the turn to finish") { microphone.played.count == 2 && model.phase == .listening }
        model.end()
    }

    /// The computer sends a reply faster than it's spoken, so its level is
    /// kept until the moment it plays, and rests once it has all been said.
    func testAReplysLevelFollowsWhatIsPlayingNotWhatHasArrived() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)

        computer.feed.yield(.audio(Self.reply(amplitude: 0.5, milliseconds: 120) + Self.reply(amplitude: 0, milliseconds: 80)))
        await eventually("the reply") { model.phase == .speaking }
        XCTAssertTrue(model.levels.allSatisfy { $0 == 0 }, "nothing has been heard of it yet")

        // Each chunk the microphone hears is 40 ms gone by.
        for _ in 1...3 { microphone.hear(1, level: 0.9) }
        await eventually("the loud part") { model.levels.count == 3 }
        XCTAssertEqual(Set(model.levels), [AidenLiveVoiceAudioEngine.level(rms: 0.5)], "the reply's own level, not the room's")
        for _ in 1...4 { microphone.hear(1, level: 0.9) }
        await eventually("the rest of it") { model.levels.count == 7 }
        XCTAssertEqual(model.levels.suffix(4), [0, 0, 0, 0], "a reply that has all been said leaves the bars at rest")

        // Talking over one drops its levels with its sound.
        computer.feed.yield(.audio(Self.reply(amplitude: 0.5, milliseconds: 400)))
        await eventually("the second reply") { microphone.played.count == 2 }
        computer.feed.yield(.interrupted)
        await eventually("the interruption") { model.phase == .listening }
        microphone.hear(1, level: 0.25)
        await eventually("the person") { model.levels.last == 0.25 }
        model.end()
    }

    func testAReplyIsSpokenUntilItHasBeenHeardNotUntilItHasArrived() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)
        // Captions come down the same stream, so one marks what has arrived.
        func arrived(_ line: Int) async {
            computer.feed.yield(.caption(line: line, role: .model, text: "\(line)", isFinal: true))
            await eventually("line \(line)") { model.captions.last?.id == line }
        }

        computer.feed.yield(.audio(Self.reply(amplitude: 0.5, milliseconds: 80)))
        computer.feed.yield(.turnComplete)
        await arrived(1)
        XCTAssertEqual(model.phase, .speaking, "all of it is here, and none of it has been heard")
        microphone.hear(1, level: 0)
        await eventually("half of it") { model.levels.count == 1 }
        XCTAssertEqual(model.phase, .speaking)
        microphone.hear(1, level: 0)
        await eventually("the end of it") { model.phase == .listening }

        // A second reply that starts while the first still plays keeps the turn.
        computer.feed.yield(.audio(Self.reply(amplitude: 0.5, milliseconds: 40)))
        computer.feed.yield(.turnComplete)
        computer.feed.yield(.audio(Self.reply(amplitude: 0.5, milliseconds: 40)))
        await arrived(2)
        for _ in 1...3 { microphone.hear(1, level: 0) }
        await eventually("both replies") { model.levels.last == 0 && model.levels.count >= 3 }
        XCTAssertEqual(model.phase, .speaking, "the second reply hasn't finished arriving")
        computer.feed.yield(.turnComplete)
        await eventually("its end") { model.phase == .listening }

        // The system's pause drops what was left to say, and the turn with it.
        computer.feed.yield(.audio(Self.reply(amplitude: 0.5, milliseconds: 400)))
        computer.feed.yield(.turnComplete)
        await arrived(3)
        XCTAssertEqual(model.phase, .speaking)
        microphone.signal(.interruption(began: true))
        await eventually("the pause") { model.phase == .listening }
        model.end()
    }

    func testTheLevelRestsWhileTheSystemHoldsTheAudio() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)
        microphone.hear(1, level: 0.8)
        await eventually("the person") { model.levels.last == 0.8 }
        microphone.signal(.interruption(began: true))
        await eventually("the pause") { model.isPausedBySystem }
        XCTAssertEqual(model.levels, [], "the microphone stops then, so nothing else would bring the level down")

        computer.feed.yield(.audio(Self.reply(amplitude: 0.5, milliseconds: 400)))
        await eventually("a reply nobody can hear") { microphone.played.count == 1 }
        microphone.signal(.interruption(began: false))
        await eventually("the audio to come back") { !model.isPausedBySystem }
        microphone.hear(1, level: 0)
        await eventually("the next moment") { !model.levels.isEmpty }
        XCTAssertEqual(model.levels, [0], "what came while the audio was held was never played")
        model.end()
    }

    /// 24 kHz audio at one steady level: a square wave, so its level is its amplitude.
    private static func reply(amplitude: Float, milliseconds: Int) -> Data {
        let sample = Int16(amplitude * 32_768)
        return (0..<(AidenLiveVoiceWire.outputSampleRate * milliseconds / 1_000)).reduce(into: Data()) { data, index in
            withUnsafeBytes(of: (index.isMultiple(of: 2) ? sample : -sample).littleEndian) { data.append(contentsOf: $0) }
        }
    }

    func testCaptionsReplaceTheirLineAndKeepTheLatestFew() async {
        let computer = Computer()
        let model = await readyCall(computer: computer)

        computer.feed.yield(.caption(line: 1, role: .user, text: "What's on", isFinal: false))
        computer.feed.yield(.caption(line: 1, role: .user, text: "What's on today?", isFinal: true))
        await eventually("the first line") { model.captions.first?.isFinal == true }
        XCTAssertEqual(model.captions.map(\.text), ["What's on today?"])

        for line in 2...6 {
            computer.feed.yield(.caption(line: line, role: line.isMultiple(of: 2) ? .model : .user, text: "Line \(line)", isFinal: false))
        }
        computer.feed.yield(.caption(line: 5, role: .user, text: "Line five, said in full", isFinal: true))
        await eventually("the later lines") { model.captions.contains { $0.isFinal && $0.id == 5 } }
        XCTAssertEqual(model.captions.map(\.id), [3, 4, 5, 6], "the oldest lines go first")
        XCTAssertEqual(model.captions.first { $0.id == 5 }?.text, "Line five, said in full")
        XCTAssertEqual(model.captions.first { $0.id == 4 }?.role, .model)
        model.end()
    }

    func testTheComputerEndingTheCallSaysWhyAndSendsNoHangUp() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)

        computer.feed.yield(.ended(reason: .timeLimit, message: nil))
        await eventually("the call to end") { !model.phase.isLive }
        XCTAssertEqual(model.phase, .ended(message: "The call reached its time limit."))
        XCTAssertGreaterThan(microphone.stops, 0)
        XCTAssertNil(model.hangUp)
        XCTAssertTrue(computer.state.withLock { $0.hungUp }.isEmpty)
    }

    func testTheComputersOwnWordsWinOverTheReasonsSentence() async {
        let computer = Computer()
        let model = await readyCall(computer: computer)
        computer.feed.yield(.ended(reason: .failed, message: "Google refused the key on your computer."))
        await eventually("the call to end") { !model.phase.isLive }
        XCTAssertEqual(model.phase, .ended(message: "Google refused the key on your computer."))
    }

    func testALostStreamEndsTheCallAndHangsUpTheSession() async {
        let computer = Computer()
        let model = await readyCall(computer: computer)
        computer.feed.finish()
        await eventually("the call to end") { !model.phase.isLive }
        XCTAssertEqual(model.phase, .ended(message: "The connection to your computer was lost."))
        await model.hangUp?.value
        XCTAssertEqual(computer.state.withLock { $0.hungUp }, [computer.session.sessionId])
    }

    // MARK: - Hanging up

    func testHangingUpSendsOneHangUpAndIgnoresWhatArrivesAfter() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)
        computer.feed.yield(.caption(line: 1, role: .user, text: "Hello", isFinal: true))
        await eventually("the caption") { model.captions.count == 1 }

        model.end()
        XCTAssertEqual(model.phase, .ended(message: nil))
        await model.hangUp?.value
        XCTAssertEqual(computer.state.withLock { $0.hungUp }, [computer.session.sessionId])
        XCTAssertGreaterThan(microphone.stops, 0)

        computer.feed.yield(.caption(line: 2, role: .model, text: "Too late", isFinal: true))
        computer.feed.yield(.audio(Data(count: 480)))
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(model.captions.map(\.text), ["Hello"])
        XCTAssertTrue(microphone.played.isEmpty)
        XCTAssertEqual(model.phase, .ended(message: nil))

        model.end()
        try? await Task.sleep(for: .milliseconds(10))
        XCTAssertEqual(computer.state.withLock { $0.hungUp }.count, 1, "a second tap sends nothing more")
    }

    func testACallEndedWhileTheComputerStartsItHangsUpTheSessionItMade() async {
        let computer = Computer(holdsStart: true)
        let microphone = Microphone()
        let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        model.start()
        await eventually("the start to reach the computer") { computer.state.withLock { $0.starts } == 1 }

        model.end()
        XCTAssertEqual(model.phase, .ended(message: nil))
        computer.releaseStart()
        await eventually("the late session to be hung up") { computer.state.withLock { $0.hungUp } == [computer.session.sessionId] }
        XCTAssertEqual(model.phase, .ended(message: nil), "the late session never shows")
    }

    func testBackgroundingEndsTheCallAndSaysSo() async {
        let computer = Computer()
        let model = await readyCall(computer: computer)
        model.endForBackground()
        XCTAssertEqual(model.phase, .ended(message: "The call ended when Aiden left the screen."))
        await model.hangUp?.value
        XCTAssertEqual(computer.state.withLock { $0.hungUp }, [computer.session.sessionId])
    }

    // MARK: - Starting

    func testADeniedMicrophoneSaysSoAndNeverReachesTheComputer() async {
        let computer = Computer()
        let microphone = Microphone()
        microphone.startError = .microphoneDenied
        let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        model.start()
        await eventually("the call to end") { !model.phase.isLive }
        XCTAssertEqual(model.phase, .ended(message: "Allow microphone access in Settings to talk to Aiden."))
        XCTAssertEqual(computer.state.withLock { $0.starts }, 0)
    }

    func testARefusedStartShowsTheComputersSentence() async throws {
        let computer = Computer()
        let body = try AidenRemoteJSONDecoder.decode(
            AidenRemoteErrorEnvelope.Body.self,
            from: Data(#"{"code":"capability_denied","message":"Add a Google API key on your computer to make Live calls.","requestId":"req-403","retryable":false}"#.utf8)
        )
        computer.state.withLock { $0.startError = AidenRemoteClientError.server(statusCode: 403, body: body) }
        let microphone = Microphone()
        let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        model.start()
        await eventually("the call to end") { !model.phase.isLive }
        XCTAssertEqual(model.phase, .ended(message: "Add a Google API key on your computer to make Live calls."))
        XCTAssertGreaterThan(microphone.stops, 0, "the microphone it opened closes")
        XCTAssertTrue(computer.state.withLock { $0.hungUp }.isEmpty)

        computer.state.withLock { $0.startError = URLError(.notConnectedToInternet) }
        model.start()
        await eventually("the second call to end") { !model.phase.isLive }
        XCTAssertEqual(model.phase, .ended(message: "Your computer couldn't start the call."))
    }

    func testASystemInterruptionHoldsTheMicrophoneAndQuietsTheReply() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)

        microphone.signal(.interruption(began: true))
        await eventually("the pause") { model.isPausedBySystem }
        XCTAssertEqual(microphone.flushes, 1)
        // One whole post's worth each side of the pause.
        for marker in UInt8(1)...4 { microphone.hear(marker) }
        microphone.signal(.interruption(began: false))
        await eventually("the resume") { !model.isPausedBySystem }
        for marker in UInt8(5)...8 { microphone.hear(marker) }
        await eventually("the audio after the pause") { computer.posted.count == 8 * Self.chunk }
        XCTAssertEqual(computer.posted.prefix(4 * Self.chunk), Data(count: 4 * Self.chunk), "what's heard during the pause goes as silence")
        XCTAssertEqual(
            computer.posted.suffix(4 * Self.chunk),
            (UInt8(5)...8).reduce(into: Data()) { $0.append(Data(repeating: $1, count: Self.chunk)) }
        )
        model.end()
    }

    // MARK: - What the screen shows

    func testTheStatusLineSaysWhereTheCallIsAndOnWhichComputer() async {
        let computer = Computer()
        let microphone = Microphone()
        let fresh = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        XCTAssertEqual(fresh.statusLine, "Connecting to Studio Mac…")
        XCTAssertFalse(fresh.isHearable)

        let model = await readyCall(computer: computer, microphone: microphone)
        XCTAssertEqual(model.statusLine, "Listening on Studio Mac")
        XCTAssertTrue(model.isHearable)
        model.toggleMute()
        XCTAssertEqual(model.statusLine, "Muted")
        XCTAssertFalse(model.isHearable)

        computer.feed.yield(.audio(Data(count: 480)))
        await eventually("the reply") { model.phase == .speaking }
        XCTAssertEqual(model.statusLine, "Muted")
        XCTAssertTrue(model.isHearable, "Aiden is still heard over a muted microphone")
        model.toggleMute()
        XCTAssertEqual(model.statusLine, "Speaking")

        microphone.signal(.interruption(began: true))
        await eventually("the pause") { model.isPausedBySystem }
        XCTAssertEqual(model.statusLine, "Paused while another call uses audio")
        XCTAssertFalse(model.isHearable)

        computer.feed.yield(.ended(reason: .timeLimit, message: nil))
        await eventually("the end") { !model.phase.isLive }
        XCTAssertEqual(model.statusLine, "The call reached its time limit.")
        XCTAssertEqual(model.endedReason, model.statusLine)
    }

    func testTheCamerasPlaceIsKeptUntilTheComputerSaysItTakesNoStills() async {
        for takesStills in [true, false] {
            let computer = Computer(camera: takesStills)
            let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: Microphone())
            XCTAssertTrue(model.mayOfferCamera)
            model.start()
            XCTAssertTrue(model.mayOfferCamera)
            computer.feed.yield(.ready)
            await eventually("the call to be ready") { model.phase == .listening }
            XCTAssertEqual(model.mayOfferCamera, takesStills)
            model.end()
        }
    }

    func testTheBarsRestInAQuietRoomAndSpreadTheNewestWordFromTheMiddle() {
        XCTAssertEqual(AidenLiveVoiceBars.heights([]), [Double](repeating: 0, count: 7))
        XCTAssertEqual(AidenLiveVoiceBars.heights([0.1, 0.05, 0.12, 0.1]), [Double](repeating: 0, count: 7))
        XCTAssertFalse(AidenLiveVoiceBars.isSpeaking([0.1, 0.05]))

        // A word that has only just begun stands in the middle alone.
        let begun = AidenLiveVoiceBars.heights([0, 0, 0, 0.8])
        XCTAssertEqual(begun[3], 1, accuracy: 0.001)
        XCTAssertEqual(begun.filter { $0 == 0 }.count, 6)
        // One moment later it has moved a bar out on each side.
        let passed = AidenLiveVoiceBars.heights([0, 0, 0, 0.8, 0])
        XCTAssertEqual(passed.map { $0 > 0 }, [false, false, true, false, true, false, false])
        XCTAssertEqual(passed[2], passed[4])

        // A louder voice stands taller, and nothing leaves the frame.
        let soft = AidenLiveVoiceBars.heights([0.4, 0.4, 0.4, 0.4])
        let loud = AidenLiveVoiceBars.heights([3, .nan, 0.9, 0.7])
        XCTAssertGreaterThan(loud[3], soft[3])
        XCTAssertTrue(loud.allSatisfy { (0...1).contains($0) })
        XCTAssertTrue(AidenLiveVoiceBars.isSpeaking([0.7, 0, 0, 0]), "a gap between two words isn't the end of speech")
    }

    /// Nothing is felt while the microphone is open; then one tap says how the call ended.
    func testACallIsFeltOnceAsItEndsAndNotWhileItRuns() async throws {
        for endedByPerson in [true, false] {
            let computer = Computer()
            let model = await readyCall(computer: computer)
            let haptics = AidenHapticCenter(
                isApplicationActive: { true }, isAudioCaptureActive: { false }, supportsHaptics: true
            )
            let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first, "no window scene")
            let window = UIWindow(windowScene: scene)
            window.rootViewController = UIHostingController(rootView: AidenLiveVoiceCallView(model: model).environment(haptics))
            window.isHidden = false
            defer { window.isHidden = true }
            try await Task.sleep(for: .milliseconds(200))

            model.toggleMute()
            computer.feed.yield(.audio(Data(count: 480)))
            await eventually("the reply") { model.phase == .speaking }
            try await Task.sleep(for: .milliseconds(100))
            XCTAssertEqual(haptics.pulse.sequence, 0, "something was felt during the call")

            if endedByPerson { model.end() } else { computer.feed.yield(.ended(reason: .idle, message: nil)) }
            await eventually("the end to be felt") { haptics.pulse.sequence > 0 }
            try await Task.sleep(for: .milliseconds(100))
            XCTAssertEqual(haptics.pulse.sequence, 1)
            XCTAssertEqual(haptics.pulse.event, endedByPerson ? .actionStopped : .warning)
        }
    }

    // MARK: - Overlapping facts and late answers

    func testAReplyBeforeReadyShowsButNothingIsSentUntilReady() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        model.start()
        await eventually("the call to connect") { microphone.isOpen && computer.state.withLock { $0.starts } == 1 }

        computer.feed.yield(.audio(Data(count: 480)))
        await eventually("the early reply") { model.phase == .speaking }
        for marker in UInt8(1)...8 { microphone.hear(marker) }
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertTrue(computer.posted.isEmpty, "a reply isn't the computer saying it's ready")
        computer.feed.yield(.turnComplete)
        await eventually("the early turn to finish") { model.phase == .listening }

        computer.feed.yield(.ready)
        await eventually("what was just said to be posted") { !computer.posted.isEmpty }
        XCTAssertEqual(
            computer.posted,
            (UInt8(4)...8).reduce(into: Data()) { $0.append(Data(repeating: $1, count: Self.chunk)) }
        )
        model.end()
    }

    func testMuteAndASystemPauseHoldTheCallIndependently() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)
        model.toggleMute()
        microphone.signal(.interruption(began: true))
        await eventually("the pause") { model.isPausedBySystem }
        XCTAssertTrue(model.isMuted)

        microphone.signal(.interruption(began: false))
        await eventually("the resume") { !model.isPausedBySystem }
        XCTAssertTrue(model.isMuted, "the system giving the audio back doesn't unmute")
        for marker in UInt8(1)...4 { microphone.hear(marker) }
        await eventually("the muted audio to be posted") { computer.posted.count == 4 * Self.chunk }
        XCTAssertEqual(computer.posted, Data(count: 4 * Self.chunk))

        microphone.signal(.interruption(began: true))
        await eventually("the second pause") { model.isPausedBySystem }
        model.toggleMute()
        XCTAssertTrue(model.isPausedBySystem, "unmuting doesn't end the system's pause")
        model.end()
    }

    func testTheCameraAndMuteStayAsTheyWereAfterTheCallEndsAndANewCallClearsThem() async {
        let computer = Computer(camera: true)
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)
        XCTAssertTrue(model.offersCamera)
        model.toggleMute()
        microphone.signal(.interruption(began: true))
        await eventually("the pause") { model.isPausedBySystem }

        model.end()
        XCTAssertTrue(model.offersCamera)
        XCTAssertTrue(model.isMuted)
        XCTAssertFalse(model.isPausedBySystem)
        model.toggleMute()
        XCTAssertTrue(model.isMuted, "there is no call left to unmute")

        model.start()
        XCTAssertEqual(model.phase, .connecting)
        XCTAssertFalse(model.offersCamera)
        XCTAssertFalse(model.isMuted)
        model.end()
    }

    func testTheCameraOpensOnlyWhenTheCallTakesStillsAndSendsTheOneItTook() async {
        let blind = await readyCall()
        blind.openCamera()
        XCTAssertFalse(blind.isCameraOpen, "this computer takes no stills")
        blind.end()

        let computer = Computer(camera: true)
        let model = await readyCall(computer: computer)
        model.openCamera()
        XCTAssertTrue(model.isCameraOpen)
        model.closeCamera()
        XCTAssertFalse(model.isCameraOpen)

        model.openCamera()
        model.closeCamera(with: Data([1, 2, 3]))
        XCTAssertFalse(model.isCameraOpen)
        await eventually("the still to arrive") { computer.state.withLock { $0.stills } == [Data([1, 2, 3])] }
        model.end()
    }

    func testTheCameraGoesWhenTheComputerEndsTheCallAndItsLateStillReachesNoCall() async {
        let computer = Computer(camera: true)
        let model = await readyCall(computer: computer)
        model.openCamera()
        computer.feed.yield(.ended(reason: .timeLimit, message: nil))
        await eventually("the call to end") { !model.phase.isLive }
        XCTAssertFalse(model.isCameraOpen, "the camera covers the sentence that says why the call ended")

        model.openCamera()
        XCTAssertFalse(model.isCameraOpen, "there is no call to show it to")

        // The still was being prepared when the call ended.
        model.start()
        await eventually("the next call's session") { model.offersCamera }
        model.closeCamera(with: Data([1, 2, 3]))
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(computer.state.withLock { $0.stills }, [], "a photo taken for one call isn't shown to the next")
        model.end()
    }

    func testALateStillFromAnEarlierCallDoesNotCloseOrReachTheNextCallsCamera() async {
        let computer = Computer(camera: true)
        let model = await readyCall(computer: computer)
        model.openCamera()
        let firstPresentation = model.cameraPresentation
        XCTAssertNotNil(firstPresentation)

        computer.feed.yield(.ended(reason: .timeLimit, message: nil))
        await eventually("the first call to end") { !model.phase.isLive }
        XCTAssertFalse(model.isCameraOpen)

        model.start()
        await eventually("the second call's session") { model.offersCamera }
        model.openCamera()
        let secondPresentation = model.cameraPresentation
        XCTAssertNotNil(secondPresentation)
        XCTAssertNotEqual(firstPresentation, secondPresentation)

        // Call 1's detached JPEG encode finishes while Call 2's camera is open.
        model.closeCamera(with: Data([9, 8, 7]), for: firstPresentation)
        try? await Task.sleep(for: .milliseconds(30))
        XCTAssertTrue(model.isCameraOpen, "a late still from an earlier call must not close the active camera")
        XCTAssertEqual(model.cameraPresentation, secondPresentation)
        XCTAssertEqual(computer.state.withLock { $0.stills }, [], "a late still from an earlier call must not be sent to the next call")

        // Call 2's own still still goes through.
        model.closeCamera(with: Data([4, 5, 6]), for: secondPresentation)
        XCTAssertFalse(model.isCameraOpen)
        await eventually("the second call's still to arrive") { computer.state.withLock { $0.stills } == [Data([4, 5, 6])] }
        model.end()
    }

    func testAMicrophoneThatOpensAfterTheHangUpIsClosedAgain() async {
        let computer = Computer()
        let microphone = Microphone()
        microphone.holdsStart = true
        let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        model.start()
        await eventually("the microphone to be asked for") { microphone.isOpening }
        model.end()
        let stopsAtHangUp = microphone.stops

        microphone.finishOpening()
        await eventually("the late microphone to close") { microphone.stops > stopsAtHangUp }
        XCTAssertFalse(microphone.isOpen)
        XCTAssertEqual(model.phase, .ended(message: nil))
        XCTAssertEqual(computer.state.withLock { $0.starts }, 0, "no session is asked for after the hang-up")
    }

    func testAnEarlierCallsLateSessionIsHungUpWithoutEndingTheNewCall() async {
        let computer = Computer(holdsStart: true)
        let microphone = Microphone()
        let model = AidenLiveVoiceCallModel(machineName: "Studio Mac", transport: computer, audio: microphone)
        model.start()
        await eventually("the first start") { computer.state.withLock { $0.starts } == 1 }
        model.end()
        model.start()
        await eventually("the second start") { computer.state.withLock { $0.starts } == 2 }

        computer.releaseStart()
        await eventually("one session to be hung up") { computer.state.withLock { $0.hungUp }.count == 1 }
        XCTAssertEqual(model.phase, .connecting, "the new call carries on")
        model.end()
    }

    func testStartingDuringACallChangesNothing() async {
        let computer = Computer()
        let microphone = Microphone()
        let model = await readyCall(computer: computer, microphone: microphone)
        model.start()
        XCTAssertEqual(model.phase, .listening)
        try? await Task.sleep(for: .milliseconds(20))
        XCTAssertEqual(computer.state.withLock { $0.starts }, 1)
        XCTAssertEqual(microphone.stops, 0)
        model.end()
    }

    // MARK: - The call's own states

    private typealias Machine = AidenLiveVoiceCallMachine

    private let session = AidenLiveVoiceSession(
        sessionId: "live_test_session_0000001", chunkMs: 40, maxBytesPerPost: 12_800, camera: false, maxDurationSeconds: 900
    )

    /// One machine in each state, all on call 1.
    private var everyState: [Machine] {
        let opening = Machine.Event.start
        let starting: [Machine.Event] = [opening, .microphoneOpened(1)]
        let waiting = starting + [.sessionStarted(1, session)]
        let live = waiting + [.ready(1, waiting: 0)]
        return [[], [opening], starting, waiting, live, live + [.heard(1, waiting: 5_120)], live + [.hungUp]].map { events in
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
    }

    private func everyEvent(_ id: Int) -> [Machine.Event] {
        [
            .start, .microphoneOpened(id), .microphoneRefused(id, message: "No"), .sessionStarted(id, session),
            .sessionRefused(id, message: "No"), .ready(id, waiting: 0), .replied(id), .interrupted(id), .turnCompleted(id),
            .hostEnded(id, message: "Over"), .streamLost(id), .heard(id, waiting: 0), .microphoneFailed(id),
            .posted(id, waiting: 0), .postGone(id), .hungUp, .leftForeground,
        ]
    }

    func testEveryCallStateAnswersTheEventsItAllowsAndRefusesTheRest() {
        let post = Machine.Effect.post(1, sessionId: session.sessionId, bytes: 5_120)
        let hangUp = Machine.Effect.hangUp(sessionId: session.sessionId)
        let lost = "The connection to your computer was lost."
        let left = "The call ended when Aiden left the screen."
        XCTAssertEqual(everyState.map(\.state), [
            .idle, .openingMicrophone(1), .startingSession(1), .awaitingReady(1, session, nil),
            .live(1, session, .listening, isPosting: false), .live(1, session, .listening, isPosting: true), .ended(message: nil),
        ])
        typealias Answer = (Machine.State, [Machine.Effect])
        func answers(_ machine: Machine) -> [String: Answer] {
            switch machine.state {
            case .idle:
                return ["start": (.openingMicrophone(1), [.openCall(1)]), "hungUp": (.idle, []), "leftForeground": (.idle, [])]
            case .openingMicrophone:
                return [
                    "microphoneOpened": (.startingSession(1), []),
                    "microphoneRefused": (.ended(message: "No"), [.closeCall]),
                    "hungUp": (.ended(message: nil), [.closeCall]),
                    "leftForeground": (.ended(message: left), [.closeCall]),
                ]
            case .startingSession:
                return [
                    "sessionStarted": (.awaitingReady(1, session, nil), []),
                    "sessionRefused": (.ended(message: "No"), [.closeCall]),
                    "hungUp": (.ended(message: nil), [.closeCall]),
                    "leftForeground": (.ended(message: left), [.closeCall]),
                ]
            case .awaitingReady:
                return [
                    "ready": (.live(1, session, .listening, isPosting: false), []),
                    "replied": (.awaitingReady(1, session, .speaking), []),
                    "interrupted": (.awaitingReady(1, session, .listening), [.flushPlayback]),
                    "turnCompleted": (.awaitingReady(1, session, .listening), []),
                    "heard": (.awaitingReady(1, session, nil), []),
                    "hostEnded": (.ended(message: "Over"), [.closeCall]),
                    "streamLost": (.ended(message: lost), [.closeCall, hangUp]),
                    "microphoneFailed": (.ended(message: "The microphone stopped."), [.closeCall, hangUp]),
                    "hungUp": (.ended(message: nil), [.closeCall, hangUp]),
                    "leftForeground": (.ended(message: left), [.closeCall, hangUp]),
                ]
            case .live(_, _, _, let isPosting):
                var all: [String: Answer] = [
                    "ready": (.live(1, session, .listening, isPosting: isPosting), []),
                    "replied": (.live(1, session, .speaking, isPosting: isPosting), []),
                    "interrupted": (.live(1, session, .listening, isPosting: isPosting), [.flushPlayback]),
                    "turnCompleted": (.live(1, session, .listening, isPosting: isPosting), []),
                    "heard": (.live(1, session, .listening, isPosting: isPosting), []),
                    "hostEnded": (.ended(message: "Over"), [.closeCall]),
                    "streamLost": (.ended(message: lost), [.closeCall, hangUp]),
                    "microphoneFailed": (.ended(message: "The microphone stopped."), [.closeCall, hangUp]),
                    "hungUp": (.ended(message: nil), [.closeCall, hangUp]),
                    "leftForeground": (.ended(message: left), [.closeCall, hangUp]),
                ]
                if isPosting {
                    all["posted"] = (.live(1, session, .listening, isPosting: false), [])
                    all["postGone"] = (.ended(message: lost), [.closeCall])
                }
                return all
            case .ended:
                return [
                    "start": (.openingMicrophone(2), [.openCall(2)]),
                    "hungUp": (.ended(message: nil), []),
                    "leftForeground": (.ended(message: nil), []),
                ]
            }
        }
        for start in everyState {
            let allowed = answers(start)
            for event in everyEvent(1) {
                _ = AidenMachineTrace.take(from: Machine.self)
                var machine = start
                let effects = machine.handle(event)
                let name = Self.name(event)
                if let (state, expected) = allowed[name] {
                    XCTAssertEqual(machine.state, state, "\(start.state) + \(event)")
                    XCTAssertEqual(effects, expected, "\(start.state) + \(event)")
                    XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [])
                } else if start.call != nil {
                    XCTAssertEqual(machine, start, "\(start.state) + \(event)")
                    XCTAssertEqual(effects, [], "\(start.state) + \(event)")
                    XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map(\.event), [name])
                }
            }
        }
        var gathered = everyState[4]
        XCTAssertEqual(gathered.handle(.heard(1, waiting: 5_119)), [], "under four chunks waits")
        XCTAssertEqual(gathered.handle(.heard(1, waiting: 5_121)), [post], "only whole chunks go")
        XCTAssertEqual(gathered.handle(.heard(1, waiting: 9_999)), [], "one post at a time")
        XCTAssertEqual(
            gathered.handle(.posted(1, waiting: 64_000)),
            [.post(1, sessionId: session.sessionId, bytes: 12_800)],
            "a backlog goes the most a post may hold at a time"
        )
    }

    func testAnEarlierCallsEventsChangeNothingButWhatItLeftBehindIsPutAway() {
        _ = AidenMachineTrace.take(from: Machine.self)
        for start in everyState {
            for event in everyEvent(99) where event.call != nil {
                var machine = start
                let effects = machine.handle(event)
                XCTAssertEqual(machine, start, "\(start.state) + \(event)")
                switch event {
                case .microphoneOpened:
                    XCTAssertEqual(effects, start.call == nil ? [.stopAudio] : [], "a newer call keeps the microphone")
                case .sessionStarted:
                    XCTAssertEqual(effects, [.hangUp(sessionId: session.sessionId)])
                default:
                    XCTAssertEqual(effects, [], "\(start.state) + \(event)")
                }
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self), [], "a late answer is normal")
    }

    private static func name(_ event: Machine.Event) -> String {
        Mirror(reflecting: event).children.first?.label ?? "\(event)"
    }

    // MARK: - The phone's audio's own states

    private typealias Audio = AidenLiveVoiceAudioMachine

    /// One machine in each state, all on run 1.
    private var everyAudioState: [Audio] {
        [[], [.start], [.start, .opened(1)], [.start, .opened(1), .interruptionBegan(1)]].map { (events: [Audio.Event]) in
            var machine = Audio()
            for event in events { _ = machine.handle(event) }
            return machine
        }
    }

    private func everyAudioEvent(_ id: Int) -> [Audio.Event] {
        [
            .start, .opened(id), .refused(id), .interruptionBegan(id), .interruptionEnded(id),
            .routeChanged(id), .mediaServicesReset(id), .stop,
        ]
    }

    func testEveryAudioStateAnswersTheEventsItAllowsAndRefusesTheRest() {
        typealias Answer = (Audio.State, [Audio.Effect])
        let began: Answer = (.interrupted(1), [.silencePlayer, .report(.interruption(began: true))])
        let ended: Answer = (.running(1), [.reactivateSession, .restartCapture, .report(.interruption(began: false))])
        func answers(_ machine: Audio) -> [String: Answer] {
            var all: [String: Answer] = [
                "start": (.askingPermission((machine.run ?? 0) + 1), [.release]),
                "stop": (.stopped, [.release]),
            ]
            switch machine.state {
            case .stopped: break
            case .askingPermission:
                all["opened"] = (.running(1), [])
                all["refused"] = (.stopped, [])
            case .running:
                all["interruptionBegan"] = began
                all["interruptionEnded"] = ended
                all["routeChanged"] = (.running(1), [.restartCapture])
                all["mediaServicesReset"] = (.running(1), [.report(.failed)])
            case .interrupted:
                all["interruptionBegan"] = began
                all["interruptionEnded"] = ended
                all["routeChanged"] = (.interrupted(1), [])
                all["mediaServicesReset"] = (.interrupted(1), [.report(.failed)])
            }
            return all
        }
        XCTAssertEqual(everyAudioState.map(\.state), [.stopped, .askingPermission(1), .running(1), .interrupted(1)])
        for start in everyAudioState {
            let allowed = answers(start)
            for event in everyAudioEvent(1) {
                _ = AidenMachineTrace.take(from: Audio.self)
                var machine = start
                let effects = machine.handle(event)
                let name = Mirror(reflecting: event).children.first?.label ?? "\(event)"
                let (state, expected) = allowed[name] ?? (start.state, [])
                XCTAssertEqual(machine.state, state, "\(start.state) + \(event)")
                XCTAssertEqual(effects, expected, "\(start.state) + \(event)")
                XCTAssertEqual(
                    AidenMachineTrace.take(from: Audio.self).map(\.event),
                    allowed[name] == nil && start.run != nil ? [name] : [], "\(start.state) + \(event)"
                )
            }
        }
    }

    func testAnEarlierRunsNoticesChangeNothing() {
        _ = AidenMachineTrace.take(from: Audio.self)
        for start in everyAudioState {
            for event in everyAudioEvent(99) where event.run != nil {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], "\(start.state) + \(event)")
                XCTAssertEqual(machine, start, "\(start.state) + \(event)")
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Audio.self), [], "a late notice is normal")
    }

    // MARK: - The phone's audio, before the microphone opens

    /// Answers each ask for the microphone when the test says so, oldest first.
    @MainActor
    private final class PermissionPrompt {
        private(set) var asked = 0
        private var waiting: [CheckedContinuation<Bool, Never>] = []

        func ask() async -> Bool {
            asked += 1
            return await withCheckedContinuation { waiting.append($0) }
        }

        func answer(_ granted: Bool) { waiting.removeFirst().resume(returning: granted) }
    }

    private func failure(of start: Task<AsyncStream<AidenLiveVoiceAudioSignal>, any Error>) async -> AidenLiveVoiceAudioError? {
        do {
            _ = try await start.value
            return nil
        } catch {
            return error as? AidenLiveVoiceAudioError
        }
    }

    func testADeniedMicrophoneEndsTheStartAndTheNextOneAsksAgain() async {
        let prompt = PermissionPrompt()
        let engine = AidenLiveVoiceAudioEngine(askForMicrophone: prompt.ask)
        for ask in 1...2 {
            let start = Task { try await engine.start() }
            await eventually("the prompt") { prompt.asked == ask }
            prompt.answer(false)
            let error = await failure(of: start)
            XCTAssertEqual(error, .microphoneDenied)
        }
        // Neither has anything to play on without a call.
        engine.play(Data(count: 480))
        engine.flushPlayback()
    }

    func testAStopWhileAskingOpensNothingHoweverThePersonAnswers() async {
        for granted in [true, false] {
            let prompt = PermissionPrompt()
            let engine = AidenLiveVoiceAudioEngine(askForMicrophone: prompt.ask)
            let start = Task { try await engine.start() }
            await eventually("the prompt") { prompt.asked == 1 }
            engine.stop()
            prompt.answer(granted)
            let error = await failure(of: start)
            XCTAssertEqual(error, .unavailable)
        }
    }

    func testOnlyTheNewestStartTakesThePersonsAnswer() async {
        let prompt = PermissionPrompt()
        let engine = AidenLiveVoiceAudioEngine(askForMicrophone: prompt.ask)
        let first = Task { try await engine.start() }
        await eventually("the first prompt") { prompt.asked == 1 }
        let second = Task { try await engine.start() }
        await eventually("the second prompt") { prompt.asked == 2 }
        prompt.answer(true)
        let superseded = await failure(of: first)
        XCTAssertEqual(superseded, .unavailable)
        prompt.answer(false)
        let newest = await failure(of: second)
        XCTAssertEqual(newest, .microphoneDenied)
    }
}
