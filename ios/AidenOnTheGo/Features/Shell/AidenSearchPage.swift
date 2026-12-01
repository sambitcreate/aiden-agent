import SwiftUI

/// Search (concept 14), opened from the drawer's search entry: a back button
/// and a filled field, the scope bar, then what matched by title. It lies over
/// the whole drawer cover; Back returns to the drawer with the query kept.
struct AidenSearchPage: View {
    /// The shell's, so the query, scope and what was found outlive the page.
    let model: AidenSearchModel
    let inboxStore: AidenUnifiedInboxStore
    let coordinator: AidenRemoteCoordinator
    /// Opens a result. The shell closes the page and the drawer.
    let onOpen: (AidenAppRoute) -> Void
    let onBack: () -> Void

    /// All, Chats and Bots. Files waits on a file index on the computers.
    static let scopes: [AidenSearchScope] = [.all, .chats, .bots]

    @Environment(\.aidenPalette) private var palette
    @FocusState private var fieldIsFocused: Bool

    var body: some View {
        @Bindable var model = model
        VStack(alignment: .leading, spacing: AidenSpacing.m) {
            HStack(spacing: AidenSpacing.s) {
                Button(action: onBack) {
                    Label("Back", systemImage: "chevron.left")
                }
                .buttonStyle(AidenSearchRoundButtonStyle())
                .accessibilityIdentifier("aiden.search.back")
                field(query: $model.query)
            }
            .padding(.horizontal, AidenSpacing.l)
            AidenSearchScopeBar(selection: $model.scope, scopes: Self.scopes)
                .padding(.horizontal, AidenSpacing.l)
            Group {
                if model.hasQuery {
                    AidenSearchResultsView(
                        model: model,
                        inboxStore: inboxStore,
                        coordinator: coordinator,
                        searchIsFocused: $fieldIsFocused,
                        onOpen: onOpen
                    )
                } else {
                    // Nothing typed: the page waits for the field, not a list.
                    Color.clear
                        .contentShape(Rectangle())
                        .onTapGesture { fieldIsFocused = false }
                        .accessibilityHidden(true)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .padding(.top, AidenSpacing.s)
        .frame(maxWidth: 640)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // The canvas, as the list's headings and card ground are, so the
        // headings sit on the page rather than on a band of their own.
        .background(palette.canvas.ignoresSafeArea())
        .foregroundStyle(palette.foreground)
        // A new query or scope asks again; the model drops an older answer.
        .task(id: RunKey(query: model.trimmedQuery, scope: model.scope)) { await model.run() }
        .task {
            // After the first frame, so the keyboard comes up with the page.
            await Task.yield()
            fieldIsFocused = true
        }
        .accessibilityElement(children: .contain)
        .accessibilityAddTraits(.isModal)
        .accessibilityAction(.escape, onBack)
    }

    private struct RunKey: Equatable {
        let query: String
        let scope: AidenSearchScope
    }

    /// A filled capsule. Focus shows in its caret, not a ring.
    private func field(query: Binding<String>) -> some View {
        HStack(spacing: AidenSpacing.s) {
            Image(systemName: "magnifyingglass")
                .font(.body)
                .foregroundStyle(palette.secondary)
                .accessibilityHidden(true)
            TextField(text: query, prompt: Text("Search").foregroundStyle(palette.secondary)) {
                Text("Search chats and Bots")
            }
            .accessibilityLabel("Search chats and Bots")
            .textFieldStyle(.plain)
            .focused($fieldIsFocused)
            .submitLabel(.search)
            .autocorrectionDisabled()
            .frame(maxWidth: .infinity, minHeight: 44)
            if !query.wrappedValue.isEmpty {
                Button {
                    query.wrappedValue = ""
                    fieldIsFocused = true
                } label: {
                    Label("Clear search", systemImage: "xmark")
                        .labelStyle(.iconOnly)
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(palette.secondary)
                        .frame(width: 44, height: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .padding(.trailing, -AidenSpacing.m)
            }
        }
        .padding(.horizontal, AidenSpacing.l)
        .frame(minHeight: AidenSearchPageMetrics.height)
        .background(Capsule().fill(palette.foreground.opacity(0.06)))
        .contentShape(Capsule())
        .onTapGesture { fieldIsFocused = true }
    }
}

private enum AidenSearchPageMetrics {
    static let height: CGFloat = 48
}

/// The page's round Back button: raised, on a soft shadow, as the drawer's
/// Settings button is. The whole circle takes the tap.
private struct AidenSearchRoundButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        Round(configuration: configuration)
    }

    private struct Round: View {
        let configuration: Configuration
        @Environment(\.aidenPalette) private var palette
        @Environment(\.aidenReduceMotion) private var reduceMotion

        var body: some View {
            configuration.label
                .labelStyle(.iconOnly)
                .font(.body.weight(.semibold))
                .foregroundStyle(palette.foreground)
                .frame(width: AidenSearchPageMetrics.height, height: AidenSearchPageMetrics.height)
                .background {
                    Circle()
                        .fill(palette.raised)
                        .shadow(color: palette.foreground.opacity(0.08), radius: 5, y: 2)
                }
                .contentShape(Circle())
                .opacity(configuration.isPressed ? 0.6 : 1)
                .scaleEffect(configuration.isPressed && !reduceMotion ? 0.94 : 1)
                .animation(reduceMotion ? nil : .snappy(duration: 0.2), value: configuration.isPressed)
        }
    }
}
