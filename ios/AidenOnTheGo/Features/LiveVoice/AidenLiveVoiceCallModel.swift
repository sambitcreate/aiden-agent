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
    /// Queues 24 kHz mono 16-bit audio to play and returns its level, 0...1.
    func play(_ pcm16: Data) -> Float
    /// Drops what's queued to play, as when the person talks over a reply.
    func flushPlayback()
    func stop()
}

/// One Live call from tap to hang-up. Every async result checks the call it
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
    /// Chunks gathered before a post, so a call doesn't post every 40 ms.
    static let chunksPerPost = 4
    /// How often a held call (muted, or paused by the system) checks that
    /// something reached the computer. The computer ends a call that sends
    /// nothing for a minute, so a hold sends silence well inside that.
    nonisolated static let defaultKeepAliveInterval: Duration = .seconds(15)

    let machineName: String
    private(set) var phase: Phase = .idle
    private(set) var captions: [Caption] = []
    private(set) var levels: [Float] = []
    private(set) var isMuted = false
    /// Another call or Siri has the audio session; the call holds until it's back.
    private(set) var isPausedBySystem = false
    /// The computer accepts camera stills on this call.
    private(set) var offersCamera = false

    @ObservationIgnored private let transport: any AidenLiveVoiceTransport
    @ObservationIgnored private let audio: any AidenLiveVoiceAudioIO
    @ObservationIgnored private var callID = 0
    @ObservationIgnored private var session: AidenLiveVoiceSession?
    @ObservationIgnored private var isReady = false
    @ObservationIgnored private var pending = Data()
    @ObservationIgnored private var isSending = false
    @ObservationIgnored private var tasks: [Task<Void, Never>] = []
    @ObservationIgnored private var sendTask: Task<Void, Never>?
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

    /// The level the avatar rings follow: the newest one.
    var level: Float { levels.last ?? 0 }

    /// Starts a call. Only a tap reaches here; nothing starts one in the background.
    func start() {
        guard !phase.isLive else { return }
        callID += 1
        let id = callID
        captions = []
        levels = []
        isMuted = false
        isPausedBySystem = false
        offersCamera = false
        phase = .connecting
        tasks = [Task { [weak self] in await self?.open(id) }]
    }

    /// The person hung up.
    func end() {
        guard phase.isLive else { return }
        finish(message: nil, hangUp: true)
    }

    /// The app left the screen: a call doesn't run in the background.
    func endForBackground() {
        guard phase.isLive else { return }
        finish(message: String(localized: "The call ended when Aiden left the screen."), hangUp: true)
    }

    func toggleMute() {
        guard phase.isLive else { return }
        isMuted.toggle()
    }

    /// Sends one camera still to the computer, when the call offers the camera.
    func sendFrame(_ jpeg: Data) {
        guard offersCamera, let session, !jpeg.isEmpty, jpeg.count <= AidenLiveVoiceWire.maxFrameBytes else { return }
        let transport = transport
        let sessionId = session.sessionId
        tasks.append(
            Task {
                // A still that doesn't arrive is only missed; the call carries on.
                try? await transport.sendLiveVoiceFrame(sessionId: sessionId, jpeg: jpeg)
            })
    }

    private func open(_ id: Int) async {
        let signals: AsyncStream<AidenLiveVoiceAudioSignal>
        do {
            signals = try await audio.start()
        } catch {
            guard id == callID else { return }
            finish(message: Self.message(forAudioError: error), hangUp: false)
            return
        }
        guard id == callID else {
            if !phase.isLive { audio.stop() }
            return
        }
        let session: AidenLiveVoiceSession
        do {
            session = try await transport.startLiveVoice()
        } catch {
            guard id == callID else { return }
            finish(message: Self.message(forStartError: error), hangUp: false)
            return
        }
        guard id == callID else {
            // The call ended while the computer was starting it: hang up the one it made.
            let transport = transport
            hangUp = Task { try? await transport.endLiveVoice(sessionId: session.sessionId) }
            return
        }
        self.session = session
        offersCamera = session.camera
        tasks.append(Task { [weak self] in await self?.listen(signals, id) })
        tasks.append(
            Task { [weak self, keepAliveInterval] in
                while !Task.isCancelled {
                    try? await Task.sleep(for: keepAliveInterval)
                    guard let self, id == self.callID, !Task.isCancelled else { return }
                    self.keepAlive()
                }
            })
        await readEvents(session, id)
    }

    private func readEvents(_ session: AidenLiveVoiceSession, _ id: Int) async {
        do {
            for try await event in transport.liveVoiceEvents(sessionId: session.sessionId) {
                guard id == callID else { return }
                handle(event)
                guard id == callID else { return }
            }
        } catch {
            guard id == callID, !Task.isCancelled else { return }
        }
        guard id == callID, !Task.isCancelled else { return }
        finish(message: String(localized: "The connection to your computer was lost."), hangUp: true)
    }

    private func handle(_ event: AidenLiveVoiceEvent) {
        switch event {
        case .ready:
            isReady = true
            phase = .listening
            sendIfReady()
        case .audio(let pcm):
            let level = audio.play(pcm)
            phase = .speaking
            record(level)
        case .caption(let line, let role, let text, let isFinal):
            upsertCaption(Caption(id: line, role: role, text: text, isFinal: isFinal))
        case .interrupted:
            audio.flushPlayback()
            phase = .listening
        case .turnComplete:
            phase = .listening
        case .ended(let reason, let message):
            finish(message: message ?? Self.message(for: reason), hangUp: false)
        }
    }

    private func listen(_ signals: AsyncStream<AidenLiveVoiceAudioSignal>, _ id: Int) async {
        for await signal in signals {
            guard id == callID else { return }
            switch signal {
            case .input(let pcm, let level):
                if isMuted || isPausedBySystem {
                    // Held audio goes as silence: the words stay on the phone,
                    // and the computer still hears that the call is there.
                    if phase != .speaking { record(0) }
                    enqueue(Data(count: pcm.count))
                    continue
                }
                if phase != .speaking { record(level) }
                enqueue(pcm)
            case .interruption(let began):
                isPausedBySystem = began
                if began { audio.flushPlayback() }
            case .failed:
                finish(message: String(localized: "The microphone stopped."), hangUp: true)
                return
            }
        }
    }

    /// A held call whose microphone has gone quiet (iOS stops it while a
    /// phone call or Siri has the audio) sends one post of silence, so the
    /// computer doesn't end it as idle.
    private func keepAlive() {
        defer { queuedSinceCheck = false }
        guard isMuted || isPausedBySystem, !queuedSinceCheck, let session else { return }
        enqueue(Data(count: session.chunkBytes * Self.chunksPerPost))
    }

    private func enqueue(_ pcm: Data) {
        queuedSinceCheck = true
        pending.append(pcm)
        let limit = isReady ? Self.pendingLimit : Self.preReadyLimit
        if pending.count > limit {
            // Whole samples only: every size is even, so the cut is too.
            pending = Data(pending.suffix(limit))
        }
        sendIfReady()
    }

    /// Posts whole chunks, at most one post at a time and never more than the
    /// session allows in one.
    private func sendIfReady() {
        guard isReady, !isSending, let session else { return }
        let chunk = session.chunkBytes
        guard chunk > 0, pending.count >= min(chunk * Self.chunksPerPost, session.maxBytesPerPost) else { return }
        let size = min(pending.count / chunk * chunk, session.maxBytesPerPost)
        let body = Data(pending.prefix(size))
        pending = Data(pending.dropFirst(size))
        isSending = true
        let id = callID
        let transport = transport
        let sessionId = session.sessionId
        sendTask = Task { [weak self] in
            var gone = false
            do {
                try await transport.sendLiveVoiceAudio(sessionId: sessionId, pcm16: body)
            } catch AidenRemoteClientError.server(let statusCode, _) where statusCode == 410 || statusCode == 404 {
                gone = true
            } catch {
                // A dropped post loses a moment of audio; the call carries on.
            }
            guard let self, id == self.callID else { return }
            self.isSending = false
            if gone {
                self.finish(message: String(localized: "The connection to your computer was lost."), hangUp: false)
            } else {
                self.sendIfReady()
            }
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

    private func record(_ level: Float) {
        levels.append(max(0, min(1, level)))
        if levels.count > Self.levelHistory {
            levels.removeFirst(levels.count - Self.levelHistory)
        }
    }

    private func finish(message: String?, hangUp sendsHangUp: Bool) {
        let sessionId = session?.sessionId
        callID += 1
        tasks.forEach { $0.cancel() }
        tasks = []
        sendTask?.cancel()
        sendTask = nil
        audio.stop()
        session = nil
        isReady = false
        isSending = false
        pending = Data()
        queuedSinceCheck = false
        levels = []
        isPausedBySystem = false
        phase = .ended(message: message)
        if sendsHangUp, let sessionId {
            let transport = transport
            hangUp = Task { try? await transport.endLiveVoice(sessionId: sessionId) }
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
