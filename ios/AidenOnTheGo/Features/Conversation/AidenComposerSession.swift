import Foundation
import Observation

/// The microphone side of a composer. `ComposerVoiceInputController` is the real
/// one; tests supply a stand-in, since a test host cannot open the mic.
@MainActor
protocol AidenComposerVoiceCapture: AnyObject {
    var isListening: Bool { get }
    var isBusy: Bool { get }
    var errorMessage: String? { get }
    func toggle(
        currentDraft: String,
        updateDraft: @escaping (String) -> Void,
        macTranscriber: @escaping (Data) async throws -> String
    ) async
    func cancelDiscardingRecording()
    /// The microphone's recent levels, oldest first, each 0...1.
    var audioLevels: [Float] { get }
}

extension AidenComposerVoiceCapture {
    var audioLevels: [Float] { [] }
}

extension ComposerVoiceInputController: AidenComposerVoiceCapture {}

/// The paired machine's side of voice input. `AidenRemoteClient` is the real one.
protocol AidenMacSpeechTransport: Sendable {
    func speechStatus() async throws -> AidenSpeechStatus
    func selectSpeechModel(_ modelId: String) async throws -> AidenSpeechStatus
    func transcribeSpeech(pcm16: Data, modelId: String) async throws -> AidenSpeechTranscription
}

extension AidenRemoteClient: AidenMacSpeechTransport {}

/// Turns a recording into text on the paired machine, with the machine's chosen
/// model or the best one installed. `isWanted` is asked after every wait: words
/// nobody is waiting for any more are dropped, not delivered.
@MainActor
func aidenTranscribeSpeech(
    _ pcm16: Data,
    on speech: any AidenMacSpeechTransport,
    isWanted: () -> Bool
) async throws -> String {
    func ensureWanted() throws {
        guard !Task.isCancelled, isWanted() else { throw CancellationError() }
    }
    let status = try await speech.speechStatus()
    try ensureWanted()
    guard status.engine.ready else {
        throw NSError(
            domain: "AidenVoiceInput",
            code: 1,
            userInfo: [NSLocalizedDescriptionKey: status.engine.error ?? String(localized: "The computer’s speech engine is unavailable.")]
        )
    }
    guard let model = status.models.first(where: { $0.id == status.selectedModelId && $0.installed })
        ?? status.models.first(where: { $0.installed && $0.recommended })
        ?? status.models.first(where: { $0.installed }) else {
        throw NSError(
            domain: "AidenVoiceInput",
            code: 2,
            userInfo: [NSLocalizedDescriptionKey: String(localized: "Download a computer speech model in Settings before using this option.")]
        )
    }
    if status.selectedModelId != model.id { _ = try await speech.selectSpeechModel(model.id) }
    try ensureWanted()
    let result = try await speech.transcribeSpeech(pcm16: pcm16, modelId: model.id)
    try ensureWanted()
    return result.text
}

/// Holds the words that get saved. A chat's model and a Bot's are each one, so
/// its `draft` stays the only copy: restoring, persisting and clearing after
/// Send all happen there.
@MainActor
protocol AidenComposerDraftOwner: AnyObject {
    var draft: String { get set }
    func transcribeMacSpeech(_ pcm16: Data) async throws -> String
}

/// Holds the attachments staged for the next message, and the work preparing more.
@MainActor
protocol AidenComposerAttachmentOwner: AnyObject {
    var pendingAttachments: [AidenAttachmentReference] { get }
    var stagingAttachments: [AidenStagingAttachment] { get }
    var isPreparingAttachments: Bool { get }
    func cancelAttachmentPreparation()
}

extension AidenComposerAttachmentOwner {
    var stagingAttachments: [AidenStagingAttachment] { [] }
}

/// An ask for a composer's keyboard. Each ask has its own `id`, so asking twice
/// in a row still reaches the field.
struct AidenComposerKeyboardRequest: Equatable {
    let id: Int
    let raises: Bool
}

/// Whether a finger is down on the talk button, and whether it is the one the
/// recording belongs to. The recording itself is the microphone's own
/// (`ComposerVoiceInputReducer`).
struct AidenComposerHoldMachine: Equatable, Sendable {
    /// Never reused, so a start that returns late can't speak for a newer hold.
    typealias HoldID = Int

    /// The microphone as an event finds it. `busy` is starting, or finishing a transcript.
    enum Mic: Equatable, Sendable { case idle, busy, listening }

    enum State: Equatable, Sendable {
        case none
        case starting(HoldID, released: Bool)
        /// Its recording began. It may have ended since: only the release ends the hold.
        case held(HoldID)
    }

    enum Event: Equatable, Sendable {
        case holdBegan(Mic)
        case startReturned(HoldID, Mic)
        case released(Mic)
        case tapped
        /// The draft was sent or left, and its recording dropped.
        case left
    }

    enum Effect: Equatable, Sendable {
        case startRecording(HoldID)
        case stopRecording
    }

    private(set) var state: State = .none
    private var lastHoldID: HoldID = 0

    var isDown: Bool {
        switch state {
        case .starting(_, released: false), .held: true
        case .none, .starting(_, released: true): false
        }
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (event, state) {
        case (.holdBegan(.idle), _):
            lastHoldID += 1
            state = .starting(lastHoldID, released: false)
            return [.startRecording(lastHoldID)]
        case (.holdBegan(.busy), .starting(let id, released: true)), (.holdBegan(.listening), .starting(let id, released: true)):
            // The finger is back before the microphone was ready: the same recording goes on.
            state = .starting(id, released: false)
            return []
        case (.holdBegan(.busy), _), (.holdBegan(.listening), _):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.startReturned(let id, let mic), .starting(let current, released: false)) where id == current:
            state = mic == .idle ? .none : .held(id)
            return []
        case (.startReturned(let id, let mic), .starting(let current, released: true)) where id == current:
            state = .none
            return mic == .listening ? [.stopRecording] : []
        case (.startReturned, _):
            // Its hold is over, so a recording running now is another's.
            return []

        case (.released(.listening), .starting(_, released: false)), (.released(.listening), .held):
            state = .none
            return [.stopRecording]
        case (.released, .starting(let id, released: false)):
            state = .starting(id, released: true)
            return []
        case (.released, .held):
            state = .none
            return []
        case (.released, .none), (.released, .starting(_, released: true)):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (.tapped, .starting(let id, _)):
            // The microphone ignores a tap while it starts, and the tap still ends the hold.
            state = .starting(id, released: true)
            return []
        case (.tapped, .none), (.tapped, .held), (.left, _):
            state = .none
            return []
        }
    }
}

/// What the person is doing in a composer, kept apart from the view that shows
/// it. The conversation's detail view owns this, so a question card replacing
/// the composer leaves dictation and attachment preparation running.
///
/// Words and attachments live with their owners when the conversation has them,
/// and in the session when it doesn't. A session never holds a second copy.
@MainActor
@Observable
final class AidenComposerSession {
    var attachmentOwner: (any AidenComposerAttachmentOwner)?
    /// A Bot's screen is there before its model is, so this can arrive late.
    var draftOwner: (any AidenComposerDraftOwner)?
    /// Turns a recording into words on the paired computer when no draft
    /// owner does: Home, whose words aren't a chat's yet, transcribes on the
    /// computer it's aimed at.
    @ObservationIgnored var macTranscriber: ((Data) async throws -> String)?
    @ObservationIgnored private let voice: any AidenComposerVoiceCapture
    private var localText: String
    private let localAttachments: [AidenAttachmentReference]

    init(
        text: String = "",
        attachments: [AidenAttachmentReference] = [],
        draftOwner: (any AidenComposerDraftOwner)? = nil,
        attachmentOwner: (any AidenComposerAttachmentOwner)? = nil,
        voice: (any AidenComposerVoiceCapture)? = nil
    ) {
        localText = text
        localAttachments = attachments
        self.draftOwner = draftOwner
        self.attachmentOwner = attachmentOwner
        self.voice = voice ?? ComposerVoiceInputController()
    }

    var text: String {
        get { draftOwner?.draft ?? localText }
        set {
            if let draftOwner {
                draftOwner.draft = newValue
            } else {
                localText = newValue
            }
        }
    }

    var attachments: [AidenAttachmentReference] {
        attachmentOwner?.pendingAttachments ?? localAttachments
    }

    var stagingAttachments: [AidenStagingAttachment] {
        attachmentOwner?.stagingAttachments ?? []
    }

    /// The latest ask to raise or put away this composer's keyboard. The
    /// composer's own field carries it out (`AidenComposerFieldReach`), so an
    /// ask from a chat that isn't showing touches only that chat's field, never
    /// a keyboard somewhere else.
    private(set) var keyboardRequest: AidenComposerKeyboardRequest?

    func raiseKeyboard() { askForKeyboard(raised: true) }

    func putAwayKeyboard() { askForKeyboard(raised: false) }

    private func askForKeyboard(raised: Bool) {
        keyboardRequest = AidenComposerKeyboardRequest(id: (keyboardRequest?.id ?? 0) + 1, raises: raised)
    }

    /// Words or attachments: either is a message.
    var hasContent: Bool {
        !attachments.isEmpty || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// True while leaving would lose attachments: only the words are saved with a chat.
    var holdsAttachments: Bool { !attachments.isEmpty || !stagingAttachments.isEmpty || isPreparingAttachments }

    var isRecording: Bool { voice.isListening }
    /// Also true while asking for the mic and while finishing a transcript.
    var isVoiceBusy: Bool { voice.isBusy }
    var voiceErrorMessage: String? { voice.errorMessage }
    var audioLevels: [Float] { voice.audioLevels }
    /// The talk button is held down and its recording is still running. A
    /// recording that ended by itself (an interruption, the length limit) ends
    /// the hold with it, so nothing waits on a release that may never come.
    var isHoldingToTalk: Bool { holdIsDown && voice.isBusy }
    private var holdIsDown = false
    @ObservationIgnored private var hold = AidenComposerHoldMachine()
    var isPreparingAttachments: Bool { attachmentOwner?.isPreparingAttachments ?? false }

    /// The mic control: starts dictating into `text`, or ends the recording and
    /// keeps what was said. A tap is never a hold's release, so a hold left
    /// over from before doesn't later end this recording.
    func toggleVoice() async {
        await send(.tapped)
        await toggleRecording()
    }

    private func toggleRecording() async {
        let transcribe: ((Data) async throws -> String)? = draftOwner?.transcribeMacSpeech ?? macTranscriber
        await voice.toggle(
            currentDraft: text,
            updateDraft: { [weak self] in self?.text = $0 },
            macTranscriber: { pcm16 in
                guard let transcribe else { throw AidenComposerSession.noComputerToTranscribe }
                return try await transcribe(pcm16)
            }
        )
    }

    /// Hold-to-talk: dictates into `text` while the button is held. Letting go
    /// before the microphone is ready still ends the recording once it is.
    /// Holding again before that takes the same recording back up.
    /// A hold whose release never arrived (an interruption ended the
    /// recording first) doesn't block the next one: only a busy mic does.
    func beginHoldToTalk() async { await send(.holdBegan(mic)) }

    /// Letting go: ends the recording and keeps the words in the field.
    func endHoldToTalk() async { await send(.released(mic)) }

    private var mic: AidenComposerHoldMachine.Mic {
        voice.isListening ? .listening : voice.isBusy ? .busy : .idle
    }

    private func send(_ event: AidenComposerHoldMachine.Event) async {
        for effect in handle(event) {
            switch effect {
            case .startRecording(let id):
                await toggleRecording()
                await send(.startReturned(id, mic))
            case .stopRecording:
                await toggleRecording()
            }
        }
    }

    private func handle(_ event: AidenComposerHoldMachine.Event) -> [AidenComposerHoldMachine.Effect] {
        let effects = hold.handle(event)
        if holdIsDown != hold.isDown { holdIsDown = hold.isDown }
        return effects
    }

    /// No computer to turn the recording into words: said in words, never a
    /// silent cancel that drops what was said without a reason.
    nonisolated static var noComputerToTranscribe: NSError {
        NSError(
            domain: "AidenVoiceInput",
            code: 3,
            userInfo: [NSLocalizedDescriptionKey: String(localized: "Choose a computer to turn your voice into text, or switch voice input to this iPhone in App settings.")]
        )
    }

    /// Ends the recording now and ignores anything still on its way, so a late
    /// transcript can't land in a draft that was sent or left.
    func stopVoice() {
        _ = handle(.left)
        voice.cancelDiscardingRecording()
    }

    /// Drops attachments still being prepared. Those already staged stay, ready
    /// for when the person comes back.
    func discardAttachments() {
        attachmentOwner?.cancelAttachmentPreparation()
    }
}

extension AidenChatViewModel: AidenComposerDraftOwner, AidenComposerAttachmentOwner {}
extension AidenBotSessionModel: AidenComposerDraftOwner, AidenComposerAttachmentOwner {}
