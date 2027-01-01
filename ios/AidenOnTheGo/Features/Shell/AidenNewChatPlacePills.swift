import SwiftUI

/// The list a pill's menu opens when its few choices aren't enough.
enum AidenNewChatPlaceList: String, Identifiable {
    case computers, folders, worktrees
    var id: Self { self }
}

/// Which computer and which folder the next chat starts in, as two glass pills
/// over a new-chat composer. Each opens a short menu with the full list last.
struct AidenNewChatPlacePills: View {
    let flow: AidenNewWorkChatFlow
    let model: AidenNewChatComposerModel
    let picker: AidenNewWorkPicker
    /// One over the other, for a place beside the composer.
    var isColumn = false
    let onShowAll: (AidenNewChatPlaceList) -> Void

    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let layout = isColumn || dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: isColumn ? .trailing : .leading, spacing: AidenSpacing.xs))
            : AnyLayout(HStackLayout(spacing: AidenSpacing.xs))
        layout {
            if picker.showsPicker { computerMenu }
            folderMenu
        }
        .padding(.horizontal, -AidenNewChatPillLabel.reach)
    }

    // MARK: Computer

    private var computerMenu: some View {
        let picked = picker.pickedMachine
        let isConnected = flow.isConnected(picked?.id)
        return Menu {
            ForEach(picker.machines) { machine in
                // Only a toggle keeps the line under its name while disabled.
                Toggle(isOn: Binding(
                    get: { picker.target?.instanceId == machine.id },
                    set: { if $0 { model.pick(machine.id, on: picker) } }
                )) {
                    Label { Text(verbatim: machine.label.name) } icon: { Image(systemName: "laptopcomputer") }
                    if let detail = machine.detail { Text(verbatim: detail) }
                }
                .disabled(!machine.canBePicked)
                .accessibilityIdentifier("home.composer.computer.\(machine.id)")
            }
            Divider()
            Button("All computers…", systemImage: "ellipsis") { onShowAll(.computers) }
        } label: {
            AidenNewChatPillLabel(
                symbol: "laptopcomputer",
                title: picked?.label.name ?? String(localized: "Computer"),
                detail: nil,
                isConnected: isConnected
            )
        }
        .buttonStyle(.plain)
        .aidenPlacePill(following: [picked?.label.name])
        .accessibilityLabel("Computer")
        .accessibilityValue([
            picked?.label.name,
            isConnected ? String(localized: "Connected") : picked?.refusal?.title,
        ].compactMap(\.self).joined(separator: ", "))
        .accessibilityHint("Chooses the computer this chat starts on.")
        .accessibilityIdentifier("home.composer.computer")
    }

    // MARK: Folder

    private var folderMenu: some View {
        let instanceId = picker.target?.instanceId
        let folder = model.sendFolder(on: instanceId, using: flow)
        let options = model.worktrees.options(
            for: folder, on: instanceId, startsInNewWorktree: model.startsInNewWorktree, using: flow
        )
        let place = AidenNewChatPlace.resolve(folder: folder, newWorkspace: model.newWorkspace, worktrees: options)
        let choices = flow.newChatChoices(on: instanceId, keeping: folder?.id)
        return Menu {
            if let instanceId {
                if choices.home != nil {
                    choice(AidenNewChatPlaceCopy.justChat, "bubble.left", isOn: folder == nil && model.newWorkspace == nil) {
                        model.choose(folder: nil, on: instanceId)
                    }
                }
                ForEach(choices.recents) { recent in
                    choice(recent.name, "folder", isOn: folder?.id == recent.id) {
                        model.choose(folder: recent.id, on: instanceId)
                    }
                }
                if let options, options.offersAChoice {
                    Divider()
                    worktreeMenu(options, on: instanceId)
                }
                if let newWorkspace = model.newWorkspace {
                    Divider()
                    Picker("Permission", selection: Binding(
                        get: { newWorkspace.permission },
                        set: { model.makeWorkspace(newWorkspace.kind, permission: $0) }
                    )) {
                        ForEach(AidenWorkspacePermission.allCases, id: \.self) { Text($0.title).tag($0) }
                    }
                    .pickerStyle(.menu)
                }
                Divider()
            }
            Button("All folders…", systemImage: "ellipsis") { onShowAll(.folders) }
        } label: {
            AidenNewChatPillLabel(symbol: place.symbol, title: place.title, detail: place.detail)
        }
        .buttonStyle(.plain)
        .aidenPlacePill(following: [place.title, place.detail])
        .accessibilityLabel("Folder")
        .accessibilityValue(place.spoken)
        .accessibilityHint("Chooses the folder this chat starts in.")
        .accessibilityIdentifier("home.composer.environment")
    }

    private func worktreeMenu(_ options: AidenHomeWorktreeOptions, on instanceId: String) -> some View {
        let checkouts = options.checkouts
        let shown = checkouts.prefix(AidenHomeWorktreeOptions.menuLimit)
        return Menu("Branch or worktree", systemImage: "arrow.triangle.branch") {
            ForEach(shown) { checkout in
                choice(
                    checkout.branch.isEmpty ? checkout.name : checkout.branch,
                    checkout.managed ? "arrow.triangle.branch" : "folder",
                    isOn: !options.startsInNewWorktree && options.selectedId == checkout.id
                ) {
                    model.choose(folder: checkout.id, on: instanceId)
                }
            }
            if options.canCreateNewWorktree {
                Divider()
                choice(AidenNewWorktreeCopy.toggle, "plus", isOn: options.startsInNewWorktree) {
                    model.chooseNewWorktree(of: options.primary?.id, on: instanceId)
                }
            }
            if checkouts.count > shown.count {
                Divider()
                Button("All worktrees…", systemImage: "ellipsis") { onShowAll(.worktrees) }
            }
        }
    }

    private func choice(
        _ title: String, _ symbol: String, isOn: Bool, choose: @escaping () -> Void
    ) -> some View {
        Toggle(isOn: Binding(get: { isOn }, set: { _ in choose() })) {
            Label { Text(verbatim: title) } icon: { Image(systemName: symbol) }
        }
    }
}

/// A pill's face: a glyph, the name, and a quieter second part. A new name
/// takes the old one's place where it stands.
private struct AidenNewChatPillLabel: View {
    let symbol: String
    let title: String
    let detail: String?
    var isConnected = false

    /// How far a pill's target goes past its glass on each side.
    static let reach: CGFloat = 2

    @Environment(\.aidenPalette) private var palette
    @ScaledMetric(relativeTo: .subheadline) private var scaledDot: CGFloat = 6

    /// It stops growing before it reaches the top of its pill.
    private var dot: CGFloat { min(scaledDot, 9) }

    var body: some View {
        HStack(spacing: AidenSpacing.s) {
            Image(systemName: symbol)
                .symbolRenderingMode(.monochrome)
                .foregroundStyle(palette.foreground)
                .contentTransition(.opacity)
                .overlay(alignment: .topTrailing) { connectedMark(dot + 4).blendMode(.destinationOut) }
                .compositingGroup()
                .overlay(alignment: .topTrailing) { connectedMark(dot).foregroundStyle(palette.success) }
                .accessibilityHidden(true)
            HStack(spacing: 0) {
                Text(verbatim: title)
                    .foregroundStyle(palette.foreground)
                    .layoutPriority(1)
                if let detail {
                    Text(verbatim: " · \(detail)")
                        .foregroundStyle(palette.secondary)
                }
            }
            .lineLimit(1)
            .aidenValueTransition()
        }
        .aidenType(.control)
        .padding(.leading, AidenSpacing.m + Self.reach)
        .padding(.trailing, AidenSpacing.l + Self.reach)
        .padding(.vertical, AidenSpacing.xs + Self.reach)
        .frame(minHeight: AidenSettingsTokens.minimumHitSize)
        .contentShape(Capsule())
        .aidenAnimation(.change, value: [title, detail])
        .aidenAnimation(.fade, value: isConnected)
    }

    /// Centred on the glyph's corner, which is cut away around it.
    private func connectedMark(_ size: CGFloat) -> some View {
        Circle()
            .frame(width: size, height: size)
            .offset(x: size / 2 - 3, y: 1 - size / 2)
            .opacity(isConnected ? 1 : 0)
    }
}

private extension View {
    /// The glass goes round the menu, not in its label: a menu draws its label
    /// in a view of its own, where glass shows and goes in one frame.
    func aidenPlacePill(following words: [String?]) -> some View {
        aidenChromeGlass(isInteractive: true, in: Capsule().inset(by: AidenNewChatPillLabel.reach))
            .aidenAnimation(.change, value: words)
    }
}
