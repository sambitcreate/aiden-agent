import SwiftUI

/// Meet your Bot: a warm intro in the new Bot's colour, one card per step.
/// The look comes first, then its name, the computer it lives on (when
/// there is more than one) and what it can use. Create sends it off at once
/// and the Bots list shows it on its way.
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
    @ScaledMetric(relativeTo: .largeTitle) private var heroSize: CGFloat = 128
    @ScaledMetric(relativeTo: .title) private var stepAvatarSize: CGFloat = 72
    @State private var flow = AidenBotHatchFlow()
    @State private var movesForward = true
    @FocusState private var nameIsFocused: Bool

    private var showsComputer: Bool { picker.showsPicker || picker.refusalMessage != nil }
    private var nameIsValid: Bool { AidenBotHatchCopy.isValidName(name) }
    private var isLast: Bool { flow.isLast(showsComputer: showsComputer) }
    private var canContinue: Bool {
        flow.canContinue(showsComputer: showsComputer, nameIsValid: nameIsValid, machineCanStart: picker.canStart)
            && (!isLast || canCreate)
    }

    private var stepAnimation: Animation {
        reduceMotion ? .easeOut(duration: 0.15) : .snappy(duration: 0.3)
    }

    var body: some View {
        VStack(spacing: 0) {
            topBar
            ScrollView {
                card
                    .id(flow.step)
                    .transition(stepTransition)
                    .frame(maxWidth: AidenSettingsTokens.readableWidth)
                    .frame(maxWidth: .infinity)
                    .padding(.horizontal, AidenSpacing.l)
                    .padding(.bottom, AidenSpacing.xl)
            }
            .scrollBounceBehavior(.basedOnSize)
            .scrollDismissesKeyboard(.interactively)
        }
        .background(background)
        .aidenBottomActionBar { footer }
        .onChange(of: flow.step) { _, step in
            nameIsFocused = step == .name
        }
    }

    // MARK: - Chrome

    private var background: some View {
        let wash = Color(aidenHex: AidenBotTint.washHex(avatar.color, palette: palette, isDark: colorScheme == .dark))
        return LinearGradient(
            colors: [wash, AidenSettingsTokens.pageBackground(palette)], startPoint: .top, endPoint: .bottom
        )
        .ignoresSafeArea()
        .animation(reduceMotion ? nil : .easeInOut(duration: 0.35), value: avatar)
        .accessibilityHidden(true)
    }

    private var topBar: some View {
        HStack(spacing: AidenSpacing.s) {
            circleButton(symbol: "xmark", label: "Close", action: onClose)
            if !flow.isFirst(showsComputer: showsComputer) {
                circleButton(symbol: "chevron.left", label: "Back") { move(forward: false) }
                    .transition(.opacity)
            }
            Spacer()
        }
        .padding(.horizontal, AidenSpacing.l)
        .padding(.vertical, AidenSpacing.s)
        .animation(stepAnimation, value: flow.step)
    }

    private func circleButton(symbol: String, label: LocalizedStringKey, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.body.weight(.semibold))
                .foregroundStyle(palette.foreground)
                .frame(width: 44, height: 44)
                .background(AidenSettingsTokens.cardFill(palette), in: Circle())
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }

    private var footer: some View {
        let position = flow.position(showsComputer: showsComputer)
        return VStack(spacing: AidenSpacing.m) {
            HStack(spacing: AidenSpacing.s) {
                ForEach(0..<position.count, id: \.self) { index in
                    Circle()
                        .fill(index == position.index ? palette.foreground : palette.secondary.opacity(0.35))
                        .frame(width: 7, height: 7)
                }
            }
            .animation(stepAnimation, value: position.index)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text("Step \(position.index + 1) of \(position.count)"))
            Button(action: primaryTapped) {
                Text(isLast ? "Create Bot" : "Continue")
            }
            .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
            .disabled(!canContinue)
        }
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
        withAnimation(stepAnimation) {
            if forward {
                _ = flow.advance(showsComputer: showsComputer)
            } else {
                _ = flow.back(showsComputer: showsComputer)
            }
        }
    }

    // MARK: - Cards

    @ViewBuilder
    private var card: some View {
        switch flow.step {
        case .look: lookCard
        case .name: nameCard
        case .computer where showsComputer: computerCard
        case .computer, .connections: connectionsCard
        }
    }

    private var lookCard: some View {
        VStack(spacing: AidenSpacing.l) {
            VStack(spacing: AidenSpacing.s) {
                Text(AidenBotHatchCopy.bubble)
                    .aidenType(.rowTitle)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .multilineTextAlignment(.center)
                    .padding(.horizontal, AidenSpacing.l)
                    .padding(.vertical, AidenSpacing.s)
                    .background(AidenSettingsTokens.cardFill(palette), in: Capsule())
                Circle()
                    .fill(AidenSettingsTokens.cardFill(palette))
                    .frame(width: 10, height: 10)
                    .accessibilityHidden(true)
            }
            .accessibilityElement(children: .combine)
            AidenBotSemanticAvatarView(
                avatar: .recipe(avatar), name: name, size: min(heroSize, 200), isDecorative: true
            )
            .id("\(avatar.shape.rawValue)-\(avatar.color.rawValue)")
            .transition(reduceMotion ? .opacity : .scale(scale: 0.85).combined(with: .opacity))
            .animation(reduceMotion ? nil : .snappy(duration: 0.25), value: avatar)
            heading(AidenBotHatchCopy.title(name: name), detail: AidenBotHatchCopy.intro)
            AidenBotLookPicker(selection: $avatar)
        }
        .padding(.top, AidenSpacing.xl)
    }

    private var nameCard: some View {
        VStack(spacing: AidenSpacing.xl) {
            stepHeader(title: "What should it be called?")
            VStack(alignment: .leading, spacing: AidenSpacing.s) {
                TextField(AidenBotHatchCopy.namePrompt, text: $name)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                    .textInputAutocapitalization(.words)
                    .autocorrectionDisabled()
                    .submitLabel(.next)
                    .focused($nameIsFocused)
                    .onSubmit(primaryTapped)
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
                    .frame(minHeight: 56)
                    .background(
                        AidenSettingsTokens.cardFill(palette),
                        in: RoundedRectangle(cornerRadius: AidenRadius.card, style: .continuous))
                Text(AidenBotHatchCopy.nameFooter)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            }
        }
        .onAppear { nameIsFocused = true }
    }

    private var computerCard: some View {
        VStack(spacing: AidenSpacing.xl) {
            stepHeader(title: AidenBotHatchCopy.computerTitle)
            AidenGroupedCard(footer: "\(AidenBotHatchCopy.computerFooter)") {
                ForEach(picker.machines) { machine in
                    AidenRadioListRow(
                        machine: AidenMachineLook(kind: machine.label.kind, finish: machine.label.finish),
                        title: "\(machine.name)",
                        subtitle: machine.detail.map { "\($0)" },
                        statusTone: machine.isOffline ? .neutral : nil,
                        isSelected: picker.target?.instanceId == machine.id,
                        isEnabled: machine.canBePicked && canHost(machine.id)
                    ) {
                        withAnimation(reduceMotion ? nil : .snappy(duration: 0.2)) {
                            _ = picker.pick(machine.id)
                        }
                    }
                }
            }
            if let refusal = picker.refusalMessage {
                Label(refusal, systemImage: "exclamationmark.circle")
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            }
        }
    }

    private var connectionsCard: some View {
        VStack(spacing: AidenSpacing.xl) {
            stepHeader(title: AidenBotHatchCopy.connectionsTitle)
            if let catalog {
                let items = AidenBotHatchCopy.canUseItems(catalog)
                if items.isEmpty {
                    note(AidenBotHatchCopy.nothingYet)
                } else {
                    AidenBotCanUseCard(items: items, limit: items.count)
                }
                note(needsModel ? AidenBotHatchCopy.needsModel : AidenBotHatchCopy.fullAccess)
                note(AidenBotHatchCopy.connectLater)
            } else if let catalogError {
                VStack(spacing: AidenSpacing.m) {
                    note(catalogError)
                    Button("Try Again", action: onRetryCatalog)
                        .buttonStyle(AidenCapsuleButtonStyle(kind: .soft))
                }
                note(AidenBotHatchCopy.fullAccess)
            } else {
                skeleton
            }
        }
    }

    private var skeleton: some View {
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            AidenBotSkeletonBlock(width: 72, height: 12, radius: 6, reduceMotion: reduceMotion)
            AidenBotSkeletonBlock(width: nil, height: 156, radius: AidenRadius.card, reduceMotion: reduceMotion)
            AidenBotSkeletonBlock(width: 220, height: 12, radius: 6, reduceMotion: reduceMotion)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Loading what it can use")
    }

    // MARK: - Pieces

    /// The new Bot small, in its look, over the step's question.
    private func stepHeader(title: String) -> some View {
        VStack(spacing: AidenSpacing.m) {
            AidenBotSemanticAvatarView(
                avatar: .recipe(avatar), name: name, size: min(stepAvatarSize, 120), isDecorative: true)
            heading(title, detail: nil)
        }
        .padding(.top, AidenSpacing.xl)
    }

    private func heading(_ title: String, detail: String?) -> some View {
        VStack(spacing: AidenSpacing.s) {
            Text(verbatim: title)
                .aidenType(.statHero)
                .foregroundStyle(palette.foreground)
                .multilineTextAlignment(.center)
                .accessibilityAddTraits(.isHeader)
            if let detail {
                Text(detail)
                    .aidenType(.rowValue)
                    .foregroundStyle(palette.secondary)
                    .multilineTextAlignment(.center)
            }
        }
        .frame(maxWidth: .infinity)
    }

    private func note(_ text: String) -> some View {
        Text(text)
            .aidenType(.footnote)
            .foregroundStyle(palette.secondary)
            .multilineTextAlignment(.center)
            .frame(maxWidth: .infinity)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
    }
}
