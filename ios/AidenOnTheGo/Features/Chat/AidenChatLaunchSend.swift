import Foundation

extension AidenChatViewModel {
    /// Uploads what came with a new chat's first message, then sends it. It
    /// goes only while the composer still holds exactly what was sent: words
    /// the person changed in the meantime stay theirs, and a file that didn't
    /// upload leaves the rest waiting here, with why.
    func deliver(_ launch: AidenLaunchSend) async {
        guard pendingAttachments.isEmpty else { return }
        if !launch.files.isEmpty {
            guard let uploading = stageAndUploadAttachments(launch.files.map(\.stageItem)) else {
                launchSend = launch
                return
            }
            await uploading.value
            guard pendingAttachments.count == launch.files.count else { return }
        }
        guard draft.trimmingCharacters(in: .whitespacesAndNewlines)
                == launch.prompt.trimmingCharacters(in: .whitespacesAndNewlines) else { return }
        isDeliveringLaunchSend = true
        defer { isDeliveringLaunchSend = false }
        await send()
    }
}
