import SwiftUI

/// Meet your Bot, one question at a time: its look, its name, the computer it
/// lives on (when there is more than one) and what it can use. The Bot stays at
/// the top while the questions change under it. Create sends it off at once and
/// the Bots list shows it on its way.
struct AidenBotHatchView: View {
    @Binding var name: String
    @Binding var avatar: AidenBotAvatarRecipe
    let picker: AidenNewWorkPicker
    /// Whether a computer can take a Bot made here. One that can't stays on
    /// the computer card, greyed out, so picking never swaps this flow for
    /// the older form.
    var canHost: (String) -> Bool = { _ in true }
    /// The computer's tools, or nil while they load.
    let catalog: AidenBotCapabilityCatalog?
    let catalogError: String?
    /// The computer has no AI model the Bot can use yet.
    let needsModel: Bool
    /// The Mac would take this Bot now.
    let canCreate: Bool
    let onRetryCatalog: () -> Void
    let onCreate: () -> Void
    let onClose: () -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @ScaledMetric(relativeTo: .title) private var heroSize: CGFloat = 120
    @State private var flow = AidenBotHatchFlow()
    @State private var movesForward = true
    @State private var showsEverything = false
    @State private var isScrolledUnderBar = false
    @State private var scroll = ScrollPosition(edge: .top)
    @FocusState private var nameIsFocused: Bool

    private static let fewItems = 6

    private var showsComputer: Bool { picker.showsPicker || picker.refusalMessage != nil }
    private var nameIsValid: Bool { AidenBotHatchCopy.isValidName(name) }
    private var isLast: Bool { flow.isLast(showsComputer: showsComputer) }
    private var canContinue: Bool {
        flow.canContinue(showsComputer: showsComputer, nameIsValid: nameIsValid, machineCanStart: picker.canStart)
            && (!isLast || canCreate)
    }

    private var washHex: String {
        AidenBotTint.washHex(avatar.color, palette: palette, isDark: colorScheme == .dark)
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: AidenSpacing.xl) {
                    bot
                    question
                        .id(flow.step)
                        .transition(stepTransition)
                }
                .padding(.horizontal, AidenSpacing.l)
                .padding(.vertical, AidenSpacing.xl)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
            }
            .scrollPosition($scroll)
            .scrollBounceBehavior(.basedOnSize)
            .scrollDismissesKeyboard(.interactively)
            // Keep the bar clear on the wash at rest; once scrolled (such as
            // AX5), back it with the wash so content never overlaps controls.
            .onScrollGeometryChange(for: Bool.self) { geometry in
                geometry.contentOffset.y + geometry.contentInsets.top > 1
            } action: { _, scrolled in
                isScrolledUnderBar = scrolled
            }
            .background {
                AidenBotTintWash(color: avatar.color, fadeStop: 0.78)
                    .ignoresSafeArea(.container, edges: .top)
                    .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            }
            .aidenBottomActionBar { footer }
            .navigationBarTitleDisplayMode(.inline)
            .toolbarBackground(Color(aidenHex: washHex), for: .navigationBar)
            .toolbarBackgroundVisibility(isScrolledUnderBar ? .visible : .hidden, for: .navigationBar)
            .toolbar { bar }
        }
        .onChange(of: flow.step) { _, step in
            nameIsFocused = step == .name
            if step != .name { AccessibilityNotification.ScreenChanged().post() }
        }
    }

    // MARK: - Chrome

    @ToolbarContentBuilder
    private var bar: some ToolbarContent {
        if !flow.isFirst(showsComputer: showsComputer) {
            ToolbarItem(placement: .topBarLeading) {
                Button("Back", systemImage: "chevron.left") { move(forward: false) }
            }
        }
        ToolbarItem(placement: .topBarTrailing) {
            Button("Close", systemImage: "xmark", action: onClose)
        }
    }

    private var footer: some View {
        let position = flow.position(showsComputer: showsComputer)
        return VStack(spacing: AidenSpacing.m) {
            Text("Step \(position.index + 1) of \(position.count)")
                .aidenType(.footnote)
                .foregroundStyle(palette.secondary)
                .aidenValueTransition(Double(position.index))
            Button(action: primaryTapped) {
                Text(isLast ? "Create Bot" : "Continue")
                    .contentTransition(.opacity)
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
            .disabled(!canContinue)
        }
        // The count and the button rise over the keyboard as one.
        .geometryGroup()
    }

    private var stepTransition: AnyTransition {
        if reduceMotion { return .opacity }
        return .asymmetric(
            insertion: .move(edge: movesForward ? .trailing : .leading).combined(with: .opacity),
            removal: .move(edge: movesForward ? .leading : .trailing).combined(with: .opacity)
        )
    }

    private func primaryTapped() {
        guard canContinue else { return }
        if isLast {
            onCreate()
        } else {
            move(forward: true)
        }
    }

    private func move(forward: Bool) {
        movesForward = forward
        withAidenMotion(.change, reduceMotion: reduceMotion) {
            if forward {
                _ = flow.advance(showsComputer: showsComputer)
            } else {
                _ = flow.back(showsComputer: showsComputer)
            }
            scroll.scrollTo(edge: .top)
        }
    }

    // MARK: - The Bot

    /// Large while its look is chosen, small over the other questions.
    private var bot: some View {
        let hero = min(heroSize, 160)
        let scale: CGFloat = flow.step == .look ? 1 : 0.6
        return AidenBotSemanticAvatarView(avatar: .recipe(avatar), name: name, size: hero, isDecorative: true)
            .id("\(avatar.shape.rawValue)-\(avatar.color.rawValue)")
            .transition(reduceMotion ? .opacity : .scale(scale: 0.85).combined(with: .opacity))
            .aidenAnimation(.change, value: avatar)
            .scaleEffect(scale)
            .frame(width: hero * scale, height: hero * scale)
    }

    // MARK: - Questions

    @ViewBuilder
    private var question: some View {
        switch flow.step {
        case .look: look
        case .name: nameField
        case .computer where showsComputer: computers
        case .computer, .connections: connections
        }
    }

    private var look: some View {
        VStack(spacing: AidenSpacing.xl) {
            heading(AidenBotHatchCopy.title(name: name), detail: AidenBotHatchCopy.intro)
            AidenBotLookPicker(selection: $avatar)
        }
    }

    private var nameField: some View {
        VStack(spacing: AidenSpacing.xl) {
            heading(AidenBotHatchCopy.nameTitle)
            AidenGroupedCard(footer: "\(AidenBotHatchCopy.nameFooter)") {
                AidenBotFieldRow("\(AidenBotHatchCopy.namePrompt)", text: $name)
                    .textInputAutocapitalization(.words)
                    .autocorrectionDisabled()
                    .submitLabel(.next)
                    .focused($nameIsFocused)
                    .onSubmit(primaryTapped)
            }
        }
    }

    private var computers: some View {
        VStack(spacing: AidenSpacing.xl) {
            heading(AidenBotHatchCopy.computerTitle)
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                AidenGroupedCard(footer: "\(AidenBotHatchCopy.computerFooter)") {
                    ForEach(picker.machines) { machine in
                        AidenRadioListRow(
                            title: "\(machine.name)",
                            subtitle: machine.detail.map { "\($0)" },
                            isSelected: picker.target?.instanceId == machine.id,
                            isEnabled: machine.canBePicked && canHost(machine.id)
                        ) {
                            withAidenMotion(.choose, reduceMotion: reduceMotion) { _ = picker.pick(machine.id) }
                        }
                    }
                }
                if let refusal = picker.refusalMessage { AidenBotPageNote(refusal, tone: .danger) }
            }
        }
    }

    private var connections: some View {
        VStack(spacing: AidenSpacing.xl) {
            heading(AidenBotHatchCopy.connectionsTitle)
            if let catalog {
                let items = AidenBotHatchCopy.canUse(catalog)
                let shown = showsEverything ? items : Array(items.prefix(Self.fewItems))
                VStack(alignment: .leading, spacing: AidenSpacing.s) {
                    if items.isEmpty {
                        AidenBotPageNote(AidenBotHatchCopy.nothingYet)
                    } else {
                        AidenGroupedCard {
                            ForEach(shown) { item in AidenSettingsRow(title: "\(item.title)") }
                            if shown.count < items.count {
                                AidenSettingsRow(title: "Show all", accessory: .value("\(items.count)"), action: {
                                    withAidenMotion(.change, reduceMotion: reduceMotion) { showsEverything = true }
                                })
                            }
                        }
                    }
                    if needsModel {
                        AidenBotPageNote(AidenBotHatchCopy.needsModel, tone: .warning)
                    } else {
                        AidenBotPageNote(AidenBotHatchCopy.fullAccess)
                    }
                    AidenBotPageNote(AidenBotHatchCopy.connectLater)
                }
                .transition(.opacity)
            } else if let catalogError {
                VStack(spacing: AidenSpacing.m) {
                    AidenBotPageNote(catalogError, tone: .danger)
                    AidenBotPageNote(AidenBotHatchCopy.fullAccess)
                    Button("Try Again", action: onRetryCatalog)
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                }
                .transition(.opacity)
            } else {
                AidenBotRowsSkeleton(label: "Loading what it can use")
                    .transition(.opacity)
            }
        }
        .aidenAnimation(.fade, value: catalog?.revision)
    }

    private func heading(_ title: String, detail: String? = nil) -> some View {
        VStack(spacing: AidenSpacing.s) {
            Text(verbatim: title)
                .aidenType(.pageTitle)
                .foregroundStyle(palette.foreground)
                .accessibilityAddTraits(.isHeader)
            if let detail {
                Text(verbatim: detail)
                    .aidenType(.control)
                    .foregroundStyle(AidenBotTint.secondaryText(on: washHex, palette: palette))
            }
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity)
    }
}
