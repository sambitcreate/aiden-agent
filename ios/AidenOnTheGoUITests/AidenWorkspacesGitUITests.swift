import XCTest

/// The Workspaces tab's list and a workspace's Git review page, driven
/// through the real shell against the full demo machine.
final class AidenWorkspacesGitUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    /// Each row names its branch and how many files changed, and the
    /// segmented control swaps the active list for the archived one.
    func testWorkspacesListShowsBranchChangesAndSwitchesToArchived() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        XCTAssertTrue(app.navigationBars["Workspaces"].waitForExistence(timeout: 15), "Workspaces did not open")

        let line = element(containing: "feature/mobile · 2 changes", in: app)
        XCTAssertTrue(line.waitForExistence(timeout: 15), "The row doesn't name its branch and changes")
        XCTAssertFalse(element(containing: "Prototype", in: app).exists, "An archived workspace is in the active list")
        XCTAssertFalse(app.searchFields.firstMatch.exists, "Workspaces still has its own search field")

        let scope = app.segmentedControls["workspaces-scope"]
        XCTAssertTrue(scope.waitForExistence(timeout: 5), "No Active and Archived control")
        scope.buttons["Archived"].tap()
        XCTAssertTrue(element(containing: "Prototype", in: app).waitForExistence(timeout: 5), "Archived doesn't list Prototype")
        XCTAssertFalse(line.exists, "The active workspace stayed under Archived")
        // Both demo Macs archived their Prototype here, and each is listed
        // under its own Mac, not only the default one's.
        let prototypes = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Prototype"))
        XCTAssertEqual(prototypes.count, 2, "Archived doesn't list every Mac's archived workspace")
        XCTAssertTrue(element(containing: "Laptop", in: app).exists, "Archived lost the Laptop's section")

        scope.buttons["Active"].tap()
        XCTAssertTrue(line.waitForExistence(timeout: 5), "Active didn't come back")
        app.terminate()
    }

    /// Review → diff → commit on the demo workspace: the page is titled by
    /// the branch, opens a file's diff, and commits only once there is a
    /// message and the person confirms.
    func testGitReviewOpensADiffAndCommitsAfterConfirming() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        openGit(in: app)

        let commit = app.buttons["git-commit"]
        XCTAssertTrue(commit.waitForExistence(timeout: 10), "No Commit button")
        XCTAssertFalse(commit.isEnabled, "Commit is enabled without a message")
        XCTAssertEqual(commit.label, "Commit 2 files")

        let file = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Uploader.swift")).firstMatch
        XCTAssertTrue(file.waitForExistence(timeout: 10), "No changed file")
        file.tap()
        XCTAssertTrue(app.navigationBars["Uploader.swift"].waitForExistence(timeout: 10), "The diff didn't open")
        XCTAssertTrue(
            app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH %@", "Added:")).firstMatch.waitForExistence(timeout: 5),
            "The diff names no added line"
        )
        app.navigationBars["Uploader.swift"].buttons["Done"].tap()

        // A field that grows is a text view to XCTest.
        let message = app.descendants(matching: .any)["git-commit-message"].firstMatch
        XCTAssertTrue(message.waitForExistence(timeout: 5), "No commit message field")
        message.tap()
        message.typeText("Retry uploads")
        XCTAssertTrue(commit.isEnabled, "Commit stayed off with a message")
        commit.tap()
        let confirm = app.buttons["Commit Changes"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "Commit didn't ask first")
        confirm.tap()
        XCTAssertTrue(
            element(containing: "Committed 2 files", in: app).waitForExistence(timeout: 10),
            "The commit didn't report back"
        )
        XCTAssertFalse((message.value as? String ?? "").contains("Retry uploads"), "The message wasn't cleared after the commit")
        app.terminate()
    }

    /// Push and Compare are under More rather than beside Commit.
    func testPushAndCompareLiveUnderMore() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        openGit(in: app)
        XCTAssertFalse(app.buttons["Push…"].exists, "Push is on the page")
        let more = app.buttons["git-more"].firstMatch
        XCTAssertTrue(more.waitForExistence(timeout: 10), "No More menu")
        more.tap()
        XCTAssertTrue(app.buttons["Push…"].firstMatch.waitForExistence(timeout: 5), "No Push in More")
        let compare = app.buttons["Compare…"].firstMatch
        XCTAssertTrue(compare.exists, "No Compare in More")
        compare.tap()
        let start = app.alerts.buttons["Compare"].firstMatch
        XCTAssertTrue(start.waitForExistence(timeout: 5), "Compare asked for no base")
        start.tap()
        XCTAssertTrue(
            element(containing: "main → feature/mobile", in: app).waitForExistence(timeout: 10),
            "The comparison didn't open"
        )
        app.terminate()
    }

    /// Captures the two pages for the design review, light and dark.
    func testCaptureWorkspacesAndGit() {
        for appearance in AidenStateMatrix.Appearance.allCases {
            let app = AidenStateMatrix.launch(scenario: .full, appearance: appearance, startingTab: "workspaces")
            XCTAssertTrue(
                element(containing: "feature/mobile · 2 changes", in: app).waitForExistence(timeout: 15),
                "Workspaces didn't load"
            )
            AidenStateMatrix.capture("15-workspaces-\(appearance.rawValue)", in: self)
            app.segmentedControls["workspaces-scope"].buttons["Archived"].tap()
            XCTAssertTrue(element(containing: "Prototype", in: app).waitForExistence(timeout: 5))
            AidenStateMatrix.capture(
                appearance == .light ? "15-workspaces-archived" : "15-workspaces-archived-dark",
                in: self
            )
            app.segmentedControls["workspaces-scope"].buttons["Active"].tap()
            openGit(in: app)
            XCTAssertTrue(
                app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Uploader.swift")).firstMatch
                    .waitForExistence(timeout: 10)
            )
            AidenStateMatrix.capture("17-git-review-\(appearance.rawValue)", in: self)
            if appearance == .light {
                app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Uploader.swift")).firstMatch.tap()
                XCTAssertTrue(app.navigationBars["Uploader.swift"].waitForExistence(timeout: 10))
                AidenStateMatrix.capture("17-git-diff", in: self)
            }
            app.terminate()
        }
    }

    // MARK: Helpers

    /// Workspaces → Aiden Agent → Workspace Settings → Git.
    private func openGit(in app: XCUIApplication) {
        XCTAssertTrue(app.navigationBars["Workspaces"].waitForExistence(timeout: 15), "Workspaces did not open")
        let workspace = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Aiden Agent")).firstMatch
        XCTAssertTrue(workspace.waitForExistence(timeout: 15), "No Aiden Agent workspace")
        workspace.tap()
        XCTAssertTrue(app.navigationBars["Aiden Agent"].waitForExistence(timeout: 10), "The workspace did not open")
        let menu = app.navigationBars["Aiden Agent"].buttons["Workspace menu"].firstMatch
        XCTAssertTrue(menu.waitForExistence(timeout: 5), "No workspace menu")
        menu.tap()
        let settings = app.buttons["Workspace Settings"].firstMatch
        XCTAssertTrue(settings.waitForExistence(timeout: 5), "No Workspace Settings")
        settings.tap()
        XCTAssertTrue(app.navigationBars["Workspace Settings"].waitForExistence(timeout: 10), "Workspace Settings did not open")
        // Workspace tools sit at the foot of the form, below the fold. The
        // page under the sheet has a Git tile too, so look in the form only.
        let form = app.collectionViews.containing(NSPredicate(format: "label == %@", "Use memory")).firstMatch
        XCTAssertTrue(form.waitForExistence(timeout: 10), "Workspace Settings has no form")
        let git = form.buttons.matching(NSPredicate(format: "label == %@", "Git")).firstMatch
        for _ in 0..<5 where !(git.exists && git.isHittable) {
            form.swipeUp()
        }
        XCTAssertTrue(git.waitForExistence(timeout: 10), "No Git in Workspace Settings")
        git.tap()
        XCTAssertTrue(
            element(containing: "feature/mobile", in: app).waitForExistence(timeout: 10),
            "The Git page isn't titled by its branch"
        )
    }

    private func element(containing text: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }
}
