import SwiftUI

/// What a drawer search result is.
enum AidenSearchResultKind: Sendable, CaseIterable {
    case chat, message, bot, workspace, file
}

/// The drawer search's scope bar: everything, or one kind of result. Search
/// lives only in the drawer, so this is the one place a scope is chosen.
enum AidenSearchScope: String, Sendable, CaseIterable, Identifiable {
    case all, chats, bots, files

    var id: String { rawValue }

    var title: LocalizedStringKey {
        switch self {
        case .all: "All"
        case .chats: "Chats"
        case .bots: "Bots"
        case .files: "Files"
        }
    }

    /// Whether a result of `kind` shows under this scope. Chats covers chat
    /// titles and the messages in them; Files covers files and the
    /// workspaces they live in.
    func includes(_ kind: AidenSearchResultKind) -> Bool {
        switch self {
        case .all: true
        case .chats: kind == .chat || kind == .message
        case .bots: kind == .bot
        case .files: kind == .file || kind == .workspace
        }
    }

    /// The results this scope shows, in their order.
    func filter<Result>(_ results: [Result], kind: (Result) -> AidenSearchResultKind) -> [Result] {
        results.filter { includes(kind($0)) }
    }
}

/// The scopes under the search field: the shared segmented control at ordinary
/// text sizes, scrolling horizontally at accessibility sizes so no button
/// truncates and the list keeps its height above the keyboard.
struct AidenSearchScopeBar: View {
    @Binding var selection: AidenSearchScope
    var scopes: [AidenSearchScope] = AidenSearchScope.allCases

    @Environment(\.aidenPalette) private var palette
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(AidenHapticCenter.self) private var haptics: AidenHapticCenter?
    @Namespace private var thumb

    var body: some View {
        if dynamicTypeSize.isAccessibilitySize {
            scrollingTrack
        } else {
            AidenPillSegmentedControl(
                selection: $selection,
                options: scopes,
                accessibilityLabel: "Search in",
                label: \.title
            )
        }
    }

    private var scrollingTrack: some View {
        let colors = AidenSegmentColors(palette, increasedContrast: contrast == .increased)
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 0) {
                ForEach(scopes) { scope in
                    let isSelected = scope == selection
                    Button {
                        guard !isSelected else { return }
                        haptics?.play(.selection)
                        selection = scope
                    } label: {
                        Text(scope.title)
                            .aidenType(.control)
                            .fontWeight(isSelected ? .semibold : .regular)
                            .foregroundStyle(Color(aidenHex: isSelected ? colors.selectedLabelHex : colors.labelHex))
                            .fixedSize()
                            .padding(.horizontal, AidenSpacing.l)
                            .frame(minHeight: AidenSettingsTokens.minimumHitSize - 2 * AidenSpacing.xs)
                            .background {
                                if isSelected {
                                    Capsule()
                                        .fill(Color(aidenHex: colors.thumbHex))
                                        .matchedGeometryEffect(id: "thumb", in: thumb)
                                }
                            }
                            .padding(AidenSpacing.xs)
                            .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(isSelected ? .isSelected : [])
                    .accessibilityAdjustableAction { direction in
                        let offset = direction == .increment ? 1 : direction == .decrement ? -1 : 0
                        guard offset != 0,
                              let next = AidenPillSegmentedControl.step(from: selection, by: offset, in: scopes),
                              next != selection else { return }
                        haptics?.play(.selection)
                        selection = next
                    }
                }
            }
            .background(
                Color(aidenHex: colors.trackHex),
                in: RoundedRectangle(cornerRadius: AidenSettingsTokens.minimumHitSize / 2, style: .continuous)
            )
            .aidenAnimation(.choose, value: selection)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Search in")
    }
}

#Preview("Search scope") {
    @Previewable @State var scope = AidenSearchScope.all
    AidenSearchScopeBar(selection: $scope).padding()
}
