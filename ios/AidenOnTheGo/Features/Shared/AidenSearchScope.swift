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

/// A row of scope capsules under the drawer's search field. The chosen scope
/// is the solid capsule; the rest are soft. Each is a 44pt button that
/// VoiceOver reads with the selected trait.
struct AidenSearchScopeBar: View {
    @Binding var selection: AidenSearchScope
    var scopes: [AidenSearchScope] = AidenSearchScope.allCases

    @Environment(\.aidenReduceMotion) private var reduceMotion

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: AidenSpacing.s) {
                ForEach(scopes) { scope in
                    let isSelected = scope == selection
                    Button {
                        withAnimation(reduceMotion ? nil : .snappy(duration: 0.18)) { selection = scope }
                    } label: {
                        Text(scope.title)
                    }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: isSelected ? .primary : .soft))
                    .accessibilityAddTraits(isSelected ? .isSelected : [])
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Search in")
    }
}

#Preview("Search scope") {
    @Previewable @State var scope = AidenSearchScope.all
    AidenSearchScopeBar(selection: $scope).padding()
}
