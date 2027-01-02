import SwiftUI

/// What a Bot has and does, each a line of text that opens its own page: its
/// routines, watches, open work and memory, then what it may do and where it runs.
struct AidenBotProfileCards: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    let machine: String?
    let detail: AidenBotDetail
    /// Nil on a Mac that serves no routines.
    let routines: AidenBotRoutinesModel?
    let memory: AidenBotMemoryModel?
    /// "Allowed without asking", when this Mac serves it.
    let allowed: AidenBotAllowedModel?
    let open: (AidenBotProfilePage) -> Void

    private var server: AidenServer? { coordinator.botServer(on: machine) }

    var body: some View {
        AidenGroupedCard {
            if let routines {
                AidenBotProfileRow(title: "Routines", value: routines.count.map { "\($0)" }) { open(.routines) }
            }
            if server?.supportsBotWatches == true {
                link("Watches") {
                    AidenBotWatchesView(coordinator: coordinator, machine: machine, botID: detail.id, botName: detail.name)
                }
            }
            if server?.supportsBotOpenWork == true {
                link("Open work") {
                    AidenBotOpenWorkView(coordinator: coordinator, machine: machine, botID: detail.id, botName: detail.name)
                }
            }
            if let memory {
                AidenBotProfileRow(title: "Memory", value: memory.countSummary) { open(.memory) }
            }
        }
        AidenGroupedCard {
            if let allowed {
                AidenBotProfileRow(title: "Allowed without asking", value: allowed.countSummary) { open(.allowed) }
            }
            if server?.supportsBotPeers == true {
                link("Other Bots") {
                    AidenBotPeersView(coordinator: coordinator, machine: machine, botID: detail.id, botName: detail.name)
                }
            }
            if let name = coordinator.botInstallation(on: machine)?.name {
                AidenSettingsRow(title: "Runs on", accessory: .value("\(name)"))
            }
        }
    }

    private func link<Destination: View>(
        _ title: LocalizedStringKey,
        @ViewBuilder destination: @escaping () -> Destination
    ) -> some View {
        NavigationLink(destination: destination) {
            AidenSettingsRow(title: title, accessory: .chevron)
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
    }
}

/// A row with what's behind it: nothing until it is known, and a count that
/// rolls when it is read again.
struct AidenBotProfileRow: View {
    let title: LocalizedStringKey
    let value: String?
    let action: () -> Void

    var body: some View {
        AidenSettingsRow(
            title: title,
            accessory: value.map { .valueChevron("\($0)") } ?? .chevron,
            action: action
        )
        .aidenValueTransition(value.flatMap(Double.init))
        .aidenAnimation(.change, value: value)
    }
}

/// The Edit Bot field being typed in.
enum AidenBotProfileField: Hashable {
    case name
    case subtitle
}

/// Edit Bot's name and subtitle. Focus lives here, on the pushed page, so
/// leaving a field (for the other one, with Done, or with Back) saves it.
struct AidenBotIdentityFields: View {
    @Binding var name: String
    @Binding var subtitle: String
    /// The field being typed in, so a read of the Bot leaves its text alone.
    @Binding var editing: AidenBotProfileField?
    let isEnabled: Bool
    let onCommit: (AidenBotProfileField) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @FocusState private var focused: AidenBotProfileField?

    var body: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.xl) {
            AidenSettingsSection("Name") {
                field("Name", text: $name, .name)
                    .accessibilityLabel("Name")
            }
            AidenSettingsSection("What it helps with") {
                field("Anything you like", text: $subtitle, .subtitle)
                    .accessibilityLabel("Subtitle")
            }
        }
        .disabled(!isEnabled)
        .onChange(of: focused) { oldValue, newValue in
            editing = newValue
            if let oldValue { onCommit(oldValue) }
        }
        // Leaving the page may end the edit without a focus change.
        .onDisappear {
            guard let field = editing else { return }
            editing = nil
            onCommit(field)
        }
    }

    private func field(_ prompt: LocalizedStringKey, text: Binding<String>, _ field: AidenBotProfileField) -> some View {
        // At the largest sizes a line holds a word or two, so the field grows.
        TextField(prompt, text: text, axis: dynamicTypeSize.isAccessibilitySize ? .vertical : .horizontal)
            .aidenType(.rowTitle)
            .foregroundStyle(palette.foreground)
            .focused($focused, equals: field)
            .submitLabel(.done)
            .onSubmit { focused = nil }
            // Return ends the edit in a field that grows, too.
            .onChange(of: text.wrappedValue) { _, typed in
                guard typed.contains(where: \.isNewline) else { return }
                text.wrappedValue = typed.split(whereSeparator: \.isNewline).joined(separator: " ")
                focused = nil
            }
            .padding(.vertical, AidenSpacing.m)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .frame(minHeight: AidenSettingsTokens.rowMinHeight)
            .contentShape(Rectangle())
            // The whole row takes the tap, not only the line of text in it.
            .onTapGesture { focused = field }
    }
}

/// The Bot profile while its first read is on its way, in the page's own
/// shape: the face and name, two buttons and two cards.
struct AidenBotProfileSkeletonView: View {
    let reduceMotion: Bool

    @Environment(\.aidenPalette) private var palette

    var body: some View {
        VStack(spacing: AidenSpacing.xl) {
            VStack(spacing: AidenSpacing.m) {
                block(width: AidenBotProfileHeader.faceSize, height: AidenBotProfileHeader.faceSize, radius: AidenBotProfileHeader.faceSize / 2)
                VStack(spacing: AidenSpacing.s) {
                    block(width: 120, height: 24, radius: 12)
                    block(width: 180, height: 14, radius: 7)
                }
            }
            .padding(.top, AidenSpacing.s)
            HStack(spacing: AidenSpacing.s) {
                ForEach(0..<2, id: \.self) { _ in block(width: nil, height: 50, radius: 25) }
            }
            shell(rows: 4)
            shell(rows: 3)
        }
        .padding(.horizontal, AidenSpacing.l)
        .frame(maxWidth: AidenSettingsTokens.readableWidth)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading Bot")
    }

    private func block(width: CGFloat?, height: CGFloat, radius: CGFloat) -> some View {
        AidenBotSkeletonBlock(width: width, height: height, radius: radius, reduceMotion: reduceMotion)
    }

    private func shell(rows: Int) -> some View {
        AidenGroupedCard {
            ForEach(0..<rows, id: \.self) { index in
                AidenSkeletonRow(showsIcon: false, titleWidth: index.isMultiple(of: 2) ? 0.35 : 0.5, showsSubtitle: false)
            }
        }
    }
}

extension View {
    /// A word in the navigation bar: it stops growing where the bar does, and
    /// a long press shows it large.
    func aidenBotBarButton() -> some View {
        font(.system(size: 17))
            .dynamicTypeSize(...DynamicTypeSize.xxLarge)
            .accessibilityShowsLargeContentViewer()
    }
}
