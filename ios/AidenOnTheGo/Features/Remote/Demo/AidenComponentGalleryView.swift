#if DEBUG
    import SwiftUI

    /// A Debug-only gallery of the shared components, one section per launch:
    /// `-AidenComponentGallery <section>`. Screenshots and lane reviews open a
    /// section without walking the app to the screen that will host it. Every
    /// control is live but answers only locally.
    struct AidenComponentGalleryView: View {
        enum Section: String, CaseIterable {
            case bots, chat, inbox, workspace, git, devices, voice, kit
        }

        static let launchArgument = "-AidenComponentGallery"

        static var isRequested: Bool { ProcessInfo.processInfo.arguments.contains(launchArgument) }

        /// The section named after the flag; Kit when the name is missing or unknown.
        static func requestedSection(in arguments: [String] = ProcessInfo.processInfo.arguments) -> Section {
            guard let flag = arguments.firstIndex(of: launchArgument), arguments.indices.contains(flag + 1) else {
                return .kit
            }
            return Section(rawValue: arguments[flag + 1]) ?? .kit
        }

        @State private var section = Self.requestedSection()

        var body: some View {
            NavigationStack {
                Group {
                    switch section {
                    case .bots: AidenGalleryBots()
                    case .chat: AidenGalleryChat()
                    case .inbox: AidenGalleryInbox()
                    case .workspace: AidenGalleryWorkspace()
                    case .git: AidenGalleryGit()
                    case .devices: AidenGalleryDevices()
                    case .voice: AidenGalleryVoice()
                    case .kit: AidenGalleryKit()
                    }
                }
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Menu {
                            Picker("Section", selection: $section) {
                                ForEach(Section.allCases, id: \.self) { Text($0.rawValue.capitalized).tag($0) }
                            }
                        } label: {
                            Label("Section", systemImage: "square.grid.2x2")
                        }
                    }
                }
            }
        }
    }

    // MARK: Sections

    private struct AidenGalleryBots: View {
        @State private var look = AidenBotAvatarRecipe(shape: .orb, color: .sky)

        var body: some View {
            ScrollView {
                VStack(spacing: AidenSpacing.xxl) {
                    AidenBotProfileHeader(
                        avatar: .recipe(look), name: "Relay", line: "Working on Release notes", state: .writing)
                    VStack(spacing: AidenSpacing.xxl) {
                        AidenBotActionTiles([
                            AidenBotActionTile(id: "chat", symbol: "bubble.left", title: "Chat", action: {}),
                            AidenBotActionTile(id: "memory", symbol: "sdcard", title: "Memory", badge: "3", action: {}),
                            AidenBotActionTile(id: "routines", symbol: "repeat", title: "Routines", action: {}),
                        ])
                        AidenBotCanUseCard(
                            items: [
                                AidenBotCapabilityItem(
                                    id: "mac", symbol: "desktopcomputer", title: "This Mac", access: .allowed),
                                AidenBotCapabilityItem(
                                    id: "shell", symbol: "terminal", title: "Shell commands", access: .asksFirst),
                                AidenBotCapabilityItem(id: "mail", symbol: "envelope", title: "Mail", access: .allowed),
                                AidenBotCapabilityItem(id: "web", symbol: "globe", title: "The web", access: .off),
                                AidenBotCapabilityItem(id: "files", symbol: "folder", title: "Files", access: .allowed),
                            ], onManage: {})
                        AidenSettingsSection("Look") {
                            AidenBotLookPicker(selection: $look, onMore: {})
                        }
                        AidenSettingsSection("Fleet Bots") {
                            ForEach(AidenDemoFleet.extraBots, id: \.id) { bot in
                                AidenSettingsRow(
                                    icon: "circle.fill",
                                    title: LocalizedStringKey(bot.name),
                                    subtitle: LocalizedStringKey(bot.purpose),
                                    accessory: .chip(
                                        LocalizedStringKey(bot.sessionState.rawValue),
                                        tone: bot.health == .ready ? .neutral : .warning)
                                )
                            }
                        }
                    }
                    .padding(.horizontal, AidenSpacing.l)
                }
                .padding(.bottom, AidenSpacing.xxxl)
            }
            .aidenGalleryBackground()
            .navigationTitle("Bots")
            .navigationBarTitleDisplayMode(.inline)
        }
    }

    private struct AidenGalleryChat: View {
        @State private var busy = false

        var body: some View {
            AidenLargeTitlePage("Chat") {
                AidenSettingsSection("Primary action") {
                    HStack(spacing: AidenSpacing.l) {
                        AidenComposerPrimaryAction(state: .send(isEnabled: true))
                        AidenComposerPrimaryAction(state: .send(isEnabled: false))
                        AidenComposerPrimaryAction(state: .stop(isEnabled: true))
                        AidenComposerPrimaryAction(state: .talk(isEnabled: true))
                        AidenComposerPrimaryAction(state: .recording)
                    }
                    .padding(AidenSpacing.l)
                }
                AidenInlineActionRow(
                    symbol: "checkmark.circle", text: "Saved a note to Relay's memory", actionTitle: "Undo", action: {})
                AidenRunChangesCard(
                    files: [
                        AidenRunChangedFile(path: "Sources/Upload/Uploader.swift", additions: 24, deletions: 6),
                        AidenRunChangedFile(path: "Tests/UploaderTests.swift", additions: 41, deletions: 0),
                        AidenRunChangedFile(path: "docs/release-notes.md", additions: 3, deletions: 1),
                        AidenRunChangedFile(path: "README.md", additions: 1, deletions: 1),
                    ],
                    isCommitting: busy,
                    onReview: {},
                    onCommit: { busy.toggle() }
                )
                AidenSummaryChipRow {
                    AidenSummaryChip(symbol: "folder", title: "Aiden Agent", action: {})
                    AidenSummaryChip(symbol: "arrow.triangle.branch", title: "feature/mobile")
                }
            }
        }
    }

    private struct AidenGalleryInbox: View {
        @State private var confirming = false

        var body: some View {
            AidenLargeTitlePage("Inbox") {
                AidenSuggestionCard(
                    symbol: "hand.raised",
                    title: "Relay wants to run npm run test:upload",
                    detail: "On Studio Mac · Aiden Agent",
                    actionTitle: "Allow",
                    onDismiss: {},
                    action: {}
                )
                AidenSuggestionCard(
                    symbol: "questionmark.bubble", title: "Courier asks which card to use", actionTitle: "Answer",
                    action: {})
                AidenSettingsSection("Loading") {
                    AidenSkeletonRow()
                    AidenSkeletonRow(titleWidth: 0.4)
                }
                Button("Delete chat") { confirming = true }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .softDanger, fullWidth: true))
            }
            .aidenConfirmOverlay(
                isPresented: confirming,
                onDismiss: { confirming = false },
                card: {
                    AidenConfirmCard(
                        title: "Delete this chat?",
                        message: "It's removed from Studio Mac too.",
                        confirmTitle: "Delete",
                        onCancel: { confirming = false },
                        onConfirm: { confirming = false }
                    )
                }
            )
        }
    }

    private struct AidenGalleryWorkspace: View {
        @State private var scope = AidenSearchScope.all
        @State private var tasks: [String: Bool] = ["brief": true, "report": false]

        var body: some View {
            AidenLargeTitlePage("Workspace", subtitle: "Aiden Agent · feature/mobile") {
                AidenSearchScopeBar(selection: $scope)
                AidenSettingsSection("Scheduled") {
                    AidenScheduledTaskRow(
                        name: "Morning brief", detail: "Next: tomorrow 8:00 AM",
                        status: .toggle(isOn: tasks["brief"] ?? false),
                        onOpen: {}, onToggle: { tasks["brief"] = $0 }
                    )
                    AidenScheduledTaskRow(
                        name: "Back up notes", detail: "Running now", status: .running, onOpen: {}, onToggle: { _ in })
                    AidenScheduledTaskRow(
                        name: "Triage new issues", detail: "Last run failed 2h ago",
                        status: .toggle(isOn: false, lastRunFailed: true), onOpen: {}, onToggle: { _ in })
                    AidenScheduledTaskRow(
                        name: "Weekly report", detail: "Off",
                        status: .toggle(isOn: tasks["report"] ?? false),
                        onOpen: {}, onToggle: { tasks["report"] = $0 }
                    )
                }
            }
        }
    }

    private struct AidenGalleryGit: View {
        @State private var included: Set<String> = ["Sources/Upload/Uploader.swift", "Tests/UploaderTests.swift"]
        @State private var message = ""

        var body: some View {
            AidenGitReviewScreen(
                branch: "feature/upload-retry",
                files: [
                    AidenGitReviewFile(
                        path: "Sources/Upload/Uploader.swift", change: .modified, additions: 24, deletions: 6),
                    AidenGitReviewFile(path: "Tests/UploaderTests.swift", change: .added, additions: 41, deletions: 0),
                    AidenGitReviewFile(path: "docs/old-notes.md", change: .deleted, additions: 0, deletions: 12),
                ],
                included: included,
                message: $message,
                onToggleFile: { file in
                    if included.contains(file.id) { included.remove(file.id) } else { included.insert(file.id) }
                },
                onCommit: {}
            )
        }
    }

    private struct AidenGalleryDevices: View {
        @State private var selected = "studio"
        @State private var hidden = false
        @State private var editing = false

        var body: some View {
            AidenLargeTitlePage("Computers") {
                AidenSettingsSection("Usage on") {
                    ForEach(Array(AidenDemoFleet.computers.enumerated()), id: \.element.id) { index, computer in
                        // A Mac wears its pixel device in a first-seen finish; a server
                        // or Bot computer keeps its glyph, as on the Run on sheet.
                        let finish = AidenMachineFinish.assignmentOrder[
                            index % AidenMachineFinish.assignmentOrder.count]
                        AidenRadioListRow(
                            icon: computer.kind == .mac ? nil : computer.kind.symbol,
                            machine: computer.kind == .mac
                                ? AidenMachineLook(kind: index == 0 ? .imac : .macbook, finish: finish) : nil,
                            title: LocalizedStringKey(computer.name),
                            subtitle: LocalizedStringKey(computer.power.title),
                            statusTone: computer.power.tone,
                            isSelected: selected == computer.id,
                            isEnabled: computer.power == .online,
                            action: { selected = computer.id }
                        )
                    }
                }
                AidenStatHero(value: "48,210", caption: "Tokens this week")
                AidenStatHero(value: "", caption: "Tokens on Build Server", isPlaceholder: true)
                Button("Edit Studio Mac") { editing = true }
                    .buttonStyle(AidenCapsuleButtonStyle(kind: .raised, fullWidth: true))
                AidenScanViewfinder()
                    .frame(maxWidth: 260)
                    .frame(maxWidth: .infinity)
            }
            .sheet(isPresented: $editing) {
                AidenMachineEditSheet(
                    name: "Studio Mac",
                    hiddenFromInbox: $hidden,
                    onSave: { _ in editing = false },
                    onForget: { editing = false },
                    onCancel: { editing = false }
                )
            }
        }
    }

    private struct AidenGalleryVoice: View {
        @State private var levels: [Float] = [0.1, 0.35, 0.8, 0.55, 0.25, 0.6, 0.9]

        var body: some View {
            AidenLargeTitlePage("Voice") {
                AidenSettingsSection("Listening") {
                    HStack(spacing: AidenSpacing.l) {
                        AidenComposerPrimaryAction(state: .recording)
                        AidenAudioLevelMeter(levels: levels, barCount: 7, maxHeight: 32)
                        Spacer()
                    }
                    .padding(AidenSpacing.l)
                }
                AidenSettingsSection("Silent") {
                    AidenAudioLevelMeter(levels: [])
                        .padding(AidenSpacing.l)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    private struct AidenGalleryKit: View {
        var body: some View {
            AidenLargeTitlePage("Kit", subtitle: "Shared pieces every lane builds on") {
                AidenStatHero(value: "1,284", caption: "Messages this month")
                AidenSettingsSection("Buttons") {
                    VStack(spacing: AidenSpacing.m) {
                        Button("Primary") {}.buttonStyle(AidenCapsuleButtonStyle(kind: .primary, fullWidth: true))
                        Button("Soft") {}.buttonStyle(AidenCapsuleButtonStyle(kind: .soft, fullWidth: true))
                        Button("Raised") {}.buttonStyle(AidenCapsuleButtonStyle(kind: .raised, fullWidth: true))
                        Button("Soft danger") {}.buttonStyle(
                            AidenCapsuleButtonStyle(kind: .softDanger, fullWidth: true))
                    }
                    .padding(AidenSpacing.l)
                }
                AidenSettingsSection("Chips") {
                    HStack(spacing: AidenSpacing.s) {
                        AidenStatusChip("Online", tone: .success)
                        AidenStatusChip("Asleep", tone: .warning)
                        AidenStatusChip("Failed", tone: .danger)
                    }
                    .padding(AidenSpacing.l)
                }
            }
        }
    }

    extension View {
        fileprivate func aidenGalleryBackground() -> some View {
            modifier(AidenGalleryBackground())
        }
    }

    private struct AidenGalleryBackground: ViewModifier {
        @Environment(\.aidenPalette) private var palette

        func body(content: Content) -> some View {
            content.background(AidenSettingsTokens.pageBackground(palette).ignoresSafeArea())
        }
    }
#endif
