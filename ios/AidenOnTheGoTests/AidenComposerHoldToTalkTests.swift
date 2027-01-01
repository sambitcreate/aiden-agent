#if DEBUG
import AVFoundation
import Observation
import XCTest
@testable import AidenOnTheGo

/// Holding the composer's talk button dictates into the field, and letting
/// go keeps the words there for the person to send or edit.
@MainActor
final class AidenComposerHoldToTalkTests: XCTestCase {
    func testLettingGoKeepsTheWordsInTheField() async {
        let voice = HoldToTalkFakeVoice()
        let session = AidenComposerSession(text: "Please ", voice: voice)

        await session.beginHoldToTalk()
        XCTAssertTrue(session.isHoldingToTalk)
        XCTAssertTrue(session.isRecording)
        voice.hear("fix the flaky upload test")
        XCTAssertEqual(session.text, "Please fix the flaky upload test")

        await session.endHoldToTalk()

        XCTAssertFalse(session.isRecording)
        XCTAssertFalse(session.isHoldingToTalk)
        XCTAssertEqual(session.text, "Please fix the flaky upload test")
        XCTAssertEqual(voice.discards, 0, "Letting go keeps the recording's words")
    }

    func testLettingGoBeforeTheMicIsReadyStillEndsTheRecording() async {
        let voice = HoldToTalkFakeVoice()
        voice.holdsStart = true
        let session = AidenComposerSession(voice: voice)

        let hold = Task { await session.beginHoldToTalk() }
        while !voice.isBusy { await Task.yield() }
        await session.endHoldToTalk()
        voice.finishStarting()
        await hold.value

        XCTAssertFalse(session.isRecording, "The recording a quick tap started is ended once the mic is ready")
        XCTAssertFalse(voice.isBusy)
        XCTAssertEqual(voice.starts, 1)
    }

    func testAHoldWhileTheMicIsStillBusyStartsNothingMore() async {
        let voice = HoldToTalkFakeVoice()
        voice.holdsStart = true
        let session = AidenComposerSession(voice: voice)

        let first = Task { await session.beginHoldToTalk() }
        while !voice.isBusy { await Task.yield() }
        await session.beginHoldToTalk()
        voice.finishStarting()
        await first.value

        XCTAssertEqual(voice.starts, 1)
        XCTAssertTrue(session.isRecording)
        await session.endHoldToTalk()
        XCTAssertFalse(session.isRecording)
    }

    func testLettingGoWithoutAHoldLeavesARecordingAlone() async {
        let voice = HoldToTalkFakeVoice()
        let session = AidenComposerSession(voice: voice)
        await session.toggleVoice()

        await session.endHoldToTalk()

        XCTAssertTrue(session.isRecording, "A recording started by a tap ends with a tap, not a release")
    }

    func testLeavingDuringAHoldDropsTheRecording() async {
        let voice = HoldToTalkFakeVoice()
        let session = AidenComposerSession(voice: voice)
        await session.beginHoldToTalk()

        session.stopVoice()

        XCTAssertFalse(session.isRecording)
        XCTAssertFalse(session.isHoldingToTalk)
        XCTAssertEqual(voice.discards, 1)
        await session.endHoldToTalk()
        XCTAssertEqual(voice.starts, 1, "A release after leaving starts nothing")
    }

    func testARecordingThatEndsByItselfEndsTheHold() async {
        let voice = HoldToTalkFakeVoice()
        let session = AidenComposerSession(voice: voice)
        await session.beginHoldToTalk()

        voice.interrupt()

        XCTAssertFalse(session.isHoldingToTalk, "The hold outlived its recording")
        await session.beginHoldToTalk()
        XCTAssertEqual(voice.starts, 2, "A new hold starts a new recording")
        XCTAssertTrue(session.isHoldingToTalk)
        await session.endHoldToTalk()
        XCTAssertFalse(session.isRecording)
    }

    func testARecordingThatEndsUnderTheFingerKeepsTheWordsWhenLetGo() async {
        let voice = HoldToTalkFakeVoice()
        let session = AidenComposerSession(voice: voice)
        var tracker = AidenHoldToTalkTracker()
        // The button as the composer resolves it from the session.
        func buttonState() -> AidenComposerPrimaryActionState {
            .resolve(
                hasText: session.hasContent,
                canSend: session.hasContent,
                isRunning: false,
                canStop: false,
                voiceAvailable: true,
                isRecording: session.isRecording
            )
        }

        tracker.stateChanged(acceptsHold: buttonState().acceptsHold)
        tracker.press()
        XCTAssertEqual(tracker.holdTimerFired(), .holdBegan)
        await session.beginHoldToTalk()
        tracker.stateChanged(acceptsHold: buttonState().acceptsHold)
        voice.hear("rename the release branch")
        // Silence or the length limit ends the recording while still held.
        voice.interrupt()
        XCTAssertEqual(buttonState(), .send(isEnabled: true), "the button now offers Send under the finger")
        tracker.stateChanged(acceptsHold: buttonState().acceptsHold)

        XCTAssertEqual(tracker.pressEnded(), .holdEnded)
        await session.endHoldToTalk()
        XCTAssertNil(tracker.activation(in: buttonState()), "letting go must not send the dictated words")
        XCTAssertEqual(session.text, "rename the release branch")
        XCTAssertFalse(session.isRecording)
    }

    func testATapAfterAnUnreleasedHoldIsntEndedByALateRelease() async {
        let voice = HoldToTalkFakeVoice()
        let session = AidenComposerSession(voice: voice)
        await session.beginHoldToTalk()
        voice.interrupt()

        await session.toggleVoice()
        await session.endHoldToTalk()

        XCTAssertTrue(session.isRecording, "The release of a hold that already ended stopped a tap's recording")
        XCTAssertFalse(session.isHoldingToTalk)
    }

    func testATapClearsALeftoverHoldAndAHoldWithNoReleaseDoesntBlockTheNext() async {
        let voice = HoldToTalkFakeVoice()
        let session = AidenComposerSession(voice: voice)
        await session.beginHoldToTalk()
        voice.interrupt()
        await session.toggleVoice()
        XCTAssertTrue(session.isRecording)
        XCTAssertFalse(session.isHoldingToTalk, "a tap's recording isn't held")
        await session.toggleVoice()

        await session.beginHoldToTalk()
        XCTAssertTrue(session.isHoldingToTalk)
        XCTAssertEqual(voice.starts, 3)
        await session.endHoldToTalk()
        XCTAssertFalse(session.isRecording)
    }

    func testLeavingWhileAHoldStartsRecordsNothing() async {
        let voice = HoldToTalkFakeVoice()
        voice.holdsStart = true
        let session = AidenComposerSession(voice: voice)
        let hold = Task { await session.beginHoldToTalk() }
        while !voice.isBusy { await Task.yield() }

        session.stopVoice()
        voice.finishStarting()
        await hold.value

        XCTAssertFalse(session.isRecording)
        XCTAssertFalse(session.isHoldingToTalk)
    }

    func testAStartThatFailsEndsTheHoldAndTheNextOneWorks() async {
        let voice = HoldToTalkFakeVoice()
        voice.failsStart = true
        let session = AidenComposerSession(voice: voice)
        await session.beginHoldToTalk()
        XCTAssertFalse(session.isHoldingToTalk)
        await session.endHoldToTalk()
        XCTAssertEqual(voice.starts, 1, "the release of a hold that never recorded starts nothing")

        voice.failsStart = false
        await session.beginHoldToTalk()
        XCTAssertTrue(session.isHoldingToTalk)
        XCTAssertTrue(session.isRecording)
    }

    func testHoldingAgainWhileTheMicStartsKeepsRecordingUntilThatHoldEnds() async {
        let voice = HoldToTalkFakeVoice()
        voice.holdsStart = true
        let session = AidenComposerSession(voice: voice)
        let first = Task { await session.beginHoldToTalk() }
        while !voice.isBusy { await Task.yield() }
        await session.endHoldToTalk()
        XCTAssertFalse(session.isHoldingToTalk)
        await session.beginHoldToTalk()
        XCTAssertTrue(session.isHoldingToTalk, "the finger is down again")

        voice.finishStarting()
        await first.value

        XCTAssertTrue(session.isRecording, "the recording ended under the finger that took it up")
        XCTAssertEqual(voice.starts, 1)
        await session.endHoldToTalk()
        XCTAssertFalse(session.isRecording)
    }

    func testADroppedHoldsLateStartDoesntEndTheRecordingThatFollowed() async {
        let voice = HoldToTalkFakeVoice()
        voice.holdsStart = true
        let session = AidenComposerSession(voice: voice)
        let first = Task { await session.beginHoldToTalk() }
        while !voice.isBusy { await Task.yield() }
        session.stopVoice()

        voice.holdsStart = false
        await session.toggleVoice()
        XCTAssertTrue(session.isRecording)
        voice.finishStarting()
        await first.value

        XCTAssertTrue(session.isRecording, "the dropped hold ended a tap's recording")
    }

    // MARK: The hold's own states

    func testEveryHoldStateAnswersEveryEvent() {
        typealias Machine = AidenComposerHoldMachine
        func machine(_ events: Machine.Event...) -> Machine {
            var machine = Machine()
            for event in events { _ = machine.handle(event) }
            return machine
        }
        let none = machine()
        let starting = machine(.holdBegan(.idle))
        let released = machine(.holdBegan(.idle), .released(.busy))
        let held = machine(.holdBegan(.idle), .startReturned(1, .listening))
        XCTAssertEqual([none, starting, released, held].map(\.state), [
            .none, .starting(1, released: false), .starting(1, released: true), .held(1),
        ])
        XCTAssertEqual([none, starting, released, held].map(\.isDown), [false, true, false, true])

        let cases: [(Machine, Machine.Event, Machine.State, [Machine.Effect])] = [
            (none, .holdBegan(.idle), .starting(1, released: false), [.startRecording(1)]),
            (none, .startReturned(1, .idle), .none, []),
            (none, .tapped, .none, []),
            (none, .left, .none, []),
            (starting, .holdBegan(.idle), .starting(2, released: false), [.startRecording(2)]),
            (starting, .startReturned(1, .listening), .held(1), []),
            (starting, .startReturned(1, .busy), .held(1), []),
            (starting, .startReturned(1, .idle), .none, []),
            (starting, .released(.busy), .starting(1, released: true), []),
            (starting, .released(.listening), .none, [.stopRecording]),
            (starting, .tapped, .starting(1, released: true), []),
            (starting, .left, .none, []),
            (released, .holdBegan(.idle), .starting(2, released: false), [.startRecording(2)]),
            (released, .holdBegan(.busy), .starting(1, released: false), []),
            (released, .holdBegan(.listening), .starting(1, released: false), []),
            (released, .startReturned(1, .listening), .none, [.stopRecording]),
            (released, .startReturned(1, .busy), .none, []),
            (released, .startReturned(1, .idle), .none, []),
            (released, .tapped, .starting(1, released: true), []),
            (released, .left, .none, []),
            (held, .holdBegan(.idle), .starting(2, released: false), [.startRecording(2)]),
            (held, .released(.listening), .none, [.stopRecording]),
            (held, .released(.busy), .none, []),
            (held, .released(.idle), .none, []),
            (held, .tapped, .none, []),
            (held, .left, .none, []),
        ]
        for (start, event, state, effects) in cases {
            var machine = start
            XCTAssertEqual(machine.handle(event), effects, "\(start.state) + \(event)")
            XCTAssertEqual(machine.state, state, "\(start.state) + \(event)")
        }

        for start in [none, starting, released, held] {
            for mic in [Machine.Mic.idle, .busy, .listening] {
                var machine = start
                XCTAssertEqual(machine.handle(.startReturned(99, mic)), [], "\(start.state) heard another hold's start")
                XCTAssertEqual(machine, start)
            }
        }

        _ = AidenMachineTrace.take(from: Machine.self)
        let refused: [(Machine, Machine.Event)] = [
            (none, .holdBegan(.busy)), (none, .holdBegan(.listening)), (none, .released(.listening)),
            (starting, .holdBegan(.busy)), (released, .released(.busy)), (held, .holdBegan(.listening)),
        ]
        for (start, event) in refused {
            var machine = start
            XCTAssertEqual(machine.handle(event), [], "\(start.state) + \(event)")
            XCTAssertEqual(machine, start)
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Machine.self).map { "\($0.state) \($0.event)" }, [
            "none holdBegan", "none holdBegan", "none released",
            "starting holdBegan", "starting released", "held holdBegan",
        ])
    }

    // MARK: Levels

    func testLevelsRunFromSilenceToFullScale() {
        XCTAssertEqual(ComposerVoiceLevel.normalized(rms: 1), 1)
        XCTAssertEqual(ComposerVoiceLevel.normalized(rms: 0), 0)
        XCTAssertEqual(ComposerVoiceLevel.normalized(rms: 0.01), 0.2, accuracy: 0.0001, "-40 dB")
        XCTAssertEqual(ComposerVoiceLevel.normalized(rms: 0.001), 0, "Below -50 dB reads as silence")
        XCTAssertEqual(ComposerVoiceLevel.normalized(rms: .nan), 0)
        XCTAssertLessThan(ComposerVoiceLevel.normalized(rms: 0.05), ComposerVoiceLevel.normalized(rms: 0.2))
    }

    func testABuffersLevelIsItsLoudness() throws {
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 16_000, channels: 1))
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 160))
        buffer.frameLength = 160
        let samples = try XCTUnwrap(buffer.floatChannelData?[0])
        for index in 0..<160 { samples[index] = index.isMultiple(of: 2) ? 1 : -1 }

        XCTAssertEqual(ComposerVoiceLevel.level(of: buffer), 1, accuracy: 0.0001)

        for index in 0..<160 { samples[index] = 0 }
        XCTAssertEqual(ComposerVoiceLevel.level(of: buffer), 0)

        samples[0] = .infinity
        XCTAssertEqual(ComposerVoiceLevel.level(of: buffer), 0, "A broken sample doesn't peg the meter")
    }

    func testTheMeterKeepsOnlyTheNewestLevels() {
        var levels: [Float] = []
        for step in 0..<20 { levels = ComposerVoiceLevelHistory.appending(Float(step), to: levels) }

        XCTAssertEqual(levels.count, ComposerVoiceLevelHistory.capacity)
        XCTAssertEqual(levels.first, Float(20 - ComposerVoiceLevelHistory.capacity))
        XCTAssertEqual(levels.last, 19)
    }
}

/// The microphone as hold-to-talk sees it: starting can take a moment (asking
/// for the mic), what it hears goes into the draft, and stopping keeps it.
@MainActor
@Observable
private final class HoldToTalkFakeVoice: AidenComposerVoiceCapture {
    private(set) var isListening = false
    private(set) var isStarting = false
    var isBusy: Bool { isListening || isStarting }
    var errorMessage: String?
    var audioLevels: [Float] = []
    var holdsStart = false
    /// The microphone was refused or couldn't start.
    var failsStart = false
    private(set) var starts = 0
    private(set) var discards = 0
    @ObservationIgnored private var session = 0
    @ObservationIgnored private var draftAtStart = ""
    @ObservationIgnored private var updateDraft: ((String) -> Void)?
    @ObservationIgnored private var startGate: CheckedContinuation<Void, Never>?

    func toggle(
        currentDraft: String,
        updateDraft: @escaping (String) -> Void,
        macTranscriber: @escaping (Data) async throws -> String
    ) async {
        if isListening {
            isListening = false
            audioLevels = []
            return
        }
        guard !isStarting else { return }
        starts += 1
        draftAtStart = currentDraft
        self.updateDraft = updateDraft
        isStarting = true
        session += 1
        let mine = session
        if holdsStart { await withCheckedContinuation { startGate = $0 } }
        // As the real microphone: a start that was cancelled never records.
        guard mine == session else { return }
        isStarting = false
        isListening = !failsStart
    }

    func cancelDiscardingRecording() {
        if isListening { discards += 1 }
        session += 1
        isStarting = false
        isListening = false
        audioLevels = []
    }

    func hear(_ words: String) { updateDraft?(draftAtStart + words) }

    /// The recording ends on its own, the way a phone call or the length
    /// limit ends one, keeping what was heard.
    func interrupt() {
        isListening = false
        audioLevels = []
    }

    func finishStarting() {
        startGate?.resume()
        startGate = nil
    }
}
#endif
