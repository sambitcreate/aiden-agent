import SwiftUI
import UIKit
import UserNotifications

/// Settings → Notifications: the iOS permission, which run alerts this iPhone
/// posts, and how much of a chat's words reach the Lock Screen.
struct AidenNotificationSettingsView: View {
    @Environment(\.openURL) private var openURL
    @Environment(\.scenePhase) private var scenePhase
    @AppStorage(AidenNotificationPreferences.defaultsKey) private var stored = Data()
    @State private var permission: AidenNotificationPermissionRow?

    private var preferences: AidenNotificationPreferences {
        (try? JSONDecoder().decode(AidenNotificationPreferences.self, from: stored)) ?? AidenNotificationPreferences()
    }

    private func binding(_ keyPath: WritableKeyPath<AidenNotificationPreferences, Bool>) -> Binding<Bool> {
        Binding(
            get: { preferences[keyPath: keyPath] },
            set: { newValue in
                var updated = preferences
                updated[keyPath: keyPath] = newValue
                if let data = try? JSONEncoder().encode(updated) { stored = data }
            }
        )
    }

    var body: some View {
        AidenLargeTitlePage("Notifications") {
            permissionCard
            AidenSettingsSection("Tell me when", footer: "Alerts come while you’re away from a chat and the app is still connected to your computer.") {
                toggle("A chat needs an answer", \.needsAnswer)
                toggle("A reply is ready", \.responseReady)
                toggle("A reply fails", \.runFailed)
                toggle("A Bot hands me a step", \.botNeedsMe)
            }
            AidenSettingsSection("Privacy", footer: "Message text shows the approval or question in an alert. Reply text adds the end of a reply to the Live Activity, only while message text is on. Quiet for the open chat skips alerts for the chat you’re looking at. Message text and replies stay on this iPhone.") {
                toggle("Show message text in alerts", \.showMessageText)
                toggle("Show reply text on Lock Screen", \.replyTextOnLockScreen)
                toggle("Quiet for the open chat", \.quietInOpenChat)
            }
        }
        .aidenAnimation(.change, value: permission)
        .task(id: scenePhase) {
            if scenePhase == .active { permission = await .current() }
        }
    }

    /// iOS's own answer. Off, the row is the button that changes it.
    private var permissionCard: some View {
        AidenGroupedCard(footer: isOff ? "Aiden can’t alert you about chats until notifications are on for this iPhone." : nil) {
            switch permission {
            case .on:
                AidenSettingsRow(title: "Allow notifications", accessory: .value("On"))
            case .off(canAsk: true):
                AidenSettingsRow(title: "Turn on notifications", action: { Task { await turnOn() } })
            case .off(canAsk: false):
                AidenSettingsRow(title: "Turn on in Settings", accessory: .chevron, action: openSettings)
            case nil:
                AidenSettingsRow(title: "Allow notifications") { AidenSettingsValueSkeleton() }
            }
        }
    }

    private var isOff: Bool {
        if case .off = permission { return true }
        return false
    }

    private func toggle(
        _ title: LocalizedStringKey,
        _ keyPath: WritableKeyPath<AidenNotificationPreferences, Bool>
    ) -> some View {
        AidenSettingsRow(title: title, accessory: .toggle(binding(keyPath)))
    }

    private func turnOn() async {
        UserDefaults.standard.set(true, forKey: AidenRunAlertNotifier.permissionRequestedKey)
        _ = await UNUserNotificationCenter.current().requestAlertAuthorization()
        permission = await .current()
    }

    private func openSettings() {
        guard let url = URL(string: UIApplication.openNotificationSettingsURLString) else { return }
        openURL(url)
    }
}
