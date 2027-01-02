import SwiftUI

/// The empty Bots home on a host advertising `bot-presets-v1`: New Bot, and the
/// starter Bots to begin from instead.
struct AidenBotMeetFirstBotView: View {
    let presets: [AidenBotPreset]
    let isBusy: Bool
    let canCreate: Bool
    let onUse: (AidenBotPreset) -> Void
    /// Revision 61: Open for a template that already made a Bot.
    let onOpen: (String) -> Void
    let onCreateOwn: () -> Void

    @Environment(\.aidenPalette) private var palette
    @State private var chosen: AidenBotPreset?

    var body: some View {
        VStack(spacing: AidenSpacing.xxxl) {
            AidenPlainNotice("Make your first Bot", message: "A Bot is a helper you can chat with anytime.") {
                Button("New Bot", action: onCreateOwn)
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .primary))
                    .disabled(isBusy || !canCreate)
            }
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                Text("Or start from a template")
                    .aidenType(.sectionCaption)
                    .foregroundStyle(palette.secondary)
                    .padding(.horizontal, AidenSpacing.xl)
                    .accessibilityAddTraits(.isHeader)
                ForEach(presets) { preset in
                    Button { chosen = preset } label: {
                        AidenBotTemplateLine(preset: preset, isLast: preset.id == presets.last?.id)
                    }
                    .buttonStyle(AidenTextRowButtonStyle())
                    .padding(.horizontal, AidenSpacing.m)
                    .accessibilityIdentifier("bot-template-\(preset.id)")
                }
            }
        }
        .padding(.top, AidenSpacing.xxxl)
        .sheet(item: $chosen) { preset in
            NavigationStack {
                AidenBotTemplatePage(
                    preset: preset,
                    isBusy: isBusy,
                    canCreate: canCreate,
                    onUse: {
                        chosen = nil
                        onUse(preset)
                    },
                    onOpen: { botID in
                        chosen = nil
                        onOpen(botID)
                    }
                )
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Close", systemImage: "xmark") { chosen = nil }
                    }
                }
            }
        }
    }
}

/// Revision 61 (`bot:templates`): the Mac's templates, one line each. A line
/// opens what the template does, with the one button that uses it.
struct AidenBotTemplatesView: View {
    let presets: [AidenBotPreset]
    let isBusy: Bool
    let canCreate: Bool
    let onUse: (AidenBotPreset) -> Void
    let onOpen: (String) -> Void

    @Environment(\.dismiss) private var dismiss
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(presets) { preset in
                        NavigationLink(value: preset.id) {
                            AidenBotTemplateLine(preset: preset, isLast: preset.id == presets.last?.id)
                        }
                        .buttonStyle(AidenTextRowButtonStyle())
                        .accessibilityIdentifier("bot-template-\(preset.id)")
                    }
                    AidenBotPageNote("A template gives a Bot its name, look and first instructions. You can change them later in Edit.")
                        .padding(.horizontal, AidenSpacing.xs)
                        .padding(.top, AidenSpacing.l)
                }
                .padding(.horizontal, AidenSpacing.m)
                .padding(.vertical, AidenSpacing.s)
                .frame(maxWidth: AidenSettingsTokens.readableWidth)
                .frame(maxWidth: .infinity)
            }
            .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
            .navigationTitle("Templates")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Close", systemImage: "xmark") { dismiss() }
                }
            }
            .navigationDestination(for: String.self) { id in
                if let preset = presets.first(where: { $0.id == id }) {
                    AidenBotTemplatePage(
                        preset: preset, isBusy: isBusy, canCreate: canCreate,
                        onUse: { onUse(preset) }, onOpen: onOpen
                    )
                }
            }
        }
    }
}

private struct AidenBotTemplateLine: View {
    let preset: AidenBotPreset
    let isLast: Bool

    @Environment(\.aidenPalette) private var palette
    @Environment(\.displayScale) private var displayScale

    var body: some View {
        HStack(spacing: AidenSpacing.m) {
            VStack(alignment: .leading, spacing: AidenSpacing.xs) {
                Text(verbatim: preset.name)
                    .aidenType(.rowTitle)
                    .foregroundStyle(palette.foreground)
                Text(verbatim: preset.subtitle)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            .multilineTextAlignment(.leading)
            .frame(maxWidth: .infinity, alignment: .leading)
            AidenDisclosureMark()
                .foregroundStyle(palette.secondary)
        }
        .padding(.vertical, AidenSpacing.m)
        .overlay(alignment: .bottom) {
            if !isLast {
                AidenSettingsTokens.separator(palette).frame(height: 1 / displayScale)
            }
        }
        .padding(.horizontal, AidenSpacing.s)
        .contentShape(Rectangle())
    }
}

/// What one template makes. One that already made a Bot opens that Bot instead
/// of making another.
private struct AidenBotTemplatePage: View {
    let preset: AidenBotPreset
    let isBusy: Bool
    let canCreate: Bool
    let onUse: () -> Void
    let onOpen: (String) -> Void

    @Environment(\.aidenPalette) private var palette
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @ScaledMetric(relativeTo: .title) private var faceSize: CGFloat = 96

    var body: some View {
        ScrollView {
            VStack(spacing: AidenSpacing.xl) {
                AidenBotSemanticAvatarView(
                    avatar: .recipe(preset.avatar), name: preset.name, size: min(faceSize, 140), isDecorative: true
                )
                VStack(spacing: AidenSpacing.s) {
                    Text(verbatim: preset.name)
                        .aidenType(.pageTitle)
                        .foregroundStyle(palette.foreground)
                        .accessibilityAddTraits(.isHeader)
                    Text(verbatim: preset.subtitle)
                        .aidenType(.control)
                        .foregroundStyle(palette.secondary)
                }
                .multilineTextAlignment(.center)
                if let sample = preset.template?.sample.first {
                    AidenSettingsSection("It might say") { words(sample) }
                }
                if !preset.suggestedConnections.isEmpty || preset.suggestedRoutine != nil {
                    AidenGroupedCard {
                        if !preset.suggestedConnections.isEmpty {
                            AidenSettingsRow(
                                title: "Works with",
                                subtitle: "\(preset.suggestedConnections.map(\.name).formatted(.list(type: .and)))"
                            )
                        }
                        if let routine = preset.suggestedRoutine {
                            AidenSettingsRow(title: "Suggested routine", subtitle: "\(routine.label)")
                        }
                    }
                }
            }
            .padding(.horizontal, AidenSpacing.l)
            .padding(.vertical, AidenSpacing.xl)
            .frame(maxWidth: AidenSettingsTokens.readableWidth)
            .frame(maxWidth: .infinity)
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        .navigationBarTitleDisplayMode(.inline)
        .aidenBottomActionBar {
            if let existing = preset.template?.existingBotId {
                Button("Open \(preset.name)") { onOpen(existing) }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
            } else {
                Button("Use Template") {
                    haptics?.play(.actionStarted)
                    onUse()
                }
                .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                .disabled(isBusy || !canCreate)
            }
        }
    }

    private func words(_ text: String) -> some View {
        Text(verbatim: text)
            .aidenType(.rowTitle)
            .foregroundStyle(palette.foreground)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, AidenSettingsTokens.rowHPadding)
            .padding(.vertical, AidenSpacing.l)
            .aidenSeparatorInset(hasIcon: false)
    }
}
