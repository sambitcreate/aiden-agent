import AVFoundation
import Observation

extension Notification.Name {
    static let aidenStopDictationForReadAloud = Notification.Name("AidenStopDictationForReadAloud")
}

/// Which message is being read aloud, if any. What the Mac has prepared so far
/// and the segment playing belong to the one task that reads it.
struct AidenReadAloudMachine: Equatable, Sendable {
    /// Never reused, so what an older reading had in flight names no later one.
    typealias ReadingID = Int

    enum State: Equatable, Sendable {
        case silent
        case reading(ReadingID, messageID: String)
    }

    enum Event: Equatable, Sendable {
        case start(messageID: String)
        case stop
        /// A call, or the headphones came out.
        case interrupted(ReadingID)
        case finished(ReadingID)
        /// `message` is nil when the chat it belongs to is no longer shown.
        case failed(ReadingID, message: String?)

        var reading: ReadingID? {
            switch self {
            case .start, .stop: nil
            case .interrupted(let id), .finished(let id), .failed(let id, _): id
            }
        }
    }

    enum Effect: Equatable, Sendable {
        /// Lets go of the sound, the audio session and the Mac's job.
        case release
        case read(ReadingID)
        case showError(String?)
    }

    private(set) var state: State = .silent
    private var lastReadingID: ReadingID = 0

    var reading: ReadingID? {
        if case .reading(let id, _) = state { return id }
        return nil
    }

    var messageID: String? {
        if case .reading(_, let messageID) = state { return messageID }
        return nil
    }

    mutating func handle(_ event: Event) -> [Effect] {
        if let id = event.reading, id != reading { return [] }
        switch (event, state) {
        case (.start(let messageID), .silent):
            return read(messageID)
        case (.start(let messageID), .reading):
            return end() + read(messageID)
        case (.stop, .silent):
            return []
        case (.stop, .reading), (.interrupted, .reading), (.finished, .reading):
            return end()
        case (.failed(_, let message), .reading):
            return (message.map { [.showError($0)] } ?? []) + end()
        case (.interrupted, .silent), (.finished, .silent), (.failed, .silent):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []
        }
    }

    private mutating func read(_ messageID: String) -> [Effect] {
        lastReadingID += 1
        state = .reading(lastReadingID, messageID: messageID)
        return [.showError(nil), .read(lastReadingID)]
    }

    private mutating func end() -> [Effect] {
        state = .silent
        return [.release]
    }
}

/// One segment's audio as it plays.
@MainActor
protocol AidenReadAloudSound: AnyObject {
    var isPlaying: Bool { get }
    func play() -> Bool
    func stop()
}

extension AVAudioPlayer: AidenReadAloudSound {}

@MainActor @Observable
final class AidenReadAloudPlayback {
    private(set) var activeMessageID: String?
    var errorMessage: String?
    @ObservationIgnored private var machine = AidenReadAloudMachine()
    @ObservationIgnored private var task = AidenTaskSlot<AidenReadAloudMachine.ReadingID>()
    @ObservationIgnored private var player: (any AidenReadAloudSound)?
    @ObservationIgnored private var cancelRemote: (() -> Void)?
    @ObservationIgnored private var observers: [NSObjectProtocol] = []
    @ObservationIgnored private let makeSound: @MainActor (Data) throws -> any AidenReadAloudSound

    init(makeSound: @escaping @MainActor (Data) throws -> any AidenReadAloudSound = { try AVAudioPlayer(data: $0) }) {
        self.makeSound = makeSound
    }

    func stop() { send(.stop) }

    func start(client: AidenRemoteClient, chatID: String, messageID: String, current: @escaping @MainActor () -> Bool) {
        send(.start(messageID: messageID)) { [weak self] reading in
            self?.read(reading, client: client, chatID: chatID, messageID: messageID, current: current)
        }
    }

    /// `read` starts the reading a `start` leads to.
    private func send(
        _ event: AidenReadAloudMachine.Event,
        read: (AidenReadAloudMachine.ReadingID) -> Void = { _ in }
    ) {
        let effects = machine.handle(event)
        if activeMessageID != machine.messageID { activeMessageID = machine.messageID }
        for effect in effects {
            switch effect {
            case .release: release()
            case .read(let reading): read(reading)
            case .showError(let message): if errorMessage != message { errorMessage = message }
            }
        }
    }

    private func release() {
        task.cancel()
        player?.stop(); player = nil
        cancelRemote?(); cancelRemote = nil
        for token in observers { NotificationCenter.default.removeObserver(token) }
        observers.removeAll()
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }

    private func read(
        _ reading: AidenReadAloudMachine.ReadingID,
        client: AidenRemoteClient,
        chatID: String,
        messageID: String,
        current: @escaping @MainActor () -> Bool
    ) {
        let requestID = UUID().uuidString
        cancelRemote = { Task { try? await client.stopReadAloud(chatId: chatID, requestId: requestID) } }
        let center = NotificationCenter.default
        observers.append(center.addObserver(forName: AVAudioSession.interruptionNotification, object: nil, queue: .main) { [weak self] _ in
            Task { @MainActor in self?.send(.interrupted(reading)) }
        })
        observers.append(center.addObserver(forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main) { [weak self] note in
            if (note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt) == AVAudioSession.RouteChangeReason.oldDeviceUnavailable.rawValue {
                Task { @MainActor in self?.send(.interrupted(reading)) }
            }
        })
        task.start(reading) { [weak self] in
            guard let self else { return }
            @MainActor func check() throws {
                guard !Task.isCancelled, self.machine.reading == reading, current() else { throw CancellationError() }
            }
            do {
                try check()
                let status = try await client.readAloudStatus(chatId: chatID)
                try check()
                guard status.enabled, status.ready else {
                    self.send(.failed(reading, message: AidenReadAloudStatus.setupGuidance)); return
                }
                guard let source = status.source, source.chatId == chatID, source.messageId == messageID else { throw AidenReadAloudFailure.unavailable }
                var job = try await client.startReadAloud(chatId: chatID, request: .init(requestId: requestID, source: source, settingsRevision: status.settingsRevision))
                try check()
                let jobID = job.jobId
                var stalledPolls = 0
                while job.phase != "completed" {
                    guard job.isValid, job.chatId == chatID, job.jobId == jobID, job.phase != "cancelled", stalledPolls < AidenReadAloudJob.maximumStalledPolls else {
                        throw AidenReadAloudFailure.unavailable
                    }
                    if job.phase == "failed" {
                        self.send(.failed(reading, message: job.error?.message ?? "Read Aloud could not generate this response. Check Read Aloud in Aiden Agent on your computer."))
                        return
                    }
                    try await Task.sleep(for: .milliseconds(500)); try check()
                    let update = try await client.readAloudStatus(chatId: chatID)
                    try check()
                    guard update.ready, update.source?.sourceRevision == source.sourceRevision, let next = update.job else { throw AidenReadAloudFailure.unavailable }
                    stalledPolls = AidenReadAloudJob.nextStalledPollCount(previousReady: job.readySegments, currentReady: next.readySegments, stalled: stalledPolls)
                    job = next
                }
                guard job.isValid, job.chatId == chatID, job.jobId == jobID, job.readySegments == job.totalSegments else { throw AidenReadAloudFailure.invalidAudio }
                try AVAudioSession.sharedInstance().setCategory(.playback, mode: .spokenAudio, options: .duckOthers)
                try AVAudioSession.sharedInstance().setActive(true)
                var totalBytes = 0
                for segment in 0..<job.totalSegments {
                    var data = Data(); var expectedTotal: Int?
                    while true {
                        let chunk = try await client.readAloudAudio(chatId: chatID, jobId: jobID, segment: segment, offset: data.count)
                        try check()
                        data.append(try chunk.validatedBytes(offset: data.count, expectedTotal: expectedTotal))
                        expectedTotal = chunk.segmentBytes
                        if chunk.complete { break }
                    }
                    totalBytes += data.count
                    guard totalBytes <= 32 * 1_024 * 1_024 else { throw AidenReadAloudFailure.invalidAudio }
                    let audio = try self.makeSound(data)
                    self.player = audio
                    guard audio.play() else { throw AidenReadAloudFailure.invalidAudio }
                    var ticks = 0
                    while audio.isPlaying {
                        try await Task.sleep(for: .milliseconds(200)); try check()
                        ticks += 1
                        if ticks % 10 == 0 {
                            let update = try await client.readAloudStatus(chatId: chatID)
                            try check()
                            guard update.ready, update.source?.sourceRevision == source.sourceRevision, update.job?.jobId == jobID, update.job?.phase == "completed" else { throw AidenReadAloudFailure.unavailable }
                        }
                    }
                    self.player = nil
                }
                self.send(.finished(reading))
            } catch is CancellationError {
                // Navigation, backgrounding and replacement never retry synthesis.
                self.send(.finished(reading))
            } catch {
                self.send(.failed(reading, message: current() ? error.localizedDescription : nil))
            }
        }
    }
}
