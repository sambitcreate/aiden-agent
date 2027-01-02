import Observation
import SwiftUI

/// Revision 49 (`chat:jobs`): what the agent left running for a chat on the
/// Mac (a dev server, a watcher, a long test run). The sheet status words match
/// the Mac and Android; the chat line reads "N running in the background".
enum AidenBackgroundJobCopy {
    /// "45s", "2m", "1h 5m".
    static func elapsed(from start: Date, to now: Date) -> String {
        let seconds = max(0, Int((now.timeIntervalSince(start)).rounded()))
        if seconds < 60 { return "\(seconds)s" }
        let minutes = seconds / 60
        if minutes < 60 { return "\(minutes)m" }
        return "\(minutes / 60)h \(minutes % 60)m"
    }

    static func status(_ job: AidenBackgroundJob, now: Date) -> String {
        switch job.state {
        case .running:
            return "Running for \(elapsed(from: job.startedAt, to: now))"
        case .stopped:
            switch job.endReason {
            case "output-limit": return "Stopped: too much output"
            // Revision 63: the agent asked for it to stop once the chat went quiet.
            case "chat-settled": return "Stopped after the chat went quiet"
            // A reason this version does not know reads as plain Stopped.
            default: return "Stopped"
            }
        case .exited, .failed:
            if job.fromCommand { return "Ended" }
            guard let exitCode = job.exitCode else { return job.state == .failed ? "Failed" : "Ended" }
            return exitCode == 0 ? "Finished" : "Failed with code \(exitCode)"
        }
    }

    /// The addresses a running job serves. They are on the Mac, so the phone
    /// shows them as text rather than opening them.
    static func addresses(_ job: AidenBackgroundJob) -> String? {
        guard job.state == .running, !job.ports.isEmpty else { return nil }
        return job.ports.map { "localhost:\($0)" }.joined(separator: ", ") + " on your computer"
    }

    /// The quiet line above the composer: shown only while something runs.
    static func chip(running: Int) -> String? {
        running > 0 ? "\(running) running in the background" : nil
    }

    static func chipAccessibilityLabel(running: Int) -> String {
        running == 1 ? "1 background job running" : "\(running) background jobs running"
    }

    /// The 1 Hz elapsed timer ticks only while a job is running in a visible,
    /// foregrounded view; hidden tabs, background scenes, and offscreen rows
    /// freeze calmly on static text.
    static func shouldTickTimer(
        state: AidenBackgroundJob.State,
        tabIsShowing: Bool,
        scenePhase: ScenePhase,
        isOnScreen: Bool
    ) -> Bool {
        state == .running && tabIsShowing && scenePhase == .active && isOnScreen
    }
}

/// The job routes, so the model can be driven without a Mac.
protocol AidenBackgroundJobTransport: Sendable {
    func backgroundJobs(chatId: String) async throws -> AidenBackgroundJobs
    func stopBackgroundJob(chatId: String, jobId: String) async throws -> AidenBackgroundJobs
}

extension AidenRemoteClient: AidenBackgroundJobTransport {}

/// Pure state machine for `AidenBackgroundJobsModel` (`remote-background-jobs`).
/// Token-fences refreshes and per-job stops against chat switches so stale
/// responses from an earlier chat cannot overwrite the current chat's jobs.
struct AidenBackgroundJobsMachine: Equatable, Sendable {
    typealias Token = UInt64

    struct State: Equatable, Sendable {
        var chatId: String?
        var jobs: [AidenBackgroundJob] = []
        var stoppingJobIds: [String: Token] = [:]
        var errorMessage: String?
        var refreshToken: Token?
    }

    enum Event: Equatable, Sendable {
        case refreshRequested(chatId: String, hasTransport: Bool)
        case refreshSucceeded(chatId: String, token: Token, jobs: [AidenBackgroundJob])
        case refreshFailed(chatId: String, token: Token)
        case stopRequested(jobId: String, hasTransport: Bool)
        case stopSucceeded(chatId: String, jobId: String, token: Token, jobs: [AidenBackgroundJob])
        case stopNotFound(chatId: String, jobId: String, token: Token)
        case stopFailed(chatId: String, jobId: String, token: Token, message: String)
    }

    enum Effect: Equatable, Sendable {
        case load(chatId: String, token: Token)
        case stop(chatId: String, jobId: String, token: Token)
        case playHaptic(AidenHapticEvent)
    }

    private(set) var state = State()
    private var lastToken: Token = 0

    private mutating func nextToken() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch event {
        case .refreshRequested(let chatId, let hasTransport):
            if state.chatId != chatId {
                state.chatId = chatId
                state.jobs = []
                state.stoppingJobIds = [:]
                state.errorMessage = nil
                state.refreshToken = nil
            }
            guard hasTransport else {
                state.jobs = []
                state.refreshToken = nil
                return []
            }
            let token = nextToken()
            state.refreshToken = token
            return [.load(chatId: chatId, token: token)]

        case .refreshSucceeded(let chatId, let token, let jobs):
            guard state.chatId == chatId, state.refreshToken == token else { return [] }
            state.refreshToken = nil
            state.jobs = jobs
            return []

        case .refreshFailed(let chatId, let token):
            guard state.chatId == chatId, state.refreshToken == token else { return [] }
            state.refreshToken = nil
            return []

        case .stopRequested(let jobId, let hasTransport):
            guard let chatId = state.chatId, hasTransport, state.stoppingJobIds[jobId] == nil else {
                AidenMachineTrace.refused(event, in: state, by: Self.self)
                return []
            }
            let token = nextToken()
            state.stoppingJobIds[jobId] = token
            state.errorMessage = nil
            return [.stop(chatId: chatId, jobId: jobId, token: token)]

        case .stopSucceeded(let chatId, let jobId, let token, let jobs):
            guard state.chatId == chatId, state.stoppingJobIds[jobId] == token else { return [] }
            state.stoppingJobIds.removeValue(forKey: jobId)
            state.jobs = jobs
            return [.playHaptic(.actionStopped)]

        case .stopNotFound(let chatId, let jobId, let token):
            guard state.chatId == chatId, state.stoppingJobIds[jobId] == token else { return [] }
            state.stoppingJobIds.removeValue(forKey: jobId)
            let loadToken = nextToken()
            state.refreshToken = loadToken
            return [.load(chatId: chatId, token: loadToken)]

        case .stopFailed(let chatId, let jobId, let token, let message):
            guard state.chatId == chatId, state.stoppingJobIds[jobId] == token else { return [] }
            state.stoppingJobIds.removeValue(forKey: jobId)
            state.errorMessage = message
            return [.playHaptic(.error)]
        }
    }
}

@MainActor
@Observable
final class AidenBackgroundJobsModel {
    private(set) var jobs: [AidenBackgroundJob] = []
    private(set) var stoppingJobIds: Set<String> = []
    private(set) var errorMessage: String?
    @ObservationIgnored private var machine = AidenBackgroundJobsMachine()
    @ObservationIgnored var haptics: (any AidenHapticEmitting)?

    var runningCount: Int { jobs.filter { $0.state == .running }.count }

    private func publish() {
        if jobs != machine.state.jobs { jobs = machine.state.jobs }
        let stopping = Set(machine.state.stoppingJobIds.keys)
        if stoppingJobIds != stopping { stoppingJobIds = stopping }
        if errorMessage != machine.state.errorMessage { errorMessage = machine.state.errorMessage }
    }

    /// Reads the chat's jobs again. A Mac without `chat:jobs`, or a failed
    /// read, shows nothing: the list is a convenience, never the only way to
    /// stop a job (the Mac shows it too).
    func refresh(chatId: String, transport: AidenBackgroundJobTransport?) async {
        let effects = machine.handle(.refreshRequested(chatId: chatId, hasTransport: transport != nil))
        publish()
        await run(effects, transport: transport)
    }

    /// Stops one job; the Mac answers once it has ended. A job the Mac no
    /// longer has (it ended, or the Mac restarted) re-reads the list.
    func stop(_ jobId: String, transport: AidenBackgroundJobTransport?) async {
        let effects = machine.handle(.stopRequested(jobId: jobId, hasTransport: transport != nil))
        publish()
        await run(effects, transport: transport)
    }

    private func run(_ effects: [AidenBackgroundJobsMachine.Effect], transport: AidenBackgroundJobTransport?) async {
        for effect in effects {
            switch effect {
            case .playHaptic(let event):
                haptics?.play(event)
            case .load(let chatId, let token):
                guard let transport else { continue }
                if let list = try? await transport.backgroundJobs(chatId: chatId) {
                    let followUp = machine.handle(.refreshSucceeded(chatId: chatId, token: token, jobs: list.jobs))
                    publish()
                    await run(followUp, transport: transport)
                } else {
                    let followUp = machine.handle(.refreshFailed(chatId: chatId, token: token))
                    publish()
                    await run(followUp, transport: transport)
                }
            case .stop(let chatId, let jobId, let token):
                guard let transport else { continue }
                do {
                    let list = try await transport.stopBackgroundJob(chatId: chatId, jobId: jobId)
                    let followUp = machine.handle(.stopSucceeded(chatId: chatId, jobId: jobId, token: token, jobs: list.jobs))
                    publish()
                    await run(followUp, transport: transport)
                } catch AidenRemoteClientError.server(let statusCode, _) where statusCode == 404 {
                    let followUp = machine.handle(.stopNotFound(chatId: chatId, jobId: jobId, token: token))
                    publish()
                    await run(followUp, transport: transport)
                } catch {
                    let followUp = machine.handle(.stopFailed(chatId: chatId, jobId: jobId, token: token, message: error.localizedDescription))
                    publish()
                    await run(followUp, transport: transport)
                }
            }
        }
    }
}

/// "1 running in the background" above the composer; opens the list.
struct AidenBackgroundJobsChip: View {
    let running: Int
    let action: () -> Void

    var body: some View {
        if let title = AidenBackgroundJobCopy.chip(running: running) {
            AidenQuietLine(title, action: action)
                .accessibilityLabel(Text(AidenBackgroundJobCopy.chipAccessibilityLabel(running: running)))
                .accessibilityHint(Text("Opens background jobs"))
        }
    }
}

struct AidenBackgroundJobsSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette

    let model: AidenBackgroundJobsModel
    let canStop: Bool
    let onStop: (String) -> Void

    var body: some View {
        NavigationStack {
            List {
                ForEach(model.jobs) { job in
                    row(job)
                }
            }
            .overlay {
                if model.jobs.isEmpty {
                    ContentUnavailableView("Nothing in the background", systemImage: "terminal")
                }
            }
            // Pinned under the rows, so a failed Stop's message is seen however long the list is.
            .safeAreaInset(edge: .bottom, spacing: 0) {
                VStack(alignment: .leading, spacing: 6) {
                    if let errorMessage = model.errorMessage {
                        Text(errorMessage).foregroundStyle(palette.dangerText)
                    }
                    Text("These run on your computer. Open an address in a browser there.")
                        .foregroundStyle(palette.secondary)
                }
                .font(.footnote)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 20)
                .padding(.vertical, 12)
                .background(.bar)
            }
            .navigationTitle("Background jobs")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .presentationDragIndicator(.visible)
    }

    private func row(_ job: AidenBackgroundJob) -> some View {
        HStack(alignment: .center, spacing: AidenSpacing.m) {
            VStack(alignment: .leading, spacing: 3) {
                Text(job.label)
                    .aidenType(.control)
                    .fontWeight(.medium)
                    .foregroundStyle(palette.foreground)
                    .lineLimit(2)
                AidenBackgroundJobStatusText(
                    job: job,
                    color: job.state == .failed && !job.fromCommand ? palette.dangerText : palette.secondary
                )
                if let addresses = AidenBackgroundJobCopy.addresses(job) {
                    Text(addresses)
                        .font(.footnote.monospaced())
                        .foregroundStyle(palette.secondary)
                        .textSelection(.enabled)
                }
            }
            Spacer(minLength: AidenSpacing.s)
            if job.state == .running, canStop {
                Button("Stop", role: .destructive) { onStop(job.id) }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger))
                    .disabled(model.stoppingJobIds.contains(job.id))
                    .accessibilityLabel(Text("Stop \(job.label)"))
            }
        }
        .padding(.vertical, 2)
        .accessibilityElement(children: .contain)
    }
}

/// Leaf view so only actively running, visible jobs tick a 1 Hz elapsed timer.
private struct AidenBackgroundJobStatusText: View {
    @Environment(\.aidenTabPresence) private var tabPresence
    @Environment(\.scenePhase) private var scenePhase
    @State private var isMounted = true
    @State private var isScrollVisible = true

    let job: AidenBackgroundJob
    let color: Color

    private var shouldTick: Bool {
        AidenBackgroundJobCopy.shouldTickTimer(
            state: job.state,
            tabIsShowing: tabPresence.isShowing,
            scenePhase: scenePhase,
            isOnScreen: isMounted && isScrollVisible
        )
    }

    var body: some View {
        Group {
            if shouldTick {
                TimelineView(.periodic(from: .now, by: 1)) { context in
                    statusText(now: context.date)
                }
            } else {
                statusText(now: Date())
            }
        }
        .onScrollVisibilityChange(threshold: 0.01) { visible in
            if isScrollVisible != visible { isScrollVisible = visible }
        }
        .onAppear { isMounted = true }
        .onDisappear { isMounted = false }
    }

    private func statusText(now: Date) -> some View {
        Text(AidenBackgroundJobCopy.status(job, now: now))
            .aidenType(.footnote)
            .foregroundStyle(color)
            .aidenValueTransition()
            .aidenAnimation(.fade, value: job.state)
    }
}
