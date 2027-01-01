import SwiftUI

// How a page says what a read or a tap came to, in place.

/// A read that came back with nothing: what didn't load, why, and one way to
/// ask again. It stands where the rows would be.
struct AidenLoadFailureLine: View {
    let title: LocalizedStringKey
    let reason: String?
    let retry: () async -> Void
    @Environment(\.aidenPalette) private var palette

    init(_ title: LocalizedStringKey, reason: String? = nil, retry: @escaping () async -> Void) {
        self.title = title
        self.reason = reason
        self.retry = retry
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Text(title)
                .aidenType(.control)
                .foregroundStyle(palette.foreground)
            if let reason {
                Text(verbatim: reason)
                    .aidenType(.footnote)
                    .foregroundStyle(palette.secondary)
            }
            Button {
                Task { await retry() }
            } label: {
                Text("Try again")
                    .aidenType(.control)
                    .fontWeight(.semibold)
                    .foregroundStyle(palette.foreground)
                    .frame(minHeight: AidenSettingsTokens.minimumHitSize)
                    .contentShape(Rectangle())
            }
            .buttonStyle(AidenPressStyle(scale: 1))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.top, AidenSpacing.s)
        .padding(.horizontal, AidenSettingsTokens.captionHPadding)
    }
}

/// A page's one solid button, whose words give way to a spinner in place.
struct AidenBusyButton: View {
    let title: LocalizedStringKey
    let isBusy: Bool
    let action: () -> Void

    init(_ title: LocalizedStringKey, isBusy: Bool, action: @escaping () -> Void) {
        self.title = title
        self.isBusy = isBusy
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            ZStack {
                Text(title).opacity(isBusy ? 0 : 1)
                if isBusy { ProgressView().controlSize(.small) }
            }
        }
        .buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
        .aidenAnimation(.fade, value: isBusy)
        .accessibilityLabel(Text(title))
    }
}

/// Why the computer said no, under what was asked for.
struct AidenRefusalText: View {
    let message: String
    @Environment(\.aidenPalette) private var palette
    @Environment(\.aidenReduceMotion) private var reduceMotion

    init(_ message: String) { self.message = message }

    var body: some View {
        Text(verbatim: message)
            .aidenType(.footnote)
            .foregroundStyle(palette.dangerText)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, AidenSettingsTokens.captionHPadding)
            .transition(.aidenArrive(reduceMotion: reduceMotion))
    }
}

/// The mark beside a row that is being read. Most answers come at once, so it
/// only shows when one is late, and its room is there from the start.
struct AidenLateSpinner: View {
    @Environment(\.aidenReduceMotion) private var reduceMotion
    @State private var isLate = false

    var body: some View {
        ProgressView()
            .controlSize(.small)
            .opacity(isLate ? 1 : 0)
            .task {
                try? await Task.sleep(for: .milliseconds(300))
                guard !Task.isCancelled else { return }
                withAidenMotion(.fade, reduceMotion: reduceMotion) { isLate = true }
            }
    }
}
