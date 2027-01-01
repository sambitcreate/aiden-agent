import Foundation

extension AidenChatViewModel {
    // MARK: - Slice G composer power

    /// Skills require the negotiated grant in addition to the advertised
    /// feature; old servers hide the palette and sends stay ordinary text.
    var canUseSkills: Bool {
        guard !isReadOnlyFixture,
              ownerServer?.supportsChatSkills == true,
              let installation = ownerInstallation else {
            return false
        }
        return installation.hasNegotiatedAccess(to: .skillsInvoke)
    }

    /// Roster mentions reuse the negotiated progress read the subagent sheet
    /// already gates on.
    var canMentionAgents: Bool { canReadAgentRoster }

    /// File mentions ride the existing bounded file-index grants; bot chats
    /// use the bot-conversation index, workspace chats the workspace index.
    var canMentionFiles: Bool {
        guard !isReadOnlyFixture,
              let installation = ownerInstallation else {
            return false
        }
        return installation.hasNegotiatedAccess(to: .filesRead)
    }

    /// The active trailing `/query` or `@query` token, or nil while the draft
    /// tail is ordinary text. Skill triggers stay hidden during a run: stream
    /// inputs cannot carry a skill lease, so offering the palette mid-flight
    /// would imply the selection applies to the steer.
    var composerSuggestionQuery: AidenComposerSuggestionQuery? {
        guard let query = AidenComposerSuggestionQuery.parse(draft: draft) else { return nil }
        switch query.kind {
        case .skill: return canUseSkills && !isStreaming ? query : nil
        case .mention: return (canMentionAgents || canMentionFiles) ? query : nil
        }
    }

    /// Empty once the chat has moved to another workspace, until that one is read.
    var skillCatalog: [AidenRemoteSkillCatalogEntry] {
        loadedSkills?.workspaceId == chat.workspaceId ? loadedSkills?.entries ?? [] : []
    }

    var mentionFiles: [AidenWorkspaceFileEntry] {
        loadedMentionFiles?.workspaceId == chat.workspaceId ? loadedMentionFiles?.entries ?? [] : []
    }

    var composerSuggestions: [AidenComposerSuggestion] {
        guard let query = composerSuggestionQuery else { return [] }
        switch query.kind {
        case .skill:
            let matches = skillCatalog.filter { query.matches($0.name) }
            let ranked = matches.sorted { query.ranksBefore($0.name, $1.name) }
            return ranked.prefix(AidenComposerSuggestion.maximumVisibleRows).map { .skill($0) }
        case .mention:
            var rows: [AidenComposerSuggestion] = []
            if canMentionAgents {
                let agents = (agentRoster?.agents ?? mentionAgents ?? [])
                    .filter { query.matches($0.label) }
                    .sorted { query.ranksBefore($0.label, $1.label) }
                rows.append(contentsOf: agents.map { .agent($0) })
            }
            if canMentionFiles {
                let files = mentionFiles
                    .filter {
                        $0.kind == .file
                            && (query.matches($0.displayPath) || query.matches($0.name))
                    }
                    .sorted { query.ranksBefore($0.displayPath, $1.displayPath) }
                rows.append(contentsOf: files.map { .file($0) })
            }
            return Array(rows.prefix(AidenComposerSuggestion.maximumVisibleRows))
        }
    }

    /// Selects a palette skill, consuming the `/query` token. The lease is
    /// redeemed by the Mac at turn admission; the catalog row is never an
    /// authority by itself.
    func selectSkillSuggestion(_ entry: AidenRemoteSkillCatalogEntry) {
        guard entry.available,
              let query = composerSuggestionQuery, query.kind == .skill else { return }
        selectedSkill = entry
        draft.removeSubrange(query.tokenRange)
    }

    func clearSelectedSkill() {
        selectedSkill = nil
    }

    /// Replaces the trailing `@query` token with the chosen display text.
    /// Insertions are plain user text; the Mac assigns no client-side mention
    /// semantics beyond what the model already sees.
    func selectMentionSuggestion(_ suggestion: AidenComposerSuggestion) {
        guard let query = composerSuggestionQuery, query.kind == .mention else { return }
        let insertion: String
        switch suggestion {
        case .agent(let agent):
            insertion = "@\(agent.label) "
        case .file(let entry):
            insertion = "@\(entry.displayPath) "
        case .skill:
            return
        }
        draft.replaceSubrange(query.tokenRange, with: insertion)
    }

    /// Lazy per-open fetch: a trigger kind appearing for the first time kicks
    /// off its bounded read. Failures may retry on the next palette open; a
    /// completed read is reused for as long as the chat stays in its workspace.
    func prefetchComposerSuggestionData() {
        switch composerSuggestionQuery?.kind {
        case .skill:
            ensureSuggestions(.skills)
        case .mention:
            if canMentionAgents, agentRoster == nil { ensureSuggestions(.agents) }
            if canMentionFiles { ensureSuggestions(.files) }
        case nil:
            for source in AidenSuggestionSource.allCases {
                suggestionLoads[source, default: .init()].handle(.paletteClosed)
            }
        }
    }

    private func ensureSuggestions(_ source: AidenSuggestionSource) {
        guard let context = liveOwner else { return }
        // The agents are the chat's own, wherever it works.
        let workspaceId = source == .agents ? nil : chat.workspaceId
        for effect in suggestionLoads[source, default: .init()].handle(.wanted(UUID(), workspaceId: workspaceId)) {
            switch effect {
            case .read(let token):
                suggestionReads[source, default: .init()].start(token) { [weak self] in
                    await self?.readSuggestions(source, token: token, context: context)
                }
            }
        }
    }

    private func readSuggestions(
        _ source: AidenSuggestionSource,
        token: UUID,
        context: AidenRemoteRequestContext
    ) async {
        defer { suggestionReads[source]?.finish(token) }
        do {
            let client = try coordinator.remoteClient(for: context)
            let workspaceId = chat.workspaceId
            let publish: () -> Void
            switch source {
            case .skills:
                let catalog = try await client.chatSkills(chatId: chat.id)
                publish = { self.loadedSkills = (workspaceId, catalog.skills) }
            case .agents:
                let roster = try await client.agentRoster(chatId: chat.id)
                publish = { self.mentionAgents = roster.isAvailable ? roster.agents : [] }
            case .files:
                let index = chat.isBotChat
                    ? try await client.botConversationFiles(chatId: chat.id)
                    : try await client.workspaceFiles(workspaceId: workspaceId)
                publish = { self.loadedMentionFiles = (workspaceId, index.entries) }
            }
            if coordinator.isLive(context), suggestionLoads[source]?.isReading(token) == true {
                publish()
                suggestionLoads[source]?.handle(.landed(token))
                return
            }
        } catch let error where aidenIsCancellation(error) {
        } catch {
            _ = await coordinator.handleCredentialRevocation(error, context: context)
        }
        suggestionLoads[source]?.handle(.failed(token))
    }
}
