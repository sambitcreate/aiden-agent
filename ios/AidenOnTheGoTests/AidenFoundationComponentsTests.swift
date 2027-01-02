#if DEBUG
    import SwiftUI
    import XCTest
    @testable import AidenOnTheGo

    /// The decisions the shared new-direction components make before they draw:
    /// which action the composer's button takes, how a press splits into a tap or
    /// a hold, what a search scope shows, and what the meter, change summary,
    /// task row, rename sheet and review screen accept. Plus the `fleet` demo
    /// scenario, read through the real client.
    @MainActor
    final class AidenFoundationComponentsTests: XCTestCase {
        // MARK: Composer primary action

        func testComposerActionPrefersRecordingThenTextThenStopThenTalk() {
            typealias State = AidenComposerPrimaryActionState
            // Listening ends the recording whatever else is true.
            XCTAssertEqual(
                State.resolve(
                    hasText: true, canSend: true, isRunning: true, canStop: true, voiceAvailable: true,
                    isRecording: true),
                .recording
            )
            // Typing during a run sends (queues) rather than stopping it.
            XCTAssertEqual(
                State.resolve(
                    hasText: true, canSend: true, isRunning: true, canStop: true, voiceAvailable: true,
                    isRecording: false),
                .send(isEnabled: true)
            )
            // Text that can't be sent yet keeps a disabled Send, not Talk.
            XCTAssertEqual(
                State.resolve(
                    hasText: true, canSend: false, isRunning: false, canStop: false, voiceAvailable: true,
                    isRecording: false),
                .send(isEnabled: false)
            )
            XCTAssertEqual(
                State.resolve(
                    hasText: false, canSend: false, isRunning: true, canStop: false, voiceAvailable: true,
                    isRecording: false),
                .stop(isEnabled: false)
            )
            XCTAssertEqual(
                State.resolve(
                    hasText: false, canSend: false, isRunning: false, canStop: false, voiceAvailable: true,
                    isRecording: false),
                .talk(isEnabled: true)
            )
            // No text, no run, no microphone: a disabled Send holds the place.
            let idle = State.resolve(
                hasText: false, canSend: false, isRunning: false, canStop: false, voiceAvailable: false,
                isRecording: false)
            XCTAssertEqual(idle, .send(isEnabled: false))
            XCTAssertFalse(idle.isEnabled)
            XCTAssertFalse(idle.acceptsHold)
            XCTAssertTrue(State.talk(isEnabled: true).acceptsHold)
            XCTAssertFalse(State.stop(isEnabled: true).acceptsHold)
        }

        func testAShortPressIsOneTap() {
            var tracker = AidenHoldToTalkTracker()
            tracker.press()
            XCTAssertNil(tracker.pressEnded())
            XCTAssertEqual(tracker.activated(), .tap)
            // A late timer after the release begins nothing.
            XCTAssertNil(tracker.holdTimerFired())
        }

        func testAHoldEndsOnceWhenTheReleaseComesBeforeTheAction() {
            var tracker = AidenHoldToTalkTracker()
            tracker.press()
            XCTAssertEqual(tracker.holdTimerFired(), .holdBegan)
            XCTAssertNil(tracker.holdTimerFired(), "a second timer must not begin a second hold")
            XCTAssertEqual(tracker.pressEnded(), .holdEnded)
            XCTAssertNil(tracker.activated(), "the action after the release must not tap or end again")
        }

        func testAHoldEndsOnceWhenTheActionComesBeforeTheRelease() {
            var tracker = AidenHoldToTalkTracker()
            tracker.press()
            XCTAssertEqual(tracker.holdTimerFired(), .holdBegan)
            XCTAssertEqual(tracker.activated(), .holdEnded)
            XCTAssertNil(tracker.pressEnded())
        }

        func testAHoldDraggedOffEndsOnReleaseAndTheNextPressStartsFresh() {
            var tracker = AidenHoldToTalkTracker()
            tracker.press()
            _ = tracker.holdTimerFired()
            // Sliding off reports only the release; no action follows.
            XCTAssertEqual(tracker.pressEnded(), .holdEnded)
            tracker.press()
            XCTAssertNil(tracker.pressEnded())
            XCTAssertEqual(tracker.activated(), .tap, "the spent flag of the last hold must not swallow this tap")
        }

        func testAHoldWhoseButtonTurnsIntoSendUnderTheFingerEndsWithoutSending() {
            // Release first, then the action.
            var tracker = AidenHoldToTalkTracker()
            tracker.press()
            XCTAssertEqual(tracker.holdTimerFired(), .holdBegan)
            tracker.stateChanged(acceptsHold: false)
            XCTAssertEqual(tracker.pressEnded(), .holdEnded)
            XCTAssertNil(tracker.activation(in: .send(isEnabled: true)))

            // The action first, then the release.
            tracker.press()
            XCTAssertEqual(tracker.holdTimerFired(), .holdBegan)
            tracker.stateChanged(acceptsHold: false)
            XCTAssertEqual(tracker.activation(in: .send(isEnabled: true)), .talk(.holdEnded))
            XCTAssertNil(tracker.pressEnded())
        }

        func testATapThatMeantToStopARecordingThatAlreadyStoppedDoesNothing() {
            var tracker = AidenHoldToTalkTracker()
            tracker.stateChanged(acceptsHold: true)
            tracker.press()
            tracker.stateChanged(acceptsHold: false)
            XCTAssertNil(tracker.pressEnded())
            XCTAssertNil(tracker.activation(in: .send(isEnabled: true)), "neither a send nor a new recording")
            // A late hold timer for that press begins nothing on Send.
            tracker.press()
            tracker.stateChanged(acceptsHold: false)
            XCTAssertNil(tracker.holdTimerFired())
        }

        func testSendAndStopStillWorkAfterATalkPressSlidOff() {
            var tracker = AidenHoldToTalkTracker()
            tracker.press()
            // Slid off: only the release, no action. Then the person types.
            XCTAssertNil(tracker.pressEnded())
            tracker.stateChanged(acceptsHold: false)
            XCTAssertEqual(tracker.activation(in: .send(isEnabled: true)), .send)
            XCTAssertEqual(tracker.activation(in: .stop(isEnabled: true)), .stop)
            XCTAssertEqual(
                tracker.activation(in: .talk(isEnabled: true)), .talk(.tap),
                "an activation with no press, as VoiceOver gives, still talks")
        }

        // MARK: Search scope

        func testSearchScopesSplitResultsWithoutLosingOrder() {
            let results: [(String, AidenSearchResultKind)] = [
                ("Release chat", .chat), ("Relay", .bot), ("a message", .message),
                ("Aiden Agent", .workspace), ("Uploader.swift", .file),
            ]
            func names(_ scope: AidenSearchScope) -> [String] { scope.filter(results) { $0.1 }.map(\.0) }
            XCTAssertEqual(names(.all), results.map(\.0))
            XCTAssertEqual(names(.chats), ["Release chat", "a message"])
            XCTAssertEqual(names(.bots), ["Relay"])
            XCTAssertEqual(names(.files), ["Aiden Agent", "Uploader.swift"])
            // Every kind shows under some narrow scope, so none is reachable only from All.
            for kind in AidenSearchResultKind.allCases {
                XCTAssertTrue([AidenSearchScope.chats, .bots, .files].contains { $0.includes(kind) }, "\(kind)")
            }
        }

        // MARK: Audio meter

        func testMeterKeepsTheNewestLevelsClampedAndPadsTheFront() {
            let heights = AidenAudioLevelMeter.barHeights(levels: [0.9, 2, -1, .nan, 0.5], count: 4, floor: 0.15)
            // The oldest level falls off; over-range, negative and NaN become 1, floor and floor.
            XCTAssertEqual(heights, [1, 0.15, 0.15, 0.5])
            let padded = AidenAudioLevelMeter.barHeights(levels: [0.5], count: 3, floor: 0.15)
            XCTAssertEqual(padded, [0.15, 0.15, 0.5], "a short history pads the oldest bars")
            XCTAssertEqual(AidenAudioLevelMeter.barHeights(levels: [0.6], count: 0), [])
        }

        func testStillMeterIsAnArchAtTheAverageLevel() {
            let still = AidenAudioLevelMeter.stillHeights(levels: [0.8, 0.8, 0.8, 0.8, 0.8], count: 5, floor: 0.15)
            XCTAssertEqual(still.count, 5)
            XCTAssertEqual(still[2], 0.8, accuracy: 0.0001, "the middle bar is the mean")
            XCTAssertEqual(still[0], still[4], accuracy: 0.0001)
            XCTAssertLessThan(still[0], still[1])
            XCTAssertLessThan(still[1], still[2])
            // A silent meter still shows its floor everywhere.
            XCTAssertTrue(
                AidenAudioLevelMeter.stillHeights(levels: [], count: 3, floor: 0.15).allSatisfy { $0 >= 0.15 })
        }

        // MARK: Run changes

        func testRunChangesCountAPathOnceAndIgnoreNegativeCounts() {
            let summary = AidenRunChangesSummary([
                AidenRunChangedFile(path: "a.swift", additions: 10, deletions: 2),
                AidenRunChangedFile(path: "a.swift", additions: 99, deletions: 99),
                AidenRunChangedFile(path: "b.md", additions: -4, deletions: 3),
            ])
            XCTAssertEqual(summary.fileCount, 2)
            XCTAssertEqual(summary.additions, 10)
            XCTAssertEqual(summary.deletions, 5)
            XCTAssertEqual(AidenRunChangesSummary([]).fileCount, 0)
        }

        // MARK: Scheduled task row

        func testScheduledRowShowsRunningElseItsSwitchWithAnyFailureBesideIt() {
            typealias Status = AidenScheduledTaskRow.Status
            XCTAssertEqual(Status.resolve(task(enabled: true, running: true, last: .error)), .running)
            // A failed last run never takes the switch away, on or off, so the
            // task can still be paused or resumed from the list.
            XCTAssertEqual(
                Status.resolve(task(enabled: true, running: false, last: .error)),
                .toggle(isOn: true, lastRunFailed: true))
            XCTAssertEqual(
                Status.resolve(task(enabled: false, running: false, last: .error)),
                .toggle(isOn: false, lastRunFailed: true))
            XCTAssertEqual(Status.resolve(task(enabled: true, running: false, last: .success)), .toggle(isOn: true))
            XCTAssertEqual(Status.resolve(task(enabled: true, running: false, last: nil)), .toggle(isOn: true))
        }

        func testAFlippedSwitchShowsTheChosenValueUntilTheHostAgrees() {
            typealias Status = AidenScheduledTaskRow.Status
            // Turning a task off: the switch reads off straight away, not the old value.
            XCTAssertEqual(
                Status.resolve(task(enabled: true, running: false, last: nil), enabled: false), .toggle(isOn: false))
            // Turning a failed task back on keeps it a switch while the save is out,
            // so the person can flip it again.
            XCTAssertEqual(
                Status.resolve(task(enabled: false, running: false, last: .error), enabled: true),
                .toggle(isOn: true, lastRunFailed: true)
            )
            // A run that starts meanwhile still says so.
            XCTAssertEqual(Status.resolve(task(enabled: true, running: true, last: nil), enabled: false), .running)
        }

        private func task(enabled: Bool, running: Bool, last: AidenScheduledTaskResult?) -> AidenScheduledTask {
            let now = Date()
            return AidenScheduledTask(
                id: "task_1", revision: "rev_1", name: "Morning brief", enabled: enabled,
                schedule: "0 8 * * *", timezone: "UTC", mode: .llm, permission: .readOnly,
                workspaceId: nil, providerId: nil, modelId: nil, mcpServerIds: nil, scriptId: nil,
                prompt: "Summarize my morning", notify: true, running: running,
                nextRunAt: nil, lastRunAt: last == nil ? nil : now, lastResult: last,
                createdAt: now, updatedAt: now
            )
        }

        // MARK: Machine rename

        func testMachineNameSavesOnlyATidyChangedNameThatFits() {
            var draft = AidenMachineEditDraft(name: "Studio Mac")
            XCTAssertFalse(draft.canSave, "nothing changed yet")
            draft.text = "  Studio   Mac "
            XCTAssertEqual(draft.normalized, "Studio Mac")
            XCTAssertFalse(draft.canSave, "only spacing changed")
            draft.text = "   "
            XCTAssertFalse(draft.canSave, "an empty name")
            draft.text = String(repeating: "a", count: AidenMachineEditDraft.maxLength + 1)
            XCTAssertTrue(draft.isTooLong)
            XCTAssertFalse(draft.canSave)
            draft.text = "  Home\tStudio "
            XCTAssertEqual(draft.normalized, "Home Studio")
            XCTAssertTrue(draft.canSave)
            XCTAssertEqual(draft.savedName, "Home Studio")
        }

        func testTheEditorNameLimitIsTheOneTheMachineListKeeps() {
            // A name the sheet lets through is never clipped when the list saves it.
            let longest = String(repeating: "a", count: AidenMachineEditDraft.maxLength)
            XCTAssertEqual(AidenMachinesModel.normalizedName(longest), longest)
        }

        func testABlankNameGoesBackToTheComputersOwnName() {
            var draft = AidenMachineEditDraft(name: "Desk", ownName: "Studio Mac")
            XCTAssertEqual(draft.text, "Desk")
            draft.text = "  "
            XCTAssertEqual(draft.savedName, "Studio Mac")
            XCTAssertTrue(draft.canSave, "clearing a nickname goes back to the computer's own name")

            let unnamed = AidenMachineEditDraft(name: "Studio Mac", ownName: "Studio Mac")
            XCTAssertEqual(unnamed.text, "", "a computer on its own name starts blank, with it as the prompt")
            XCTAssertFalse(unnamed.canSave)
        }

        func testChangingOnlyTheLookCanBeSaved() {
            var draft = AidenMachineEditDraft(
                name: "Studio Mac", ownName: "Studio Mac",
                look: AidenMachineLook(kind: .imac, finish: .blue)
            )
            XCTAssertFalse(draft.canSave)
            draft.look?.finish = .pink
            XCTAssertTrue(draft.canSave)
            XCTAssertEqual(draft.savedName, "Studio Mac")
            draft.look?.finish = .blue
            XCTAssertFalse(draft.canSave, "putting the finish back leaves nothing to save")
            draft.look?.kind = .linuxMini
            XCTAssertTrue(draft.canSave)
            draft.text = String(repeating: "w", count: AidenMachineEditDraft.maxLength + 1)
            XCTAssertFalse(draft.canSave, "a name that doesn't fit blocks the look too")
        }

        // MARK: Git review

        func testCommitNeedsAMessageAndAnIncludedFileThatIsStillListed() {
            let files = [
                AidenGitReviewFile(path: "a.swift", change: .modified, additions: 1, deletions: 0),
                AidenGitReviewFile(path: "b.md", change: .added, additions: 3, deletions: 0),
            ]
            XCTAssertTrue(AidenGitReviewScreen.canCommit(message: "Fix upload", included: ["a.swift"], files: files))
            XCTAssertFalse(AidenGitReviewScreen.canCommit(message: "  \n", included: ["a.swift"], files: files))
            XCTAssertFalse(AidenGitReviewScreen.canCommit(message: "Fix upload", included: [], files: files))
            // A file that left the list since it was ticked doesn't count.
            XCTAssertFalse(
                AidenGitReviewScreen.canCommit(message: "Fix upload", included: ["gone.swift"], files: files))
        }

        // MARK: Bot tint

        func testBotWashKeepsPageTextReadableInEveryThemeAndColour() {
            for preset in AidenThemePresetID.allCases {
                for scheme in [ColorScheme.light, .dark] {
                    let palette = AidenThemeCatalog.palette(preset: preset, scheme: scheme)
                    for color in AidenBotAvatarColor.allCases {
                        let wash = AidenBotTint.washHex(color, palette: palette, isDark: scheme == .dark)
                        let label = "\(preset)/\(scheme)/\(color)"
                        XCTAssertGreaterThanOrEqual(
                            Color.contrastRatio(palette.foregroundHex, wash), AidenBotTint.minimumTextContrast, label
                        )
                        XCTAssertGreaterThanOrEqual(Color.contrastRatio(palette.secondaryHex, wash), 3, label)
                    }
                }
            }
        }

        func testBotWashActuallyTintsTheDefaultTheme() throws {
            let preset = try XCTUnwrap(AidenThemePresetID.allCases.first)
            for scheme in [ColorScheme.light, .dark] {
                let palette = AidenThemeCatalog.palette(preset: preset, scheme: scheme)
                let washes = Set(
                    AidenBotAvatarColor.allCases.map {
                        AidenBotTint.washHex($0, palette: palette, isDark: scheme == .dark).uppercased()
                    })
                XCTAssertFalse(
                    washes.contains(palette.canvasHex.uppercased()), "\(scheme): a colour fell back to the plain page")
                XCTAssertEqual(washes.count, AidenBotAvatarColor.allCases.count, "\(scheme): two colours wash the same")
            }
        }

        // MARK: Fleet scenario

        func testFleetScenarioServesEveryBotAndLeavesSleepingComputersUnreachable() async throws {
            let responder = AidenDemoResponder()
            let coordinator = AidenDemoHosts.coordinator(.fleet, responder: responder)
            let installations = coordinator.installationStore.installations
            XCTAssertEqual(Set(installations.map(\.instanceId)), Set(AidenDemoFleet.computers.map(\.id)))

            for installation in installations {
                let computer = try XCTUnwrap(AidenDemoFleet.computers.first { $0.id == installation.instanceId })
                let client = AidenRemoteClient(
                    endpoint: installation.endpoint, credential: "demo-test-credential", session: responder.session)
                guard computer.power == .online else {
                    do {
                        _ = try await client.chatSummaries()
                        XCTFail("\(computer.id) is \(computer.power) but answered")
                    } catch let error as URLError {
                        XCTAssertEqual(error.code, .notConnectedToInternet, computer.id)
                    }
                    continue
                }
                let bots = try await client.bots().bots
                if installation.instanceId == "studio" {
                    XCTAssertTrue(Set(AidenDemoFleet.extraBots.map(\.id)).isSubset(of: Set(bots.map(\.id))))
                    XCTAssertGreaterThanOrEqual(
                        Set(bots.map { String(describing: $0.avatar) }).count, 5, "each Bot has its own look")
                    XCTAssertGreaterThanOrEqual(
                        Set(bots.compactMap(\.sessionState)).count, 4, "the roster spans states")
                } else {
                    XCTAssertEqual(bots.count, 2, "the laptop answers as in full")
                }
                for bot in bots {
                    do {
                        let detail = try await client.bot(id: bot.id)
                        XCTAssertEqual(detail.id, bot.id)
                    } catch { XCTFail("detail \(bot.id): \(error)") }
                    do {
                        let session = try await client.botSession(botId: bot.id)
                        XCTAssertEqual(session.botId, bot.id)
                    } catch { XCTFail("session \(bot.id): \(error)") }
                    do {
                        let memory = try await client.botMemory(botId: bot.id)
                        XCTAssertFalse(memory.memory.entries.isEmpty, bot.id)
                    } catch { XCTFail("memory \(bot.id): \(error)") }
                }
                // The full scenario's Inbox still has something waiting on the person.
                let rows = try await client.chatSummaries().summaries
                XCTAssertFalse(rows.isEmpty, computer.id)
            }
        }

        func testFleetMemoryIsTheSameOnEveryLaunch() async throws {
            // Two launches build their routes separately; a memory edit names the
            // revision and entry it read, so both must agree.
            var reads: [AidenBotMemory] = []
            for _ in 0..<2 {
                let responder = AidenDemoResponder()
                let coordinator = AidenDemoHosts.coordinator(.fleet, responder: responder)
                let studio = try XCTUnwrap(
                    coordinator.installationStore.installations.first { $0.instanceId == "studio" })
                let client = AidenRemoteClient(
                    endpoint: studio.endpoint, credential: "demo-test-credential", session: responder.session)
                reads.append(try await client.botMemory(botId: "bot_ledger"))
            }
            XCTAssertEqual(reads[0].revision, reads[1].revision)
            XCTAssertEqual(reads[0].memory.entries.map(\.id), reads[1].memory.entries.map(\.id))
            XCTAssertFalse(reads[0].memory.entries.isEmpty)
        }

        func testGalleryOpensTheNamedSectionAndFallsBackToKit() {
            let flag = AidenComponentGalleryView.launchArgument
            XCTAssertEqual(AidenComponentGalleryView.requestedSection(in: [flag, "git"]), .git)
            XCTAssertEqual(AidenComponentGalleryView.requestedSection(in: [flag, "nope"]), .kit)
            XCTAssertEqual(AidenComponentGalleryView.requestedSection(in: [flag]), .kit)
        }
    }
#endif
