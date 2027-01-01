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

/// The scopes under the search field, as `AidenChoicePill`s.
struct AidenSearchScopeBar: View {
    @Binding var selection: AidenSearchScope
    var scopes: [AidenSearchScope] = AidenSearchScope.allCases

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: AidenSpacing.xs) {
                ForEach(scopes) { scope in
                    AidenChoicePill(scope.title, isSelected: scope == selection) { selection = scope }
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
