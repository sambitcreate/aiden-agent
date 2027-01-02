import SwiftUI

/// A workspace the next chat makes for itself, and what Aiden may do there.
struct AidenNewWorkspaceChoice: Equatable, Sendable {
    enum Kind: Equatable, Sendable {
        /// A reusable workspace.
        case named(String)
        /// An isolated workspace Aiden can clean up later.
        case scratch
    }

    var kind: Kind
    var permission: AidenWorkspacePermission
}

/// Where a new chat starts on its computer, in the folder pill's words.
struct AidenNewChatPlace: Equatable {
    let symbol: String
    let title: String
    /// The branch, or what kind of place it is.
    let detail: String?

    static let justChat = Self(symbol: "bubble.left", title: AidenNewChatPlaceCopy.justChat, detail: nil)

    static func resolve(
        folder: AidenWorkspace?,
        newWorkspace: AidenNewWorkspaceChoice?,
        worktrees: AidenHomeWorktreeOptions?
    ) -> Self {
        switch newWorkspace?.kind {
        case .named(let name):
            return Self(symbol: "folder.badge.plus", title: name, detail: newWorkspace?.permission.chipTitle)
        case .scratch:
            return Self(symbol: "square.stack", title: AidenNewChatPlaceCopy.scratch, detail: newWorkspace?.permission.chipTitle)
        case nil:
            break
        }
        guard let folder else { return .justChat }
        return Self(
            symbol: "folder",
            title: worktrees?.workspacePillTitle ?? folder.name,
            detail: worktrees?.pillTitle
        )
    }

    var spoken: String { [title, detail].compactMap(\.self).joined(separator: ", ") }
}

enum AidenNewChatPlaceCopy {
    static let justChat = String(localized: "Just chat")
    static let justChatDetail = String(localized: "Work without a folder")
    static let scratch = String(localized: "Scratch")
}

/// The checkouts each computer has said a repository has, by folder.
@MainActor
@Observable
final class AidenNewChatWorktrees {
    private struct Key: Hashable {
        let instanceId: String
        let folderId: String
    }

    private var lists: [Key: [AidenGitWorktree]] = [:]

    func options(
        for folder: AidenWorkspace?,
        on instanceId: String?,
        startsInNewWorktree: Bool,
        using flow: AidenNewWorkChatFlow
    ) -> AidenHomeWorktreeOptions? {
        guard let folder, let instanceId else { return nil }
        return AidenHomeWorktreeOptions.resolve(
            selected: folder,
            folders: flow.homeFolders(on: instanceId),
            remoteWorktrees: lists[Key(instanceId: instanceId, folderId: folder.id)],
            offersNewWorktree: { flow.homeOffersNewWorktree(in: $0, on: instanceId) },
            startsInNewWorktree: startsInNewWorktree
        )
    }

    /// Asks each time the composer opens on a folder, since another worktree
    /// may have been made. Until there's an answer, the last one or the
    /// checkouts the phone already lists as folders stand in.
    func load(for folder: AidenWorkspace?, on instanceId: String?, using flow: AidenNewWorkChatFlow) async {
        guard let folder, let instanceId,
              AidenHomeWorktreeOptions.isGitWorkspace(
                  folder, offersNewWorktree: flow.homeOffersNewWorktree(in: folder.id, on: instanceId)
              ),
              let list = await flow.homeGitWorktrees(for: folder.id, on: instanceId), !Task.isCancelled else { return }
        for id in [folder.id] + list.map(\.id) {
            lists[Key(instanceId: instanceId, folderId: id)] = list
        }
    }
}

/// Resolves the Git checkouts a new chat can start in from the chosen folder,
/// the folders the phone knows, and the computer's own list.
struct AidenHomeWorktreeOptions: Equatable {
    let selectedId: String
    let primary: AidenGitWorktree?
    let existingWorktrees: [AidenGitWorktree]
    let canCreateNewWorktree: Bool
    let startsInNewWorktree: Bool
    let workspacePillTitle: String
    let pillTitle: String

    /// How many checkouts the folder pill's menu shows before "All worktrees…".
    static let menuLimit = 5

    /// The main checkout, then every other, with the chosen one near the top.
    var checkouts: [AidenGitWorktree] {
        let others = existingWorktrees.filter { $0.id == selectedId } + existingWorktrees.filter { $0.id != selectedId }
        return [primary].compactMap(\.self) + others
    }

    /// Something besides the checkout it's on.
    var offersAChoice: Bool { canCreateNewWorktree || checkouts.count > 1 }

    static func isGitWorkspace(_ workspace: AidenWorkspace, offersNewWorktree: Bool) -> Bool {
        if workspace.git?.isRepo == false { return false }
        return workspace.git?.isRepo == true
            || workspace.isManagedWorktree
            || workspace.branchName != nil
            || workspace.git?.branch != nil
            || offersNewWorktree
    }

    static func resolve(
        selected: AidenWorkspace,
        folders: [AidenWorkspace],
        remoteWorktrees: [AidenGitWorktree]?,
        offersNewWorktree: (String) -> Bool,
        startsInNewWorktree: Bool
    ) -> Self? {
        let selectedOffersNew = offersNewWorktree(selected.id)
        guard isGitWorkspace(selected, offersNewWorktree: selectedOffersNew) else { return nil }

        let folderIDs = Set(folders.map(\.id))
        let registeredRemote = remoteWorktrees?.filter { folderIDs.isEmpty || folderIDs.contains($0.id) }

        let primary: AidenGitWorktree? = {
            if let remotePrimary = registeredRemote?.first(where: { !$0.managed }) {
                return remotePrimary
            }
            if !selected.isManagedWorktree {
                return AidenGitWorktree(
                    id: selected.id,
                    name: selected.name,
                    branch: selected.branchName ?? selected.git?.branch ?? "",
                    managed: false
                )
            }
            if let repo = selected.repositoryName,
               let sibling = folders.first(where: { !$0.isManagedWorktree && ($0.repositoryName == repo || $0.name == repo) }) {
                return AidenGitWorktree(
                    id: sibling.id,
                    name: sibling.name,
                    branch: sibling.branchName ?? sibling.git?.branch ?? "",
                    managed: false
                )
            }
            return nil
        }()

        let existingWorktrees: [AidenGitWorktree] = {
            if let registeredRemote {
                return registeredRemote.filter { $0.id != primary?.id }
            }
            let repoKey = selected.repositoryName ?? (!selected.isManagedWorktree ? selected.name : nil)
            var result = folders.compactMap { folder -> AidenGitWorktree? in
                guard folder.isManagedWorktree else { return nil }
                if folder.id == selected.id {
                    return AidenGitWorktree(
                        id: folder.id,
                        name: folder.name,
                        branch: folder.branchName ?? folder.git?.branch ?? "",
                        managed: true
                    )
                }
                guard let repoKey,
                      folder.repositoryName == repoKey else { return nil }
                return AidenGitWorktree(
                    id: folder.id,
                    name: folder.name,
                    branch: folder.branchName ?? folder.git?.branch ?? "",
                    managed: true
                )
            }
            if selected.isManagedWorktree && !result.contains(where: { $0.id == selected.id }) {
                result.insert(
                    AidenGitWorktree(
                        id: selected.id,
                        name: selected.name,
                        branch: selected.branchName ?? selected.git?.branch ?? "",
                        managed: true
                    ),
                    at: 0
                )
            }
            return result
        }()

        let newWorktreeBaseId = primary?.id ?? selected.id
        let canCreateNewWorktree = offersNewWorktree(newWorktreeBaseId)
        let activeNewWorktree = startsInNewWorktree && canCreateNewWorktree

        let workspacePillTitle: String = {
            if selected.isManagedWorktree {
                return primary?.name ?? selected.repositoryName ?? selected.name
            }
            return selected.name
        }()

        let pillTitle: String = {
            if activeNewWorktree {
                return AidenNewWorktreeCopy.toggle
            }
            if selected.isManagedWorktree {
                return selected.branchName ?? selected.git?.branch ?? selected.name
            }
            if let branch = selected.branchName ?? selected.git?.branch, !branch.isEmpty {
                return branch
            }
            if let primaryBranch = primary?.branch, !primaryBranch.isEmpty {
                return primaryBranch
            }
            return String(localized: "Main")
        }()

        return Self(
            selectedId: selected.id,
            primary: primary,
            existingWorktrees: existingWorktrees,
            canCreateNewWorktree: canCreateNewWorktree,
            startsInNewWorktree: activeNewWorktree,
            workspacePillTitle: workspacePillTitle,
            pillTitle: pillTitle
        )
    }

    /// Case-insensitive folder filter for the folder list.
    static func matchingFolders(_ folders: [AidenWorkspace], query: String) -> [AidenWorkspace] {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return folders }
        return folders.filter { folder in
            folder.name.localizedCaseInsensitiveContains(trimmed)
                || (folder.repositoryName?.localizedCaseInsensitiveContains(trimmed) == true)
                || (folder.branchName?.localizedCaseInsensitiveContains(trimmed) == true)
                || (folder.git?.branch?.localizedCaseInsensitiveContains(trimmed) == true)
        }
    }

    static func matchesJustChat(query: String) -> Bool {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return true }
        return AidenNewChatPlaceCopy.justChat.localizedCaseInsensitiveContains(trimmed)
            || AidenNewChatPlaceCopy.justChatDetail.localizedCaseInsensitiveContains(trimmed)
    }
}
