import SwiftUI

// Rows Settings needs beyond the kit's: a row that pushes a page built in
// place, and a row that opens a menu of choices. Both draw the kit's row, so
// they line up with every other row in a grouped card.

/// A row that pushes `destination` on the current stack, for a page that
/// needs its own state rather than a route.
struct AidenSettingsLinkRow<Destination: View>: View {
    var icon: String?
    let title: LocalizedStringKey
    var value: String?
    @ViewBuilder let destination: () -> Destination

    var body: some View {
        NavigationLink {
            destination()
        } label: {
            AidenSettingsRow(icon: icon, title: title, accessory: value.map { .valueChevron("\($0)") } ?? .chevron)
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .aidenSeparatorInset(hasIcon: icon != nil)
    }
}

/// A row whose value is one of a few choices: tapping it opens the system
/// menu of them, with the chosen one checked. The value wraps under the
/// title at the accessibility sizes, as any row's does; a row whose long
/// title leaves its value no room sets `valueBelowTitle` to show it there at
/// every size rather than truncate it.
struct AidenSettingsMenuRow<Value: Hashable>: View {
    var icon: String?
    let title: LocalizedStringKey
    @Binding var selection: Value
    let options: [Value]
    let label: (Value) -> String
    var valueBelowTitle = false

    var body: some View {
        Menu {
            Picker(selection: $selection) {
                ForEach(options, id: \.self) { option in
                    Text(label(option)).tag(option)
                }
            } label: {
                Text(title)
            }
        } label: {
            if valueBelowTitle {
                AidenSettingsRow(icon: icon, title: title, subtitle: "\(label(selection))", accessory: .menu)
            } else {
                AidenSettingsRow(icon: icon, title: title, accessory: .valueMenu("\(label(selection))"))
            }
        }
        .buttonStyle(AidenSettingsRowButtonStyle())
        .aidenSeparatorInset(hasIcon: icon != nil)
    }
}

/// A row's value while its computer answers: a soft bar where the words go.
struct AidenSettingsValueSkeleton: View {
    @Environment(\.aidenPalette) private var palette

    var body: some View {
        Capsule()
            .fill(palette.foreground.opacity(0.08))
            .frame(width: 64, height: 10)
            .accessibilityHidden(true)
    }
}
