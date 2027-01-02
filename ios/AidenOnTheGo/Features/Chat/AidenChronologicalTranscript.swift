import AVFoundation
import AVKit
import SwiftUI

struct AidenChronologicalTranscript: View {
    @Environment(\.aidenPalette) private var palette
    let rows: [AidenChronologicalRow]
    let active: Bool
    /// Tool calls the person ended with Stop; see `AidenGenerationTimeline.isStoppedByUser`.
    var stoppedStepIDs: Set<String> = []
    /// Draws a committed message's visual rows; the live stream has none.
    var visualContent: ((AidenChatVisual) -> AnyView)? = nil
    /// Present while the Mac serves browser recordings (revision 46).
    var loadRecording: ((AidenBrowserRecordingRecap) async -> AidenBrowserRecordingLoad)? = nil
    /// Draws a committed message's images beneath their step; the live stream has none.
    var imageContent: (([AidenMessageAttachment]) -> AnyView)? = nil
    /// Draws a live `generate_image` placeholder beneath its step.
    var imageSlotContent: ((String) -> AnyView)? = nil

    /// Tells one run's groups from another's in the expansion state: the run's
    /// generation ID, which is the same for the live reply and the settled one.
    let groupScope: String
    /// A settled coding reply folds its work into one line above the answer
    /// (`AidenRunFold`); the live reply never folds.
    var foldsRun = false
    /// How long the settled run took, from the Mac's timeline.
    var workedSeconds: TimeInterval? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let fold = runFold {
                AidenRunFoldView(fold: fold) {
                    ForEach(fold.folded) { row in rowView(row) }
                }
                blocks(fold.rest)
            } else {
                blocks(rows)
            }
        }
    }

    private var runFold: AidenRunFold? {
        guard foldsRun, !active else { return nil }
        return AidenRunFold.make(rows: rows, workedSeconds: workedSeconds, scope: groupScope)
    }

    private func blocks(_ rows: [AidenChronologicalRow]) -> some View {
        ForEach(rows.groupedForDisplay(scope: groupScope, active: active)) { block in
            switch block {
            case .row(let row):
                rowView(row)
            case .toolGroup(let group):
                AidenToolStepGroupView(group: group, active: active, stoppedStepIDs: stoppedStepIDs)
                    .equatable()
            }
        }
    }

    @ViewBuilder
    private func rowView(_ row: AidenChronologicalRow) -> some View {
        switch row.kind {
        case .text:
            AidenMessageTextView(role: .assistant, content: row.text, isStreaming: active)
                .foregroundStyle(palette.foreground)
        case .reasoning:
            if let step = row.steps.first {
                let label =
                    step.finishedAt == nil
                    ? "Thinking" : "Thought \(AidenAgentActivityPresentation.duration(step.durationMs))"
                if row.text.isEmpty {
                    AidenActivityPhaseCard(label: label, active: active && step.finishedAt == nil)
                } else {
                    AidenReasoningCard(text: row.text, label: label, active: active && step.finishedAt == nil)
                }
            }
        case .tool:
            AidenToolStepBox(steps: row.steps, active: active, stoppedStepIDs: stoppedStepIDs)
        case .questionnaire:
            if let recap = row.steps.first?.questionnaire {
                AidenQuestionnaireRecapView(recap: recap)
            }
        case .extraction:
            if let recap = row.steps.first?.extraction {
                AidenWebExtractRecapView(recap: recap)
            }
        case .recording:
            if let recording = row.steps.first?.recording {
                AidenBrowserRecordingCardView(recording: recording, load: loadRecording)
            }
        case .visual(let visual):
            visualContent?(visual)
        case .images(let images):
            imageContent?(images)
        case .imageSlot(let call):
            imageSlotContent?(call)
        }
    }
}

/// Which groups the reader has opened or closed. It lives above the rows, so a
/// lazy stack rebuilding a row, or the live reply handing over to the settled
/// one, doesn't forget a choice. It isn't observed: a group that is toggled
/// redraws itself and no other group does.
///
/// A group nobody has chosen for shows open only when it has a failure. A
/// choice always wins, so a failed group the reader closed stays closed through
/// every later update, and one the reader opened stays open.
@MainActor
final class AidenToolStepGroupExpansion {
    private var opened = Set<String>()
    private var closed = Set<String>()
    /// Runs just before a group opens or closes, so the screen can stop
    /// following the end: the reader tapped a line, and the line shouldn't
    /// leave their screen when the group changes height.
    private let onToggle: (() -> Void)?

    init(onToggle: (() -> Void)? = nil) {
        self.onToggle = onToggle
    }

    func isExpanded(_ group: AidenToolStepGroup) -> Bool {
        isExpanded(id: group.id, byDefault: group.hasFailure)
    }

    /// The reader's choice for `id`, or `byDefault` when they made none.
    func isExpanded(id: String, byDefault: Bool) -> Bool {
        if opened.contains(id) { return true }
        if closed.contains(id) { return false }
        return byDefault
    }

    /// The reader's tap.
    func toggle(_ group: AidenToolStepGroup) {
        toggle(id: group.id, byDefault: group.hasFailure)
    }

    func toggle(id: String, byDefault: Bool) {
        let expanded = !isExpanded(id: id, byDefault: byDefault)
        onToggle?()
        setExpanded(expanded, for: id)
    }

    func setExpanded(_ expanded: Bool, for id: String) {
        if expanded {
            opened.insert(id)
            closed.remove(id)
        } else {
            closed.insert(id)
            opened.remove(id)
        }
    }
}

private struct AidenToolGroupExpansionKey: EnvironmentKey {
    static let defaultValue: AidenToolStepGroupExpansion? = nil
}

extension EnvironmentValues {
    var aidenToolGroupExpansion: AidenToolStepGroupExpansion? {
        get { self[AidenToolGroupExpansionKey.self] }
        set { self[AidenToolGroupExpansionKey.self] = newValue }
    }
}

/// The step lines of one tool row, or of an open group.
private struct AidenToolStepBox: View {
    @Environment(\.aidenPalette) private var palette
    let steps: [AidenAgentStep]
    let active: Bool
    var stoppedStepIDs: Set<String> = []

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(steps) { step in
                AidenActivityStepLine(
                    step: step,
                    stoppedByUser: stoppedStepIDs.contains(step.id),
                    shimmer: active && step.isActive
                )
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 6)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

/// A run of tool steps as one line: what it did, a chevron, and the latest step
/// while it runs. Open, it lists the steps. No glass: it's content, not a control layer.
struct AidenToolStepGroupView: View, Equatable {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenToolGroupExpansion) private var sharedExpansion
    /// Used only where nothing above holds the state, such as a bare preview.
    @State private var ownExpansion = AidenToolStepGroupExpansion()
    /// Bumped on a toggle, so this group redraws and no other does.
    @State private var toggles = 0
    let group: AidenToolStepGroup
    let active: Bool
    var stoppedStepIDs: Set<String> = []

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.group == rhs.group && lhs.active == rhs.active && lhs.stoppedStepIDs == rhs.stoppedStepIDs
    }

    private var expansion: AidenToolStepGroupExpansion { sharedExpansion ?? ownExpansion }

    var body: some View {
        let _ = toggles
        let isExpanded = expansion.isExpanded(group)
        VStack(alignment: .leading, spacing: 4) {
            header(isExpanded: isExpanded)
            if isExpanded {
                AidenToolStepBox(steps: group.steps.flatMap(\.steps), active: active, stoppedStepIDs: stoppedStepIDs)
                    .transition(.opacity)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func header(isExpanded: Bool) -> some View {
        Button {
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                expansion.toggle(group)
                toggles += 1
            }
        } label: {
            HStack(alignment: .center, spacing: 8) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(group.summary)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                        .aidenActivityShimmer(active && group.isRunning)
                    if let line = group.runningLine {
                        Text(line)
                            .font(.caption)
                            .foregroundStyle(palette.secondary)
                            .lineLimit(1)
                            .truncationMode(.tail)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                if group.failureCount > 0 {
                    Text("\(group.failureCount) failed")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(palette.danger)
                }
                Image(systemName: "chevron.right")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(palette.secondary)
                    .rotationEffect(.degrees(isExpanded ? 90 : 0))
            }
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(group.accessibilityLabel(isExpanded: isExpanded))
        .accessibilityHint(isExpanded ? "Hides the steps" : "Shows the steps")
    }
}

/// A settled `ask_user_question` card in the transcript: each question with
/// the owner's choice beneath it, right-aligned like the owner's own messages.
struct AidenQuestionnaireRecapView: View {
    @Environment(\.aidenPalette) private var palette
    let recap: AidenQuestionnaireRecap

    var body: some View {
        AidenTrailingFractionLayout(fraction: 0.8) {
            VStack(alignment: .trailing, spacing: 8) {
                ForEach(Array(recap.items.enumerated()), id: \.offset) { _, item in
                    card(for: item)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Your answers")
    }

    private func card(for item: AidenQuestionnaireRecap.Item) -> some View {
        let shape = RoundedRectangle(cornerRadius: 12, style: .continuous)
        return VStack(alignment: .leading, spacing: 4) {
            Text(verbatim: item.question)
                .font(.footnote)
                .foregroundStyle(palette.secondary)
            answer(for: item)
        }
        .foregroundStyle(palette.foreground)
        .fixedSize(horizontal: false, vertical: true)
        .textSelection(.enabled)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(palette.raised, in: shape)
        .overlay(shape.stroke(palette.foreground.opacity(0.08), lineWidth: 0.5))
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private func answer(for item: AidenQuestionnaireRecap.Item) -> some View {
        switch item.answer(for: recap.outcome) {
        case .chosen(let text):
            Text(verbatim: text)
                .font(.subheadline.weight(.medium))
                .foregroundStyle(palette.foreground)
        case .custom(let text):
            Text(verbatim: text)
                .font(.subheadline)
                .foregroundStyle(palette.foreground)
        case .unanswered(let label):
            // Tertiary level of the card's foreground, so it follows the theme.
            Text(verbatim: label)
                .font(.subheadline)
                .foregroundStyle(.tertiary)
        }
    }
}

/// The values a `web_fetch` extract call read, under its activity line: each
/// name and value with the page line it came from, so the owner can check a
/// number against its source without opening the page. Guesses and values
/// the page does not have are labelled as such, never shown as read.
struct AidenWebExtractRecapView: View {
    @Environment(\.aidenPalette) private var palette
    let recap: AidenWebExtractRecap

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label {
                Text(verbatim: recap.host)
                    .lineLimit(1)
                    .truncationMode(.middle)
            } icon: {
                Image(systemName: "globe")
                    .imageScale(.small)
            }
            .font(.footnote)
            .foregroundStyle(palette.secondary)

            if let failure = recap.error {
                Text(verbatim: "Couldn\u{2019}t read the values: \(failure.message). The page was read instead.")
                    .font(.footnote)
                    .foregroundStyle(palette.secondary)
            } else {
                ForEach(recap.fields) { field in
                    fieldRow(field)
                }
            }

            if recap.cut {
                Text("Only the first part of the page was read.")
                    .font(.footnote)
                    .foregroundStyle(.tertiary)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .textSelection(.enabled)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(verbatim: "Values read from \(recap.host)"))
    }

    private func fieldRow(_ field: AidenWebExtractRecap.Field) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: field.label)
                .font(.footnote)
                .foregroundStyle(palette.secondary)
            value(for: field)
            source(for: field)
        }
        .accessibilityElement(children: .combine)
    }

    @ViewBuilder
    private func value(for field: AidenWebExtractRecap.Field) -> some View {
        switch field.status {
        case .absent:
            Text("Not on the page")
                .font(.subheadline)
                .foregroundStyle(.tertiary)
        case .extracted:
            Text(verbatim: field.value ?? "")
                .font(.subheadline.weight(.medium))
                .foregroundStyle(palette.foreground)
        case .uncertain:
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                if let value = field.value {
                    Text(verbatim: value)
                        .font(.subheadline)
                        .foregroundStyle(palette.secondary)
                }
                Text("Guess")
                    .font(.caption2.weight(.semibold))
                    .foregroundStyle(palette.warning)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 2)
                    .background(palette.warning.opacity(0.12), in: Capsule())
            }
        }
    }

    @ViewBuilder
    private func source(for field: AidenWebExtractRecap.Field) -> some View {
        if field.status != .absent {
            if let line = field.sourceLine {
                Text(verbatim: "\u{201C}\(line)\u{201D}")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            } else if field.notFound == true {
                Text("Not found on the page")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            }
        }
    }
}

/// Owns a Play from before its await through presentation or card removal.
@MainActor @Observable
final class AidenBrowserRecordingCardState {
    private(set) var isLoading = false
    private(set) var failure: AidenBrowserRecordingLoad?
    var playback: AidenBrowserRecordingPlayback?
    private var ownedFile: URL?
    private var disposed = false
    private var generation: UInt64 = 0

    func activate() { disposed = false }

    func play(
        _ recording: AidenBrowserRecordingRecap,
        using load: (AidenBrowserRecordingRecap) async -> AidenBrowserRecordingLoad
    ) async {
        guard !disposed, !isLoading else { return }
        let requestGeneration = generation
        isLoading = true
        failure = nil
        let result = await load(recording)
        guard !disposed, generation == requestGeneration else {
            if case .ready(let file) = result { AidenBrowserRecordingFile.remove(file) }
            return
        }
        isLoading = false
        switch result {
        case .ready(let file):
            if let previous = ownedFile { release(previous) }
            // Take ownership before SwiftUI can schedule the player's first frame.
            ownedFile = file
            playback = AidenBrowserRecordingPlayback(url: file)
        case .missing, .failed:
            failure = result
        }
    }

    func release(_ file: URL) {
        guard ownedFile == file else { return }
        ownedFile = nil
        if playback?.url == file { playback = nil }
        AidenBrowserRecordingFile.remove(file)
    }

    func dispose() {
        disposed = true
        generation &+= 1
        isLoading = false
        if let file = ownedFile { release(file) }
    }
}

/// The video the agent recorded of a browser tab, under its activity line
/// (contract revision 46). The bytes stay on the Mac until Play is pressed;
/// a WebM fallback, or a Mac that does not serve recordings, is watched on
/// the Mac instead.
@MainActor
struct AidenBrowserRecordingCardView: View {
    @Environment(\.aidenPalette) private var palette
    let recording: AidenBrowserRecordingRecap
    /// Present while the Mac announces `chat-browser-recordings-v1`.
    var load: ((AidenBrowserRecordingRecap) async -> AidenBrowserRecordingLoad)? = nil
    @State private var state: AidenBrowserRecordingCardState

    init(
        recording: AidenBrowserRecordingRecap,
        load: ((AidenBrowserRecordingRecap) async -> AidenBrowserRecordingLoad)? = nil,
        state: AidenBrowserRecordingCardState? = nil
    ) {
        self.recording = recording
        self.load = load
        _state = State(initialValue: state ?? AidenBrowserRecordingCardState())
    }

    private var playsHere: Bool { load != nil && recording.playsOnPhone }

    var body: some View {
        @Bindable var state = state
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .center, spacing: 10) {
                Image(systemName: "video")
                    .imageScale(.small)
                    .foregroundStyle(palette.secondary)
                    .accessibilityHidden(true)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Browser recording")
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(palette.foreground)
                    Text(verbatim: "\(recording.durationLabel) \u{00B7} \(recording.sizeLabel)")
                        .font(.footnote)
                        .foregroundStyle(palette.secondary)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel(Text(verbatim: recording.accessibilityLabel))
                Spacer(minLength: 8)
                if playsHere {
                    playButton
                }
            }
            if !playsHere {
                Text(verbatim: AidenBrowserRecordingLoad.watchOnMacMessage)
                    .font(.footnote)
                    .foregroundStyle(.tertiary)
            } else if let failure = state.failure {
                Text(
                    verbatim: failure == .missing
                        ? AidenBrowserRecordingLoad.missingMessage
                        : AidenBrowserRecordingLoad.failedMessage
                )
                .font(.footnote)
                .foregroundStyle(palette.secondary)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(verbatim: recording.accessibilityLabel))
        .onAppear { state.activate() }
        .onDisappear { state.dispose() }
        .onChange(of: recording.id) { _, _ in
            state.dispose()
            state.activate()
        }
        .fullScreenCover(item: $state.playback) { item in
            AidenBrowserRecordingPlayerView(url: item.url)
                .onDisappear { state.release(item.url) }
        }
    }

    private var playButton: some View {
        Button {
            if let load { Task { await state.play(recording, using: load) } }
        } label: {
            HStack(spacing: 6) {
                if state.isLoading {
                    ProgressView()
                        .controlSize(.small)
                } else {
                    Image(systemName: "play.fill")
                        .imageScale(.small)
                }
                Text(state.isLoading ? "Loading\u{2026}" : "Play")
            }
            .font(.caption.weight(.semibold))
            .foregroundStyle(palette.accent)
            .frame(minHeight: 32)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(state.isLoading)
        .accessibilityLabel(Text(verbatim: "Play browser recording, \(recording.durationLabel)"))
    }

}

/// One presentation of the player for a saved recording file.
struct AidenBrowserRecordingPlayback: Identifiable, Equatable {
    let url: URL
    var id: String { url.path }
}

/// The recording full screen with the system playback controls.
private struct AidenBrowserRecordingPlayerView: View {
    @Environment(\.dismiss) private var dismiss
    let url: URL
    @State private var player: AVPlayer?

    var body: some View {
        NavigationStack {
            ZStack {
                Color.black.ignoresSafeArea()
                if let player {
                    VideoPlayer(player: player)
                        .accessibilityLabel("Browser recording")
                }
            }
            .navigationTitle("Browser recording")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .onAppear {
            guard player == nil else { return }
            let player = AVPlayer(url: url)
            self.player = player
            player.play()
        }
        .onDisappear {
            player?.pause()
            player = nil
        }
    }
}

/// Places its single child against the trailing edge and caps it at a
/// fraction of the offered width, while letting it shrink to fit its content.
private struct AidenTrailingFractionLayout: Layout {
    let fraction: CGFloat

    private func cappedWidth(_ proposal: ProposedViewSize) -> CGFloat? {
        guard let width = proposal.width, width.isFinite else { return nil }
        return width * fraction
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let child = subviews.first else { return .zero }
        let size = child.sizeThatFits(.init(width: cappedWidth(proposal), height: nil))
        guard let width = proposal.width, width.isFinite else { return size }
        return CGSize(width: width, height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let child = subviews.first else { return }
        let maximum = bounds.width * fraction
        let size = child.sizeThatFits(.init(width: maximum, height: nil))
        child.place(
            at: CGPoint(x: bounds.maxX, y: bounds.minY),
            anchor: .topTrailing,
            proposal: .init(width: min(size.width, maximum), height: size.height)
        )
    }
}

/// One inline visual in a committed reply: the Mac's snapshot image when the
/// message carries it, then the visual's text description; the description
/// alone without a snapshot; and the title alone when there is neither.
/// When the Mac announces `chat-visual-viewer-v1` (revision 35), tapping the
/// snapshot opens the visual full screen and interactive; the image viewer
/// stays one step away from there.
///
/// In a chat screen that sets `aidenLiveVisualSlots`, a row on screen that
/// wins a slot also draws the visual live from the same viewer page: the
/// snapshot (or a skeleton) holds the row's place until the page has drawn
/// and reported its height, then crossfades to it. Rows that lose their slot
/// to a visible row go back to the snapshot; rows whose page fails stay on
/// the snapshot or text. The live state lives in the slots, not the row, so
/// a row the lazy transcript builds again keeps its height and its verdict.
struct AidenVisualRowView: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @Environment(\.aidenLiveVisualSlots) private var liveSlots
    @Environment(\.aidenThemePreset) private var themePreset
    @Environment(\.colorScheme) private var colorScheme
    let visual: AidenChatVisual
    let snapshot: AidenMessageAttachment?
    let loadData: (AidenMessageAttachment) async -> Data?
    /// Present while the Mac announces the interactive viewer.
    var loadDocument: ((AidenVisualViewerAppearance) async -> AidenVisualDocumentLoad)? = nil
    var onAddToMessage: ((String) -> Void)? = nil
    @State private var imageAspectRatio: CGFloat?
    @State private var gallerySelection: AidenAttachmentGallerySelection?
    @State private var isViewerPresented = false
    /// The viewer asked for the image viewer; it opens once the viewer is gone.
    @State private var opensGalleryAfterViewer = false
    @State private var isDescriptionExpanded = false
    @State private var limitedDescriptionHeight: CGFloat = 0
    @State private var fullDescriptionHeight: CGFloat = 0
    @State private var liveDocument: AidenLiveVisualSlots.Document?
    @State private var liveDocumentID = 0
    @State private var pendingPrompt: String?
    @State private var pendingLink: URL?

    private static let collapsedDescriptionLines = 6
    /// How long a page may take to draw before the row gives up on it.
    private static let renderTimeout: Duration = .seconds(15)

    private var live: AidenInlineVisualState {
        liveSlots?.state(visual.id) ?? AidenInlineVisualState()
    }

    /// The page is on screen: live, and this row still holds its web view.
    private var showsLivePage: Bool {
        live.isLive && holdsLiveSlot && liveDocument != nil
    }

    private func updateLive(_ change: (inout AidenInlineVisualState) -> Void) {
        liveSlots?.updateState(visual.id, change)
    }

    private var action: AidenVisualRowAction {
        AidenVisualRowAction.resolve(viewerAvailable: loadDocument != nil, hasSnapshot: snapshot != nil)
    }

    /// The row draws its live card (a placeholder until the page is live).
    /// Low Data Mode keeps the snapshot and Open interactive: a live row
    /// would download its page without being asked.
    private var showsLiveCard: Bool {
        loadDocument != nil && liveSlots != nil && live.isAvailable
            && !AidenNetworkPathMonitor.shared.availability.isConstrained
    }

    private var holdsLiveSlot: Bool {
        showsLiveCard && liveSlots?.holdsSlot(visual.id) == true
    }

    private var appearance: AidenVisualViewerAppearance {
        AidenVisualViewerAppearance(scheme: AidenVisualViewerScheme(colorScheme), theme: themePreset)
    }

    private struct LiveLoadKey: Hashable {
        let holdsSlot: Bool
        let appearance: AidenVisualViewerAppearance
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if showsLiveCard {
                liveCard
            } else if let snapshot {
                snapshotImage(snapshot)
            }
            if let pendingPrompt {
                AidenVisualPromptCard(
                    prompt: pendingPrompt,
                    onDismiss: { self.pendingPrompt = nil },
                    onAdd: {
                        self.pendingPrompt = nil
                        onAddToMessage?(pendingPrompt)
                    }
                )
                .transition(.opacity)
            }
            if let description = visual.fallbackText {
                descriptionText(description)
            } else if snapshot == nil, !showsLiveCard {
                Text(visual.title)
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(palette.foreground)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(10)
                    .background(palette.raised, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            if snapshot == nil, action == .openInteractive, !showsLivePage {
                openInteractiveButton
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.25), value: live)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.25), value: showsLivePage)
        .animation(reduceMotion ? nil : .easeOut(duration: 0.2), value: pendingPrompt)
        // Visibility moves slots: an off-screen holder gives its slot to the
        // next visible row that asks. A row the transcript drops counts as off
        // screen; it is not removed, since a full-screen cover over the
        // transcript also ends its appearance.
        .onScrollVisibilityChange(threshold: 0.05) { isVisible in
            guard showsLiveCard else { return }
            liveSlots?.setVisible(visual.id, isVisible)
        }
        .onDisappear {
            liveSlots?.setVisible(visual.id, false)
        }
        .task(id: LiveLoadKey(holdsSlot: holdsLiveSlot, appearance: appearance)) {
            await runLiveVisual(holdsSlot: holdsLiveSlot, appearance: appearance)
        }
        .aidenOpenLinkConfirmation($pendingLink)
        .fullScreenCover(
            isPresented: $isViewerPresented,
            onDismiss: {
                guard opensGalleryAfterViewer else { return }
                opensGalleryAfterViewer = false
                if let snapshot {
                    gallerySelection = AidenAttachmentGallerySelection(id: snapshot.id)
                }
            },
            content: {
                if let loadDocument {
                    AidenVisualViewer(
                        title: visual.title,
                        loadDocument: loadDocument,
                        onAddToMessage: onAddToMessage,
                        onViewImage: snapshot == nil ? nil : { opensGalleryAfterViewer = true }
                    )
                }
            }
        )
    }

    private var openInteractiveButton: some View {
        Button {
            isViewerPresented = true
        } label: {
            Label("Open interactive", systemImage: "hand.tap")
                .font(.caption.weight(.semibold))
                .foregroundStyle(palette.accent)
                .frame(minHeight: 32)
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Open \(visual.title) interactively")
    }

    /// The snapshot (or a skeleton) at its own size until the page is live,
    /// then the page at its reported height; a row that was live keeps that
    /// height on the snapshot, so letting the page go never moves the
    /// transcript.
    private var liveCard: some View {
        let cornerRadius = AidenInlineCardDeckLayout.singleImageCornerRadius
        let heldHeight = live.isLive || live.hasBeenLive ? live.height : nil
        return
            livePlaceholder
            .frame(height: heldHeight, alignment: .top)
            .clipped()
            .opacity(showsLivePage ? 0 : 1)
            .allowsHitTesting(!showsLivePage)
            .overlay(alignment: .top) {
                if holdsLiveSlot, let liveDocument {
                    AidenVisualWebView(
                        html: liveDocument.html,
                        documentID: liveDocumentID,
                        isInline: true,
                        onMessage: handleLiveMessage,
                        onProcessFailure: { giveUpLiveVisual() }
                    )
                    // Each page gets its own web view, so nothing from the
                    // last one (a height, a touch) carries over.
                    .id(liveDocumentID)
                    .opacity(showsLivePage ? 1 : 0)
                    .allowsHitTesting(showsLivePage)
                    .accessibilityHidden(!showsLivePage)
                    .accessibilityLabel(visual.title)
                }
            }
            .overlay(alignment: .topTrailing) {
                if showsLivePage { expandButton }
            }
            .frame(maxWidth: visual.layout == .wide ? .infinity : 560, alignment: .leading)
            .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
    }

    @ViewBuilder
    private var livePlaceholder: some View {
        if let snapshot {
            snapshotImage(snapshot)
        } else {
            AidenBotSkeletonBlock(
                width: nil,
                height: live.height ?? AidenInlineVisualHeight.placeholder,
                radius: AidenInlineCardDeckLayout.singleImageCornerRadius,
                reduceMotion: reduceMotion
            )
            .contentShape(Rectangle())
            .onTapGesture { isViewerPresented = true }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Loading \(visual.title)")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { isViewerPresented = true }
        }
    }

    /// Opens the live visual full screen, where a tall one scrolls.
    private var expandButton: some View {
        Button {
            isViewerPresented = true
        } label: {
            Image(systemName: "arrow.up.left.and.arrow.down.right")
                .font(.caption.weight(.semibold))
                .foregroundStyle(palette.foreground)
                .frame(width: 30, height: 30)
                .background(palette.raised, in: Circle())
                .frame(width: 44, height: 44)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("Open \(visual.title) full screen")
        .transition(.opacity)
    }

    private func handleLiveMessage(_ message: AidenVisualViewerMessage) {
        switch message {
        case .ready, .resize:
            liveSlots?.updateState(visual.id, fromFreshDocument: liveDocument?.isFresh == true) {
                $0.receive(message)
            }
            if !live.isAvailable { giveUpLiveVisual() }
        case .prompt(let text):
            // Only ever quoted for the person to confirm; a newer one replaces
            // it. The web view lets it through only right after a touch.
            guard onAddToMessage != nil else { return }
            pendingPrompt = text
        case .openURL(let url):
            pendingLink = url
        }
    }

    /// This row stays on its snapshot or text from now on and frees its slot.
    private func giveUpLiveVisual() {
        updateLive { $0.processFailed() }
        liveDocument = nil
        liveSlots?.remove(visual.id)
    }

    private func runLiveVisual(holdsSlot: Bool, appearance: AidenVisualViewerAppearance) async {
        guard holdsSlot, let loadDocument, let liveSlots, live.isAvailable else {
            updateLive { $0.release() }
            liveDocument = nil
            return
        }
        // A new appearance (or a rebuilt row) draws the page again from the placeholder.
        updateLive {
            $0.release()
            $0.beginLoading()
        }
        liveDocument = nil
        let document: AidenLiveVisualSlots.Document
        if let remembered = liveSlots.document(visualID: visual.id, appearance: appearance) {
            document = remembered
        } else {
            switch await loadDocument(appearance) {
            case .live(let html):
                document = AidenLiveVisualSlots.Document(html: html, isFresh: true)
            case .cached(let html):
                document = AidenLiveVisualSlots.Document(html: html, isFresh: false)
            case .failed:
                guard !Task.isCancelled else { return }
                giveUpLiveVisual()
                return
            }
            guard !Task.isCancelled else { return }
            liveSlots.remember(document, visualID: visual.id, appearance: appearance)
        }
        guard !Task.isCancelled else { return }
        liveDocumentID += 1
        liveDocument = document
        updateLive { $0.documentLoaded() }
        try? await Task.sleep(for: Self.renderTimeout)
        guard !Task.isCancelled else { return }
        updateLive { $0.renderTimedOut() }
        if !live.isAvailable { giveUpLiveVisual() }
    }

    private func openSnapshot(_ attachment: AidenMessageAttachment) {
        switch action {
        case .openInteractive:
            isViewerPresented = true
        case .viewImage, .textOnly:
            gallerySelection = AidenAttachmentGallerySelection(id: attachment.id)
        }
    }

    private func snapshotImage(_ attachment: AidenMessageAttachment) -> some View {
        AidenAttachmentThumbnailView(
            attachment: attachment,
            loadData: loadData,
            contentMode: .fit,
            imageCornerRadius: AidenInlineCardDeckLayout.singleImageCornerRadius,
            imageAlignment: .leading,
            onImageLoaded: { image in
                guard image.size.width > 0, image.size.height > 0 else { return }
                imageAspectRatio = image.size.width / image.size.height
            }
        )
        // Hold a typical landscape frame until the image reports its own shape.
        .aspectRatio(imageAspectRatio ?? 16 / 9, contentMode: .fit)
        .frame(maxWidth: visual.layout == .wide ? .infinity : 560, alignment: .leading)
        // Claim the snapshot's own height. Left flexible, the message stack
        // squeezes it to nothing when the reply also carries image attachments,
        // leaving the space it should fill as a gap below them.
        .fixedSize(horizontal: false, vertical: true)
        .clipShape(
            RoundedRectangle(cornerRadius: AidenInlineCardDeckLayout.singleImageCornerRadius, style: .continuous)
        )
        .contentShape(Rectangle())
        .onTapGesture { openSnapshot(attachment) }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(visual.title)
        .accessibilityHint(
            action == .openInteractive
                ? Text("Double-tap to open the interactive visual")
                : Text("Double-tap to open the image viewer")
        )
        .accessibilityAddTraits([.isImage, .isButton])
        .accessibilityAction { openSnapshot(attachment) }
        .accessibilityActions {
            if action == .openInteractive {
                Button("Open interactive") { isViewerPresented = true }
                Button("View image") {
                    gallerySelection = AidenAttachmentGallerySelection(id: attachment.id)
                }
            }
        }
        .fullScreenCover(item: $gallerySelection) { selection in
            AidenAttachmentGalleryView(
                attachments: [attachment],
                initialAttachmentID: selection.id,
                loadData: loadData
            )
        }
    }

    private func descriptionText(_ description: String) -> some View {
        let isTruncated = fullDescriptionHeight > limitedDescriptionHeight + 1
        return VStack(alignment: .leading, spacing: 4) {
            Text(description)
                .font(.callout)
                // Secondary beneath a snapshot; the primary content without one.
                .foregroundStyle(snapshot == nil ? palette.foreground : palette.secondary)
                .lineLimit(isDescriptionExpanded ? nil : Self.collapsedDescriptionLines)
                .frame(maxWidth: .infinity, alignment: .leading)
                .onGeometryChange(for: CGFloat.self) {
                    $0.size.height
                } action: {
                    limitedDescriptionHeight = $0
                }
                .background(alignment: .topLeading) {
                    // Measures the untruncated description at the same width.
                    Text(description)
                        .font(.callout)
                        .fixedSize(horizontal: false, vertical: true)
                        .hidden()
                        .accessibilityHidden(true)
                        .onGeometryChange(for: CGFloat.self) {
                            $0.size.height
                        } action: {
                            fullDescriptionHeight = $0
                        }
                }
            if isDescriptionExpanded || isTruncated {
                Button(isDescriptionExpanded ? "Show less" : "Show more") {
                    withAnimation(reduceMotion ? nil : .easeOut(duration: 0.15)) {
                        isDescriptionExpanded.toggle()
                    }
                }
                .font(.caption.weight(.semibold))
                .foregroundStyle(palette.accent)
                .buttonStyle(.plain)
                .accessibilityLabel(
                    isDescriptionExpanded
                        ? "Show less of \(visual.title)"
                        : "Show more of \(visual.title)")
            }
        }
    }
}

/// A one-row view of reasoning that never opens or closes on its own. While
/// the model thinks, the row shows the latest finished line in place, so a fast
/// turn with many short thoughts never moves the transcript. Opening it is the
/// reader's choice.
struct AidenReasoningCard: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    let text: String
    let label: String
    let active: Bool
    @State private var isExpanded = false
    /// Keeps its last text once thinking ends so the line can fade out in place.
    @State private var liveLine = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.15)) {
                    isExpanded.toggle()
                }
            } label: {
                HStack(spacing: 8) {
                    Text(label)
                        .font(.caption.weight(.semibold))
                        .aidenActivityShimmer(active)
                        .layoutPriority(1)
                    ZStack(alignment: .leading) {
                        if !liveLine.isEmpty {
                            Text(liveLine)
                                .id(liveLine)
                                .transition(
                                    .asymmetric(
                                        insertion: .opacity.combined(with: .offset(y: 4)),
                                        removal: .opacity
                                    ))
                        }
                    }
                    .font(.caption)
                    .foregroundStyle(palette.secondary)
                    .lineLimit(1)
                    .truncationMode(.tail)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .opacity(active && !isExpanded ? 1 : 0)
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.3), value: active)
                    .accessibilityHidden(true)
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                        .rotationEffect(.degrees(isExpanded ? 90 : 0))
                }
                .frame(height: 36)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if isExpanded {
                ScrollView {
                    Text(text)
                        .font(.caption)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 4)
                }
                .frame(maxHeight: 144, alignment: .top)
                .padding(.bottom, 10)
                .transition(.opacity)
            }
        }
        .padding(.horizontal, 12)
        .background(palette.raised, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .accessibilityElement(children: .contain)
        .onChange(of: text, initial: true) { refreshLiveLine() }
        .onChange(of: active) { refreshLiveLine() }
    }

    private func refreshLiveLine() {
        guard active else { return }
        let line = AidenAgentActivityPresentation.latestReasoningLine(text)
        guard !line.isEmpty, line != liveLine else { return }
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.22)) {
            liveLine = line
        }
    }
}

struct AidenActivityPhaseCard: View {
    @Environment(\.aidenPalette) private var palette
    let label: String
    var active: Bool = true

    var body: some View {
        Text(label)
            .font(.caption.weight(.semibold))
            .foregroundStyle(palette.secondary)
            .aidenActivityShimmer(active)
            .frame(maxWidth: .infinity, minHeight: 36, alignment: .leading)
            .padding(.horizontal, 12)
            .background(palette.raised, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .accessibilityLabel(label)
    }
}

struct AidenToolActivityCard: View {
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .caption) private var glyphSize: CGFloat = 14
    @ScaledMetric(relativeTo: .caption) private var glyphFrame: CGFloat = 18
    let tools: [AidenLiveTool]
    @State private var isExpanded = false

    private var isComplete: Bool {
        !tools.isEmpty
            && tools.allSatisfy { tool in
                guard let status = tool.status?.lowercased() else { return false }
                return ["completed", "complete", "succeeded", "success"].contains(status)
            }
    }
    private var hasIssue: Bool {
        tools.contains { tool in
            guard let status = tool.status?.lowercased() else { return false }
            return ["failed", "blocked", "cancelled", "canceled", "denied"].contains(status)
        }
    }
    private var summary: String {
        let names = Array(Set(tools.map(\.name))).sorted()
        let visible = names.prefix(3).joined(separator: ", ")
        return names.count > 3 ? "\(visible), +\(names.count - 3)" : visible
    }

    var body: some View {
        VStack(alignment: .leading, spacing: isExpanded ? 8 : 0) {
            Button {
                withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                    isExpanded.toggle()
                }
            } label: {
                HStack(spacing: 8) {
                    Image(
                        systemName: hasIssue
                            ? "exclamationmark.circle.fill"
                            : (isComplete ? "checkmark.circle.fill" : "wrench.and.screwdriver.fill")
                    )
                    .font(.system(size: glyphSize, weight: .semibold))
                    .foregroundStyle(palette.secondary)
                    .frame(width: glyphFrame, height: glyphFrame)
                    Text(hasIssue ? "Tool issue" : (isComplete ? "Tools used" : "Using tools"))
                        .font(.caption.weight(.semibold))
                    Text(summary).font(.caption).foregroundStyle(palette.secondary).lineLimit(1)
                    Spacer(minLength: 6)
                    Image(systemName: isExpanded ? "chevron.up" : "chevron.down")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if isExpanded {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(tools) { tool in
                        HStack(spacing: 8) {
                            Image(systemName: legacySymbol(for: tool.status))
                            Text(tool.name).lineLimit(1)
                            Spacer()
                            Text(tool.status ?? "Running").foregroundStyle(palette.secondary)
                        }
                        .font(.caption)
                    }
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 9)
        .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    private func legacySymbol(for status: String?) -> String {
        guard let status = status?.lowercased() else { return "circle.dotted" }
        if ["completed", "complete", "succeeded", "success"].contains(status) { return "checkmark.circle" }
        if ["failed", "blocked", "cancelled", "canceled", "denied"].contains(status) {
            return "exclamationmark.circle"
        }
        return "circle.dotted"
    }
}
