import Foundation
import Observation

/// The Remote routes a Live call uses (contract revision 72). The computer
/// holds the call with its own Google credential; this phone only streams
/// microphone audio up and plays the replies it relays back.
protocol AidenLiveVoiceTransport: Sendable {
    func liveVoiceStatus() async throws -> AidenLiveVoiceStatus
    func startLiveVoice() async throws -> AidenLiveVoiceSession
    func sendLiveVoiceAudio(sessionId: String, pcm16: Data) async throws
    func sendLiveVoiceFrame(sessionId: String, jpeg: Data) async throws
    func endLiveVoice(sessionId: String) async throws
    func liveVoiceEvents(sessionId: String) -> AsyncThrowingStream<AidenLiveVoiceEvent, Error>
}

/// What the phone's audio side reports while a call is open.
enum AidenLiveVoiceAudioSignal: Equatable, Sendable {
    /// 16 kHz mono 16-bit microphone audio and its level, 0...1.
    case input(Data, level: Float)
    /// A phone call, Siri or another app took the audio session, or gave it back.
    case interruption(began: Bool)
    /// The microphone stopped and can't restart.
    case failed
}

enum AidenLiveVoiceAudioError: Error, Equatable {
    case microphoneDenied
    case unavailable
}

/// The microphone and speaker a call uses. The real one is
/// `AidenLiveVoiceAudioEngine`; demo mode and tests pass their own.
@MainActor
protocol AidenLiveVoiceAudioIO: AnyObject {
    /// Opens the microphone. Throws `microphoneDenied` when the person said no.
    func start() async throws -> AsyncStream<AidenLiveVoiceAudioSignal>
    /// Queues 24 kHz mono 16-bit audio to play.
    func play(_ pcm16: Data)
    /// Drops what's queued to play, as when the person talks over a reply.
    func flushPlayback()
    func stop()
}

/// Where one Live call is, from the tap to the sentence that says why it ended.
/// Mute, the system's pause, captions, levels and the audio waiting to go are
/// the model's: each can be true of any part of a call.
struct AidenLiveVoiceCallMachine: Equatable, Sendable {
    /// Never reused, so what an ended call still had in flight names no later one.
    typealias CallID = Int

    enum Turn: Equatable, Sendable { case listening, speaking }

    enum State: Equatable, Sendable {
        case idle
        case openingMicrophone(CallID)
        case startingSession(CallID)
        /// The computer hasn't said it's ready. It can already have replied, which shows.
        case awaitingReady(CallID, AidenLiveVoiceSession, Turn?)
        /// At most one post is out at a time.
        case live(CallID, AidenLiveVoiceSession, Turn, isPosting: Bool)
        /// Nil when the person hung up; otherwise why the call stopped.
        case ended(message: String?)
    }

    enum Event: Equatable, Sendable {
        case start
        case microphoneOpened(CallID)
        case microphoneRefused(CallID, message: String)
        case sessionStarted(CallID, AidenLiveVoiceSession)
        case sessionRefused(CallID, message: String)
        /// `waiting` is the microphone audio not yet sent, in bytes.
        case ready(CallID, waiting: Int)
        case replied(CallID)
        case interrupted(CallID)
        case turnCompleted(CallID)
        case hostEnded(CallID, message: String)
        case streamLost(CallID)
        case heard(CallID, waiting: Int)
        case microphoneFailed(CallID)
        case posted(CallID, waiting: Int)
        /// The computer no longer knows the session.
        case postGone(CallID)
        case hungUp
        case leftForeground

        /// The call the event belongs to. Nil for what the person or the app did.
        var call: CallID? {
            switch self {
            case .start, .hungUp, .leftForeground: nil
            case .microphoneOpened(let id), .microphoneRefused(let id, _), .sessionStarted(let id, _),
                 .sessionRefused(let id, _), .ready(let id, _), .replied(let id), .interrupted(let id),
                 .turnCompleted(let id), .hostEnded(let id, _), .streamLost(let id), .heard(let id, _),
                 .microphoneFailed(let id), .posted(let id, _), .postGone(let id): id
            }
        }
    }

    enum Effect: Equatable, Sendable {
        case openCall(CallID)
        case post(CallID, sessionId: String, bytes: Int)
        case flushPlayback
        /// Cancels what the call was doing and lets the microphone and its audio go.
        case closeCall
        case stopAudio
        case hangUp(sessionId: String)
    }

    /// Chunks gathered before a post, so a call doesn't post every 40 ms.
    static let chunksPerPost = 4

    private(set) var state: State = .idle
    private var lastCallID: CallID = 0

    /// The call under way.
    var call: CallID? {
        switch state {
        case .idle, .ended: nil
        case .openingMicrophone(let id), .startingSession(let id), .awaitingReady(let id, _, _), .live(let id, _, _, _): id
        }
    }

    var session: AidenLiveVoiceSession? {
        switch state {
        case .idle, .openingMicrophone, .startingSession, .ended: nil
        case .awaitingReady(_, let session, _), .live(_, let session, _, _): session
        }
    }

    var isReady: Bool {
        if case .live = state { return true }
        return false
    }

    mutating func handle(_ event: Event) -> [Effect] {
        if let id = event.call, id != call { return stale(event) }
        switch (event, state) {
        case (.start, .idle), (.start, .ended):
            lastCallID += 1
            state = .openingMicrophone(lastCallID)
            return [.openCall(lastCallID)]

        case (.microphoneOpened(let id), .openingMicrophone):
            state = .startingSession(id)
            return []
        case (.microphoneRefused(_, let message), .openingMicrophone),
             (.sessionRefused(_, let message), .startingSession):
            return end(message, hangsUp: false)
        case (.sessionStarted(let id, let session), .startingSession):
            state = .awaitingReady(id, session, nil)
            return []

        case (.ready(let id, let waiting), .awaitingReady(_, let session, _)):
            state = .live(id, session, .listening, isPosting: false)
            return postIfDue(waiting)
        case (.ready(_, let waiting), .live):
            turn(to: .listening)
            return postIfDue(waiting)

        case (.replied, .awaitingReady), (.replied, .live):
            turn(to: .speaking)
            return []
        case (.turnCompleted, .awaitingReady), (.turnCompleted, .live):
            turn(to: .listening)
            return []
        case (.interrupted, .awaitingReady), (.interrupted, .live):
            turn(to: .listening)
            return [.flushPlayback]

        case (.heard, .awaitingReady):
            return []
        case (.heard(_, let waiting), .live):
            return postIfDue(waiting)
        case (.posted(let id, let waiting), .live(_, let session, let turn, isPosting: true)):
            state = .live(id, session, turn, isPosting: false)
            return postIfDue(waiting)
        case (.postGone, .live(_, _, _, isPosting: true)):
            return end(String(localized: "The connection to your computer was lost."), hangsUp: false)

        case (.hostEnded(_, let message), .awaitingReady), (.hostEnded(_, let message), .live):
            return end(message, hangsUp: false)
        case (.streamLost, .awaitingReady), (.streamLost, .live):
            return end(String(localized: "The connection to your computer was lost."), hangsUp: true)
        case (.microphoneFailed, .awaitingReady), (.microphoneFailed, .live):
            return end(String(localized: "The microphone stopped."), hangsUp: true)
        case (.hungUp, .openingMicrophone), (.hungUp, .startingSession), (.hungUp, .awaitingReady), (.hungUp, .live):
            return end(nil, hangsUp: true)
        case (.leftForeground, .openingMicrophone), (.leftForeground, .startingSession),
             (.leftForeground, .awaitingReady), (.leftForeground, .live):
            return end(String(localized: "The call ended when Aiden left the screen."), hangsUp: true)
        case (.hungUp, .idle), (.hungUp, .ended), (.leftForeground, .idle), (.leftForeground, .ended):
            // The screen says both as it closes, whether or not a call is left.
            return []

        case (.start, _), (.microphoneOpened, _), (.microphoneRefused, _), (.sessionStarted, _), (.sessionRefused, _),
             (.ready, _), (.replied, _), (.interrupted, _), (.turnCompleted, _), (.hostEnded, _), (.streamLost, _),
             (.heard, _), (.microphoneFailed, _), (.posted, _), (.postGone, _):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    /// What an earlier call left behind is put away: a microphone that opened
    /// after it ended, and the session the computer made for it.
    private func stale(_ event: Event) -> [Effect] {
        switch event {
        case .microphoneOpened:
            return call == nil ? [.stopAudio] : []
        case .sessionStarted(_, let session):
            return [.hangUp(sessionId: session.sessionId)]
        case .start, .microphoneRefused, .sessionRefused, .ready, .replied, .interrupted, .turnCompleted, .hostEnded,
             .streamLost, .heard, .microphoneFailed, .posted, .postGone, .hungUp, .leftForeground:
            return []
        }
    }

    private mutating func turn(to turn: Turn) {
        switch state {
        case .awaitingReady(let id, let session, _): state = .awaitingReady(id, session, turn)
        case .live(let id, let session, _, let isPosting): state = .live(id, session, turn, isPosting: isPosting)
        case .idle, .openingMicrophone, .startingSession, .ended: break
        }
    }

    /// Posts whole chunks, never more than the session allows in one.
    private mutating func postIfDue(_ waiting: Int) -> [Effect] {
        guard case .live(let id, let session, let turn, isPosting: false) = state else { return [] }
        let chunk = session.chunkBytes
        guard chunk > 0, waiting >= min(chunk * Self.chunksPerPost, session.maxBytesPerPost) else { return [] }
        state = .live(id, session, turn, isPosting: true)
        return [.post(id, sessionId: session.sessionId, bytes: min(waiting / chunk * chunk, session.maxBytesPerPost))]
    }

    /// The one way out of a call.
    private mutating func end(_ message: String?, hangsUp: Bool) -> [Effect] {
        let sessionId = session?.sessionId
        state = .ended(message: message)
        return [.closeCall] + (hangsUp ? sessionId.map { [.hangUp(sessionId: $0)] } ?? [] : [])
    }
}

/// One Live call from tap to hang-up. Every async result carries the call it
/// belongs to, so a reply that lands after the call ended or restarted is
/// dropped rather than shown.
@MainActor
@Observable
final class AidenLiveVoiceCallModel {
    enum Phase: Equatable {
        case idle
        case connecting
        case listening
        case speaking
        /// Nil when the person hung up; otherwise why the call stopped.
        case ended(message: String?)

        var isLive: Bool {
            switch self {
            case .connecting, .listening, .speaking: true
            case .idle, .ended: false
            }
        }
    }

    struct Caption: Equatable, Identifiable {
        let id: Int
        var role: AidenLiveVoiceCaptionRole
        var text: String
        var isFinal: Bool
    }

    /// Captions on screen: the last few lines.
    static let captionLimit = 4
    /// Levels kept for the meter.
    static let levelHistory = 12
    /// At most this much unsent microphone audio is kept (2 s); the oldest goes first.
    static let pendingLimit = 64_000
    /// Before the computer is ready, only the last 200 ms is kept, so a call
    /// opens on what the person is saying now rather than on stale audio.
    static let preReadyLimit = 6_400
    /// How often a held call (muted, or paused by the system) checks that
    /// something reached the computer. The computer ends a call that sends
    /// nothing for a minute, so a hold sends silence well inside that.
    nonisolated static let defaultKeepAliveInterval: Duration = .seconds(15)

    private static let inputBytesPerSecond = Double(AidenLiveVoiceWire.inputSampleRate * 2)

    let machineName: String
    private(set) var phase: Phase = .idle
    private(set) var captions: [Caption] = []
    /// How loud the voice being heard is, oldest first: the person's, or
    /// Aiden's while a reply plays.
    private(set) var levels: [Float] = []
    private(set) var isMuted = false
    /// Another call or Siri has the audio session; the call holds until it's back.
    private(set) var isPausedBySystem = false
    /// The computer accepts camera stills on this call.
    private(set) var offersCamera = false
    /// One open camera sheet, so a late still from an earlier sheet or an
    /// earlier call cannot dismiss a newer sheet or send into a newer call.
    struct CameraPresentation: Identifiable, Equatable, Sendable {
        let id = UUID()
    }

    /// The camera is up, for one still.
    private(set) var cameraPresentation: CameraPresentation?
    var isCameraOpen: Bool { cameraPresentation != nil }

    @ObservationIgnored private let transport: any AidenLiveVoiceTransport
    @ObservationIgnored private let audio: any AidenLiveVoiceAudioIO
    @ObservationIgnored private var machine = AidenLiveVoiceCallMachine()
    @ObservationIgnored private var pending = Data()
    @ObservationIgnored private var replyLevels = AidenLiveVoiceReplyLevels()
    /// The computer has sent all of its reply; some of it may still be to play.
    @ObservationIgnored private var hasWholeReply = false
    @ObservationIgnored private var conversation = AidenTaskSlot<AidenLiveVoiceCallMachine.CallID>()
    @ObservationIgnored private var listening = AidenTaskSlot<AidenLiveVoiceCallMachine.CallID>()
    @ObservationIgnored private var keepingAlive = AidenTaskSlot<AidenLiveVoiceCallMachine.CallID>()
    @ObservationIgnored private var posting = AidenTaskSlot<AidenLiveVoiceCallMachine.CallID>()
    @ObservationIgnored private var stills: [Task<Void, Never>] = []
    @ObservationIgnored private let keepAliveInterval: Duration
    /// Audio was queued since the last keep-alive check.
    @ObservationIgnored private var queuedSinceCheck = false
    /// The best-effort hang-up sent to the computer, kept so a test can wait on it.
    @ObservationIgnored private(set) var hangUp: Task<Void, Never>?

    init(
        machineName: String,
        transport: any AidenLiveVoiceTransport,
        audio: any AidenLiveVoiceAudioIO,
        keepAliveInterval: Duration = AidenLiveVoiceCallModel.defaultKeepAliveInterval
    ) {
        self.machineName = machineName
        self.transport = transport
        self.audio = audio
        self.keepAliveInterval = keepAliveInterval
    }

    /// Starts a call. Only a tap reaches here; nothing starts one in the background.
    /// False when a call is already under way.
    @discardableResult
    func start() -> Bool {
        let before = machine.state
        send(.start)
        return machine.state != before
    }

    /// The person hung up.
    func end() { send(.hungUp) }

    /// The app left the screen: a call doesn't run in the background.
    func endForBackground() { send(.leftForeground) }

    func toggleMute() {
        guard phase.isLive else { return }
        isMuted.toggle()
    }

    func openCamera() {
        guard offersCamera, machine.session != nil, cameraPresentation == nil else { return }
        cameraPresentation = CameraPresentation()
    }

    /// Puts the camera away and sends the still it took. Nil when the person
    /// took none. A still that comes after the camera went, or from an earlier
    /// camera presentation, is dropped.
    func closeCamera(with jpeg: Data? = nil, for presentation: CameraPresentation? = nil) {
        guard let current = cameraPresentation else { return }
        if let presentation, presentation != current { return }
        cameraPresentation = nil
        if let jpeg { sendFrame(jpeg) }
    }

    private func sendFrame(_ jpeg: Data) {
        guard let session = machine.session, !jpeg.isEmpty, jpeg.count <= AidenLiveVoiceWire.maxFrameBytes else { return }
        let transport = transport
        let sessionId = session.sessionId
        stills.append(Task {
            // A still that doesn't arrive is only missed; the call carries on.
            try? await transport.sendLiveVoiceFrame(sessionId: sessionId, jpeg: jpeg)
        })
    }

    private func send(_ event: AidenLiveVoiceCallMachine.Event) {
        let effects = machine.handle(event)
        for effect in effects { perform(effect) }
        let shown = Self.phase(of: machine.state)
        if phase != shown { phase = shown }
    }

    private func perform(_ effect: AidenLiveVoiceCallMachine.Effect) {
        switch effect {
        case .openCall(let id):
            captions = []
            levels = []
            isMuted = false
            isPausedBySystem = false
            offersCamera = false
            conversation.start(id) { [weak self] in await self?.converse(id) }
        case let .post(id, sessionId, bytes):
            post(bytes, to: sessionId, id)
        case .flushPlayback:
            flushPlayback()
        case .closeCall:
            conversation.cancel()
            listening.cancel()
            keepingAlive.cancel()
            posting.cancel()
            stills.forEach { $0.cancel() }
            stills = []
            audio.stop()
            pending = Data()
            queuedSinceCheck = false
            levels = []
            replyLevels.clear()
            hasWholeReply = false
            isPausedBySystem = false
            cameraPresentation = nil
        case .stopAudio:
            audio.stop()
        case .hangUp(let sessionId):
            let transport = transport
            hangUp = Task { try? await transport.endLiveVoice(sessionId: sessionId) }
        }
    }

    private static func phase(of state: AidenLiveVoiceCallMachine.State) -> Phase {
        switch state {
        case .idle: .idle
        case .openingMicrophone, .startingSession, .awaitingReady(_, _, nil): .connecting
        case .awaitingReady(_, _, .listening?), .live(_, _, .listening, _): .listening
        case .awaitingReady(_, _, .speaking?), .live(_, _, .speaking, _): .speaking
        case .ended(let message): .ended(message: message)
        }
    }

    private func converse(_ id: AidenLiveVoiceCallMachine.CallID) async {
        let signals: AsyncStream<AidenLiveVoiceAudioSignal>
        do {
            signals = try await audio.start()
        } catch {
            send(.microphoneRefused(id, message: Self.message(forAudioError: error)))
            return
        }
        send(.microphoneOpened(id))
        guard machine.call == id else { return }
        let session: AidenLiveVoiceSession
        do {
            session = try await transport.startLiveVoice()
        } catch {
            send(.sessionRefused(id, message: Self.message(forStartError: error)))
            return
        }
        send(.sessionStarted(id, session))
        guard machine.call == id else { return }
        offersCamera = session.camera
        listening.start(id) { [weak self] in await self?.listen(signals, id) }
        keepingAlive.start(id) { [weak self, keepAliveInterval] in
            while !Task.isCancelled {
                try? await Task.sleep(for: keepAliveInterval)
                guard let self, self.machine.call == id, !Task.isCancelled else { return }
                self.keepAlive(id)
            }
        }
        await readEvents(session, id)
    }

    private func readEvents(_ session: AidenLiveVoiceSession, _ id: AidenLiveVoiceCallMachine.CallID) async {
        do {
            for try await event in transport.liveVoiceEvents(sessionId: session.sessionId) {
                guard machine.call == id else { return }
                handle(event, id)
                guard machine.call == id else { return }
            }
        } catch {
            // A dropped stream ends the call as one that closed does.
        }
        guard !Task.isCancelled else { return }
        send(.streamLost(id))
    }

    private func handle(_ event: AidenLiveVoiceEvent, _ id: AidenLiveVoiceCallMachine.CallID) {
        switch event {
        case .ready:
            send(.ready(id, waiting: pending.count))
        case .audio(let pcm):
            audio.play(pcm)
            // What comes while the system has the audio is never played.
            if !isPausedBySystem { replyLevels.append(pcm) }
            hasWholeReply = false
            send(.replied(id))
        case let .caption(line, role, text, isFinal):
            upsertCaption(Caption(id: line, role: role, text: text, isFinal: isFinal))
        case .interrupted:
            hasWholeReply = false
            send(.interrupted(id))
        case .turnComplete:
            hasWholeReply = true
            completeTurnOnceHeard(id)
        case let .ended(reason, message):
            send(.hostEnded(id, message: message ?? Self.message(for: reason)))
        }
    }

    private func listen(_ signals: AsyncStream<AidenLiveVoiceAudioSignal>, _ id: AidenLiveVoiceCallMachine.CallID) async {
        for await signal in signals {
            guard machine.call == id else { return }
            switch signal {
            case let .input(pcm, level):
                // Held audio goes as silence: the words stay on the phone,
                // and the computer still hears that the call is there.
                let isHeld = isMuted || isPausedBySystem
                // The microphone hears in real time, so what it hands over is
                // also how far the reply has played.
                let reply = replyLevels.advance(by: Double(pcm.count) / Self.inputBytesPerSecond)
                record(phase == .speaking ? reply : max(reply, isHeld ? 0 : level))
                completeTurnOnceHeard(id)
                enqueue(isHeld ? Data(count: pcm.count) : pcm, id)
            case .interruption(let began):
                isPausedBySystem = began
                if began {
                    flushPlayback()
                    // The microphone stops too, and with it every new level.
                    levels = []
                    completeTurnOnceHeard(id)
                }
            case .failed:
                send(.microphoneFailed(id))
                return
            }
        }
    }

    /// A reply arrives faster than it's spoken, so its turn lasts until the end
    /// of it has played.
    private func completeTurnOnceHeard(_ id: AidenLiveVoiceCallMachine.CallID) {
        guard hasWholeReply, replyLevels.isEmpty else { return }
        hasWholeReply = false
        send(.turnCompleted(id))
    }

    /// A held call whose microphone has gone quiet (iOS stops it while a
    /// phone call or Siri has the audio) sends one post of silence, so the
    /// computer doesn't end it as idle.
    private func keepAlive(_ id: AidenLiveVoiceCallMachine.CallID) {
        defer { queuedSinceCheck = false }
        guard isMuted || isPausedBySystem, !queuedSinceCheck, let session = machine.session else { return }
        enqueue(Data(count: session.chunkBytes * AidenLiveVoiceCallMachine.chunksPerPost), id)
    }

    private func enqueue(_ pcm: Data, _ id: AidenLiveVoiceCallMachine.CallID) {
        queuedSinceCheck = true
        pending.append(pcm)
        let limit = machine.isReady ? Self.pendingLimit : Self.preReadyLimit
        if pending.count > limit {
            // Whole samples only: every size is even, so the cut is too.
            pending = Data(pending.suffix(limit))
        }
        send(.heard(id, waiting: pending.count))
    }

    private func post(_ bytes: Int, to sessionId: String, _ id: AidenLiveVoiceCallMachine.CallID) {
        let body = Data(pending.prefix(bytes))
        pending = Data(pending.dropFirst(bytes))
        let transport = transport
        posting.start(id) { [weak self] in
            var gone = false
            do {
                try await transport.sendLiveVoiceAudio(sessionId: sessionId, pcm16: body)
            } catch AidenRemoteClientError.server(let statusCode, _) where statusCode == 410 || statusCode == 404 {
                gone = true
            } catch {
                // A dropped post loses a moment of audio; the call carries on.
            }
            guard let self, self.posting.finish(id) else { return }
            self.send(gone ? .postGone(id) : .posted(id, waiting: self.pending.count))
        }
    }

    private func upsertCaption(_ caption: Caption) {
        if let index = captions.firstIndex(where: { $0.id == caption.id }) {
            captions[index] = caption
        } else {
            captions.append(caption)
            captions.sort { $0.id < $1.id }
            if captions.count > Self.captionLimit {
                captions.removeFirst(captions.count - Self.captionLimit)
            }
        }
    }

    private func flushPlayback() {
        audio.flushPlayback()
        replyLevels.clear()
    }

    private func record(_ level: Float) {
        levels.append(max(0, min(1, level)))
        if levels.count > Self.levelHistory {
            levels.removeFirst(levels.count - Self.levelHistory)
        }
    }

    static func message(for reason: AidenLiveVoiceEndReason) -> String {
        switch reason {
        case .user: String(localized: "The call ended.")
        case .replaced: String(localized: "A newer Live call took over from this one.")
        case .timeLimit: String(localized: "The call reached its time limit.")
        case .idle: String(localized: "The call ended after a quiet stretch.")
        case .revoked: String(localized: "This phone can no longer make Live calls to your computer.")
        case .hostStopped: String(localized: "Your computer ended the call.")
        case .failed: String(localized: "The Live call stopped unexpectedly.")
        }
    }

    static func message(forAudioError error: Error) -> String {
        if (error as? AidenLiveVoiceAudioError) == .microphoneDenied {
            return String(localized: "Allow microphone access in Settings to talk to Aiden.")
        }
        return String(localized: "The microphone isn't available right now.")
    }

    static func message(forStartError error: Error) -> String {
        if case AidenRemoteClientError.server(_, let body) = error, !body.message.isEmpty {
            return String(body.message.prefix(AidenLiveVoiceWire.maxMessageCharacters))
        }
        return String(localized: "Your computer couldn't start the call.")
    }
}

/// What the call's screen says.
extension AidenLiveVoiceCallModel {
    /// Why the call stopped. Nil while one is up, and when the person hung up.
    var endedReason: String? {
        if case .ended(let message) = phase { message } else { nil }
    }

    /// One line for what the call is doing, or why it stopped.
    var statusLine: String {
        switch phase {
        case .idle, .connecting: connectingLine
        case .listening, .speaking:
            if isPausedBySystem { String(localized: "Paused while another call uses audio") }
            else if isMuted { String(localized: "Muted") }
            else if phase == .speaking { String(localized: "Speaking") }
            else { listeningLine }
        case .ended(let message): message ?? String(localized: "Call ended")
        }
    }

    var connectingLine: String { String(localized: "Connecting to \(machineName)…") }
    var listeningLine: String { String(localized: "Listening on \(machineName)") }

    /// A voice can be heard now: the person's, or Aiden's over a muted microphone.
    var isHearable: Bool {
        switch phase {
        case .listening: !isMuted && !isPausedBySystem
        case .speaking: !isPausedBySystem
        case .idle, .connecting, .ended: false
        }
    }

    /// Camera's place is kept while the computer hasn't said whether it takes
    /// stills, so Mute and End don't slide under a finger when it does.
    var mayOfferCamera: Bool {
        switch phase {
        case .idle, .connecting: true
        case .listening, .speaking, .ended: offersCamera
        }
    }
}
