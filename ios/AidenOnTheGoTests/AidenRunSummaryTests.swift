import XCTest
@testable import AidenOnTheGo

final class AidenRunSummaryTests: XCTestCase {
    private func step(
        _ id: String,
        tool: String,
        status: AidenAgentStepStatus = .completed,
        target: String? = nil,
        lines: (Int, Int)? = nil
    ) -> AidenAgentStep {
        AidenAgentStep(
            id: id, order: 0, kind: .tool, toolName: tool, label: nil, status: status,
            startedAt: 1_000, updatedAt: 1_000, finishedAt: 1_000, contentOffset: 0,
            durationMs: nil, target: target, detail: nil,
            lineChanges: lines.map { AidenAgentLineChanges(additions: $0.0, deletions: $0.1) }
        )
    }

    private func toolRow(_ id: String, _ steps: [AidenAgentStep]) -> AidenChronologicalRow {
        AidenChronologicalRow(id: id, kind: .tool, text: "", steps: steps)
    }

    private func textRow(_ id: String, _ text: String) -> AidenChronologicalRow {
        AidenChronologicalRow(id: id, kind: .text, text: text, steps: [])
    }

    private func timeline(_ steps: [AidenAgentStep]) -> AidenGenerationTimeline {
        AidenGenerationTimeline(
            version: 3, generationId: "g", status: .completed,
            startedAt: 1_000, finishedAt: 135_000, steps: steps
        )
    }

    // MARK: Fold

    func testASettledRunFoldsItsWorkAboveTheAnswer() throws {
        let rows = [
            textRow("t0", "Looking at the router."),
            toolRow(
                "g1", [step("r1", tool: "read_file"), step("r2", tool: "read_file"), step("r3", tool: "read_file")]),
            toolRow("g2", [step("e1", tool: "edit_file"), step("e2", tool: "edit_file")]),
            toolRow("g3", [step("c1", tool: "run_command"), step("c2", tool: "run_command")]),
            textRow("t1", "Done: the tests pass."),
        ]
        let fold = try XCTUnwrap(AidenRunFold.make(rows: rows, workedSeconds: 134, scope: "m1"))

        XCTAssertEqual(fold.headline, "Worked 2m 14s · Explored 3 files, edited 2 files, ran 2 commands")
        XCTAssertEqual(fold.folded.map(\.id), ["t0", "g1", "g2", "g3"])
        XCTAssertEqual(fold.rest.map(\.text), ["Done: the tests pass."], "The answer stays in view")
        XCTAssertEqual(fold.failureCount, 0)
    }

    func testWithoutATimeTheLineNamesTheWorkAlone() throws {
        let rows = [
            toolRow("g", [step("a", tool: "run_command"), step("b", tool: "run_command")]), textRow("t", "Ok"),
        ]
        let fold = try XCTUnwrap(AidenRunFold.make(rows: rows, workedSeconds: nil, scope: ""))
        XCTAssertEqual(fold.headline, "Ran 2 commands")
    }

    func testOneBareStepIsNotFoldedButOneWithRemarksIs() {
        let single = [toolRow("g", [step("a", tool: "read_file")]), textRow("t", "Answer")]
        XCTAssertNil(AidenRunFold.make(rows: single, workedSeconds: 3, scope: "m"))

        let withRemark = [
            textRow("t0", "Checking."), toolRow("g", [step("a", tool: "read_file")]), textRow("t1", "Answer"),
        ]
        XCTAssertEqual(AidenRunFold.make(rows: withRemark, workedSeconds: 3, scope: "m")?.rest.map(\.id), ["t1"])
    }

    func testAReplyWithoutToolsIsNotFolded() {
        XCTAssertNil(AidenRunFold.make(rows: [textRow("t", "Hello")], workedSeconds: 1, scope: "m"))
    }

    func testAStepWaitingForApprovalIsNeverHidden() {
        let rows = [
            toolRow("g", [step("a", tool: "read_file"), step("b", tool: "run_command", status: .awaitingApproval)])
        ]
        XCTAssertNil(AidenRunFold.make(rows: rows, workedSeconds: nil, scope: "m"))
    }

    func testTheFoldEndsBeforeAnAnsweredQuestion() throws {
        let question = AidenChronologicalRow(id: "q", kind: .questionnaire, text: "", steps: [])
        let rows = [
            toolRow("g1", [step("a", tool: "read_file"), step("b", tool: "read_file")]),
            question,
            toolRow("g2", [step("c", tool: "run_command"), step("d", tool: "run_command")]),
        ]
        let fold = try XCTUnwrap(AidenRunFold.make(rows: rows, workedSeconds: nil, scope: "m"))
        XCTAssertEqual(fold.folded.map(\.id), ["g1"])
        XCTAssertEqual(fold.rest.map(\.id), ["q", "g2"], "The question and what follows it stay in view")
        XCTAssertEqual(fold.headline, "Explored 2 files")
    }

    func testFailuresAreCountedAndSpoken() throws {
        let rows = [toolRow("g", [step("a", tool: "run_command"), step("b", tool: "run_command", status: .failed)])]
        let fold = try XCTUnwrap(AidenRunFold.make(rows: rows, workedSeconds: 42, scope: "m"))
        XCTAssertEqual(fold.failureCount, 1)
        XCTAssertEqual(fold.accessibilityLabel(isExpanded: false), "Worked 42s · Ran 2 commands, 1 failed, collapsed")
        XCTAssertTrue(fold.accessibilityLabel(isExpanded: true).hasSuffix("expanded"))
    }

    func testFoldIDsDifferPerReply() throws {
        let rows = [toolRow("g", [step("a", tool: "run_command"), step("b", tool: "run_command")])]
        let first = try XCTUnwrap(AidenRunFold.make(rows: rows, workedSeconds: nil, scope: "m1"))
        let second = try XCTUnwrap(AidenRunFold.make(rows: rows, workedSeconds: nil, scope: "m2"))
        XCTAssertNotEqual(first.id, second.id)
    }

    // MARK: Changes

    func testEditsAddUpAndAWriteReplacesWhatCameBefore() {
        let changes = AidenRunChanges.from(
            timeline: timeline([
                step("1", tool: "edit_file", target: "Sources/Router.swift", lines: (4, 1)),
                step("2", tool: "edit_file", target: "Sources/App.swift", lines: (2, 0)),
                step("3", tool: "edit_file", target: "Sources/Router.swift", lines: (3, 2)),
                step("4", tool: "write_file", target: "Sources/App.swift", lines: (10, 0)),
            ]))
        XCTAssertEqual(changes.files.map(\.path), ["Sources/Router.swift", "Sources/App.swift"], "First-touch order")
        XCTAssertEqual(changes.files.map(\.additions), [7, 10])
        XCTAssertEqual(changes.files.map(\.deletions), [3, 0])
    }

    func testStepsThatChangedNothingAreLeftOut() {
        let changes = AidenRunChanges.from(
            timeline: timeline([
                step("1", tool: "edit_file", status: .failed, target: "a.swift", lines: (1, 0)),
                step("2", tool: "edit_file", status: .cancelled, target: "b.swift", lines: (1, 0)),
                step("3", tool: "write_file", status: .blocked, target: "c.swift", lines: (1, 0)),
                step("4", tool: "read_file", target: "d.swift", lines: (1, 0)),
                step("5", tool: "edit_file", target: "  ", lines: (1, 0)),
                step("6", tool: "edit_file", target: "e.swift"),
            ]))
        XCTAssertTrue(changes.isEmpty)
        XCTAssertTrue(AidenRunChanges.from(timeline: nil).isEmpty)
    }

    func testTheCardFollowsTheLatestReplyAlone() throws {
        let date = Date(timeIntervalSince1970: 1_787_100_000)
        let edited = timeline([step("1", tool: "edit_file", target: "a.swift", lines: (1, 1))])
        let older = AidenChatMessage(id: "a1", role: .assistant, text: "Edited", timeline: edited, createdAt: date)
        let ask = AidenChatMessage(id: "u2", role: .user, text: "And now?", createdAt: date)
        let latest = AidenChatMessage(id: "a2", role: .assistant, text: "Nothing to change", createdAt: date)

        XCTAssertNil(AidenRunChanges.latest(in: [older, ask, latest]), "An older run's edits may be committed since")

        let found = try XCTUnwrap(AidenRunChanges.latest(in: [older]))
        XCTAssertEqual(found.messageId, "a1")
        XCTAssertEqual(found.changes.files.map(\.path), ["a.swift"])
        XCTAssertNil(AidenRunChanges.latest(in: [ask]))
    }

    // MARK: Status line

    private func progress(_ json: String) throws -> AidenRemoteChatTaskProgress {
        try AidenRemoteJSONDecoder.decode(AidenRemoteChatTaskProgress.self, from: Data(json.utf8))
    }

    func testTheStatusLineNamesTheTaskInProgressAndHowFarAlongItIs() throws {
        let tasks = try progress(
            #"{"version":1,"chatId":"chat-1","availability":"ready","epoch":"epoch-1","revision":1,"updatedAt":"2026-09-14T12:00:00Z","tasks":[{"id":1,"subject":"Read the router","status":"completed"},{"id":2,"subject":"Fix the redirect","status":"in_progress","activeForm":"Fixing the redirect"},{"id":3,"subject":"Run the tests","status":"pending"}]}"#
        )
        XCTAssertEqual(AidenRunStatusLine.text(tasks, isRunning: true), "Fixing the redirect · 1 of 3")
    }

    func testAnIdleChatWhoseTaskIsStillInProgressShowsNoWorkingLine() throws {
        // A stopped or dropped run leaves its durable task list mid-way.
        let stopped = try progress(
            #"{"version":1,"chatId":"chat-1","availability":"ready","epoch":"epoch-1","revision":1,"updatedAt":"2026-09-14T12:00:00Z","tasks":[{"id":1,"subject":"Fix the redirect","status":"in_progress","activeForm":"Fixing the redirect"},{"id":2,"subject":"Run the tests","status":"pending"}]}"#
        )
        XCTAssertNil(AidenRunStatusLine.text(stopped, isRunning: false))
        XCTAssertEqual(AidenRunStatusLine.text(stopped, isRunning: true), "Fixing the redirect · 0 of 2")
    }

    func testNoStatusLineWithoutATaskInProgress() throws {
        let finished = try progress(
            #"{"version":1,"chatId":"chat-1","availability":"ready","epoch":"epoch-1","revision":1,"updatedAt":"2026-09-14T12:00:00Z","tasks":[{"id":1,"subject":"Done","status":"completed"}]}"#
        )
        XCTAssertNil(AidenRunStatusLine.text(finished, isRunning: true))
        XCTAssertNil(AidenRunStatusLine.text(nil, isRunning: true))
    }
}
