import XCTest

/// The Workspaces tab's list and a workspace's Git review page, driven
/// through the real shell against the full demo machine.
final class AidenWorkspacesGitUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    /// Each row names its branch and how many files changed, and Archived
    /// under the list opens in place.
    func testWorkspacesListShowsBranchChangesAndOpensArchived() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        XCTAssertTrue(app.navigationBars["Workspaces"].waitForExistence(timeout: 15), "Workspaces did not open")

        let line = element(containing: "feature/mobile · 2 changes", in: app)
        XCTAssertTrue(line.waitForExistence(timeout: 15), "The row doesn't name its branch and changes")
        XCTAssertFalse(element(containing: "Prototype", in: app).exists, "An archived workspace is in the active list")
        XCTAssertFalse(app.searchFields.firstMatch.exists, "Workspaces still has its own search field")

        let archived = app.buttons["workspaces-archived"].firstMatch
        reveal(archived, in: app)
        XCTAssertEqual(archived.value as? String, "Collapsed")
        archived.tap()
        XCTAssertTrue(element(containing: "Prototype", in: app).waitForExistence(timeout: 5), "Archived doesn't list Prototype")
        XCTAssertEqual(archived.value as? String, "Expanded")
        // Both demo Macs archived their Prototype here, and each is listed
        // under its own Mac, not only the default one's.
        let prototypes = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Prototype"))
        for _ in 0..<4 where prototypes.count < 2 { app.swipeUp() }
        XCTAssertEqual(prototypes.count, 2, "Archived doesn't list every Mac's archived workspace")

        // A tap brings one back to the list over it.
        prototypes.firstMatch.tap()
        let count = expectation(for: NSPredicate(format: "label == %@", "Archived, 1"), evaluatedWith: archived)
        wait(for: [count], timeout: 5)
        app.terminate()
    }

    /// + offers an empty workspace, a scratch copy and the approved folders,
    /// and each folder opens to what is in it.
    func testAddWorkspaceOpensAnApprovedFolderAndNamesAnEmptyOne() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        openAdd(in: app)
        XCTAssertTrue(element(containing: "Only folders you approved on", in: app).waitForExistence(timeout: 10), "The sheet has no folders")
        app.buttons["Projects"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Projects"].waitForExistence(timeout: 5), "The approved folder didn't open")
        XCTAssertTrue(app.buttons["Recipes"].firstMatch.waitForExistence(timeout: 5), "The folder doesn't show what's in it")
        XCTAssertTrue(app.buttons["Add This Folder"].firstMatch.isEnabled)
        app.navigationBars["Projects"].buttons["BackButton"].firstMatch.tap()

        let new = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "New workspace")).firstMatch
        XCTAssertTrue(new.waitForExistence(timeout: 5))
        new.tap()
        let create = app.buttons["Create"].firstMatch
        XCTAssertTrue(create.waitForExistence(timeout: 5))
        XCTAssertFalse(create.isEnabled, "A workspace can be made without a name")
        let name = app.textFields["Name"].firstMatch
        name.tap()
        name.typeText("Field notes")
        XCTAssertTrue(create.isEnabled)
        app.terminate()
    }

    /// A scratch copy asks before it is made.
    func testScratchAsksFirst() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        openAdd(in: app)
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Scratch")).firstMatch.tap()
        let confirm = app.buttons["Create scratch"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "Scratch didn't ask first")
        app.buttons["Cancel"].firstMatch.tap()
        XCTAssertTrue(confirm.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.navigationBars["Add workspace"].exists, "Cancel closed the sheet too")
        app.terminate()
    }

    /// Review → diff → commit on the demo workspace: the page names the branch,
    /// opens a file's diff, and commits only once there is a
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
        let confirm = app.buttons["Commit"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "Commit didn't ask first")
        XCTAssertTrue(app.staticTexts["Commit 2 files?"].exists, "The question doesn't say how many files")
        XCTAssertTrue(
            element(containing: "“Retry uploads” goes on feature/mobile on Studio Mac", in: app).exists,
            "The question doesn't say what goes where"
        )
        confirm.tap()
        XCTAssertTrue(
            element(containing: "Committed 2 files", in: app).waitForExistence(timeout: 10),
            "The commit didn't report back"
        )
        XCTAssertFalse((message.value as? String ?? "").contains("Retry uploads"), "The message wasn't cleared after the commit")
        app.terminate()
    }

    /// Push and Compare follow the commit on the page. Push asks first and
    /// Compare opens what differs.
    func testPushAsksAndCompareOpensWhatDiffers() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        openGit(in: app)
        let push = app.buttons["Push"].firstMatch
        reveal(push, in: app)
        push.tap()
        let confirm = app.buttons["Push to origin"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 10), "Push didn't ask first")
        XCTAssertTrue(element(containing: "never force-pushes", in: app).exists)
        app.buttons["Cancel"].firstMatch.tap()
        XCTAssertTrue(confirm.waitForNonExistence(timeout: 5))

        app.buttons["Compare"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Compare"].waitForExistence(timeout: 5), "Compare didn't open")
        let base = app.textFields["Base branch"].firstMatch
        XCTAssertTrue(base.waitForExistence(timeout: 5))
        XCTAssertEqual(base.value as? String, "main")
        app.buttons["git-compare"].firstMatch.tap()
        XCTAssertTrue(
            element(containing: "main → feature/mobile", in: app).waitForExistence(timeout: 10),
            "The comparison didn't open"
        )
        app.terminate()
    }

    /// Branches says which one is checked out and asks before switching.
    func testBranchesMarksTheCurrentOneAndAsksBeforeSwitching() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        openGit(in: app)
        app.buttons["git-branch"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Branches"].waitForExistence(timeout: 5), "Branches didn't open")
        XCTAssertTrue(
            app.descendants(matching: .any).matching(NSPredicate(format: "label == %@ AND selected == true", "feature/mobile"))
                .firstMatch.waitForExistence(timeout: 5),
            "The branch checked out isn't marked"
        )
        app.buttons["main"].firstMatch.tap()
        let confirm = app.buttons["Check Out Branch"].firstMatch
        XCTAssertTrue(confirm.waitForExistence(timeout: 5), "Switching didn't ask first")
        app.buttons["Cancel"].firstMatch.tap()
        XCTAssertTrue(confirm.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.navigationBars["Branches"].exists, "Cancel closed Branches too")
        app.terminate()
    }

    /// A folder opens in place and a file over it. Done with unsaved words asks.
    func testFilesOpensAFolderInPlaceAndKeepsUnsavedWords() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        openWorkspace(in: app)
        app.buttons["files"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Files"].waitForExistence(timeout: 10), "Files didn't open")
        let sources = app.buttons["Sources"].firstMatch
        XCTAssertTrue(sources.waitForExistence(timeout: 10), "No folder in the tree")
        XCTAssertEqual(sources.value as? String, "Collapsed")
        sources.tap()
        XCTAssertTrue(app.buttons["Upload"].firstMatch.waitForExistence(timeout: 5), "The folder didn't open")
        XCTAssertEqual(sources.value as? String, "Expanded")
        sources.tap()
        XCTAssertTrue(app.buttons["Upload"].firstMatch.waitForNonExistence(timeout: 5), "The folder didn't close")

        app.buttons["README.md"].firstMatch.tap()
        let edit = app.buttons["Edit"].firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 10), "The file didn't open")
        edit.tap()
        let text = app.textViews.firstMatch
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5), "Edit didn't start writing")
        text.typeText("More words. ")
        app.buttons["Done"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Discard Changes"].firstMatch.waitForExistence(timeout: 5), "Unsaved words went without asking")
        app.buttons["Keep Editing"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Discard Changes"].firstMatch.waitForNonExistence(timeout: 5))
        XCTAssertTrue((text.value as? String ?? "").contains("More words."), "The words are gone")

        app.buttons["Save"].firstMatch.tap()
        let saved = expectation(for: NSPredicate(format: "enabled == false"), evaluatedWith: app.buttons["Save"].firstMatch)
        wait(for: [saved], timeout: 5)
        app.buttons["Done"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Files"].waitForExistence(timeout: 5))
        app.terminate()
    }

    func testAFileChangedOnTheComputerAsksBeforeReplacingWhatWasTyped() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces", extraArguments: ["-AidenDemoFileChanges"])
        openWorkspace(in: app)
        app.buttons["files"].firstMatch.tap()
        let readme = app.buttons["README.md"].firstMatch
        XCTAssertTrue(readme.waitForExistence(timeout: 10))
        readme.tap()
        let edit = app.buttons["Edit"].firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 10), "The file didn't open")
        edit.tap()
        let text = app.textViews.firstMatch
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        text.typeText("More words. ")
        app.buttons["Save"].firstMatch.tap()

        let reload = app.buttons["Reload from computer"].firstMatch
        XCTAssertTrue(reload.waitForExistence(timeout: 5), "The save wrote over the computer's version")
        reload.tap()
        let replace = app.buttons["Replace Changes"].firstMatch
        XCTAssertTrue(replace.waitForExistence(timeout: 5), "The typed words went without asking")
        app.buttons["Keep Editing"].firstMatch.tap()
        XCTAssertTrue(replace.waitForNonExistence(timeout: 5))
        XCTAssertTrue((text.value as? String ?? "").contains("More words."), "The words are gone")

        reload.tap()
        XCTAssertTrue(replace.waitForExistence(timeout: 5))
        replace.tap()
        let theirs = expectation(for: NSPredicate(format: "value CONTAINS 'Written on the computer'"), evaluatedWith: text)
        wait(for: [theirs], timeout: 5)
        app.terminate()
    }

    /// Leaving the app and coming back while editing keeps the sheet, typed words and Save.
    func testForegroundingWhileEditingAFileKeepsTheEditorAndDraft() {
        let app = AidenStateMatrix.launch(scenario: .full, startingTab: "workspaces")
        openWorkspace(in: app)
        app.buttons["files"].firstMatch.tap()
        let readme = app.buttons["README.md"].firstMatch
        XCTAssertTrue(readme.waitForExistence(timeout: 10))
        readme.tap()
        let edit = app.buttons["Edit"].firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 10), "The file didn't open")
        edit.tap()
        let text = app.textViews.firstMatch
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        text.typeText("Still here after switching apps. ")

        XCUIDevice.shared.press(.home)
        Thread.sleep(forTimeInterval: 1.0)
        app.activate()

        let save = app.buttons["Save"].firstMatch
        XCTAssertTrue(save.waitForExistence(timeout: 10), "Foregrounding closed the file editor")
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        XCTAssertTrue((text.value as? String ?? "").contains("Still here after switching apps."), "Typed words were lost on foreground")
        let enabled = expectation(for: NSPredicate(format: "enabled == true"), evaluatedWith: save)
        wait(for: [enabled], timeout: 10)
        save.tap()
        let saved = expectation(for: NSPredicate(format: "enabled == false"), evaluatedWith: save)
        wait(for: [saved], timeout: 10)
        app.buttons["Done"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Files"].waitForExistence(timeout: 5))
        app.terminate()
    }

    /// Captures every page here for the design review, in light, in dark and
    /// at the largest text size.
    func testCaptureSpacesInLight() { captureSpaces("light", .light, .large) }
    func testCaptureSpacesInDark() { captureSpaces("dark", .dark, .large) }
    func testCaptureSpacesAtTheLargestText() { captureSpaces("large", .light, .accessibilityExtraExtraExtraLarge) }

    private func captureSpaces(_ look: String, _ appearance: AidenStateMatrix.Appearance, _ size: AidenStateMatrix.ContentSize) {
        let app = AidenStateMatrix.launch(scenario: .full, appearance: appearance, contentSize: size, startingTab: "workspaces")
        let shoot = { (name: String) in
            // Lets a push or a card come to rest before its picture.
            Thread.sleep(forTimeInterval: 0.6)
            AidenStateMatrix.keepScreenshot("\(name)-\(look)", in: self)
        }
        XCTAssertTrue(app.navigationBars["Workspaces"].waitForExistence(timeout: 15))
        XCTAssertTrue(element(containing: "feature/mobile", in: app).waitForExistence(timeout: 15))
        shoot("workspaces")
        openAdd(in: app)
        XCTAssertTrue(element(containing: "Folders on", in: app).waitForExistence(timeout: 10))
        shoot("add-workspace")
        let projects = app.buttons["Projects"].firstMatch
        reveal(projects, in: app)
        projects.tap()
        XCTAssertTrue(app.buttons["Recipes"].firstMatch.waitForExistence(timeout: 5))
        shoot("add-folder")
        app.navigationBars["Projects"].buttons["BackButton"].firstMatch.tap()
        app.navigationBars["Add workspace"].buttons["Close"].firstMatch.tap()

        openWorkspace(in: app)
        shoot("workspace")
        app.buttons["Workspace menu"].firstMatch.tap()
        app.buttons["Workspace Settings"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Workspace Settings"].waitForExistence(timeout: 10))
        shoot("workspace-settings")
        let full = app.buttons["workspace-access-full"].firstMatch
        reveal(full, in: app)
        full.tap()
        app.navigationBars["Workspace Settings"].buttons["Save"].tap()
        XCTAssertTrue(app.buttons["Change to Full access"].waitForExistence(timeout: 5))
        shoot("workspace-settings-confirm")
        app.buttons.matching(NSPredicate(format: "label == %@", "Cancel")).allElementsBoundByIndex.last { $0.isHittable }?.tap()
        app.swipeUp()
        app.swipeUp()
        shoot("workspace-settings-end")
        app.navigationBars["Workspace Settings"].buttons["Cancel"].tap()

        let files = app.buttons["files"].firstMatch
        XCTAssertTrue(files.waitForExistence(timeout: 5))
        files.tap()
        let folders = app.buttons.matching(NSPredicate(format: "value == %@", "Collapsed"))
        XCTAssertTrue(folders.firstMatch.waitForExistence(timeout: 10))
        app.buttons["Sources"].firstMatch.tap()
        let upload = app.buttons["Upload"].firstMatch
        XCTAssertTrue(upload.waitForExistence(timeout: 5))
        upload.tap()
        let file = app.buttons["Uploader.swift"].firstMatch
        XCTAssertTrue(file.waitForExistence(timeout: 5))
        shoot("files")
        reveal(file, in: app)
        file.tap()
        XCTAssertTrue(app.buttons["Edit"].firstMatch.waitForExistence(timeout: 10))
        shoot("file")
        app.buttons["Edit"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Save"].firstMatch.waitForExistence(timeout: 5))
        shoot("file-editor")
        app.buttons["Done"].firstMatch.tap()
        app.navigationBars["Files"].buttons["BackButton"].firstMatch.tap()

        let artifacts = app.buttons["artifacts"].firstMatch
        reveal(artifacts, in: app)
        artifacts.tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label == %@", "Release checklist")).firstMatch.waitForExistence(timeout: 10))
        shoot("artifacts")
        app.buttons.matching(NSPredicate(format: "label == %@", "Release checklist")).firstMatch.tap()
        XCTAssertTrue(app.webViews.staticTexts["Write the release notes"].firstMatch.waitForExistence(timeout: 20))
        shoot("page")
        app.buttons["Close Release checklist"].firstMatch.tap()
        app.navigationBars["Artifacts"].buttons["BackButton"].firstMatch.tap()

        let git = app.buttons["git"].firstMatch
        reveal(git, in: app)
        git.tap()
        let changed = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Uploader.swift")).firstMatch
        XCTAssertTrue(changed.waitForExistence(timeout: 10))
        shoot("git")
        app.buttons["git-branch"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Branches"].waitForExistence(timeout: 5))
        shoot("branches")
        app.navigationBars["Branches"].buttons["Close"].firstMatch.tap()
        reveal(changed, in: app)
        changed.tap()
        XCTAssertTrue(app.navigationBars["Uploader.swift"].waitForExistence(timeout: 10))
        shoot("git-diff")
        app.navigationBars["Uploader.swift"].buttons["Done"].tap()
        let message = app.descendants(matching: .any)["git-commit-message"].firstMatch
        message.tap()
        message.typeText("Retry timed-out upload chunks")
        shoot("git-message")
        app.buttons["git-commit"].tap()
        XCTAssertTrue(app.buttons["Commit"].firstMatch.waitForExistence(timeout: 5))
        shoot("commit")
        app.buttons["Commit"].firstMatch.tap()
        XCTAssertTrue(element(containing: "Committed", in: app).waitForExistence(timeout: 10))
        let compare = app.buttons["Compare"].firstMatch
        reveal(compare, in: app)
        compare.tap()
        XCTAssertTrue(app.navigationBars["Compare"].waitForExistence(timeout: 5))
        shoot("compare")
        let run = app.buttons["git-compare"].firstMatch
        reveal(run, in: app)
        run.tap()
        XCTAssertTrue(element(containing: "main → feature/mobile", in: app).waitForExistence(timeout: 10))
        shoot("compare-result")
        app.terminate()

        let list = AidenStateMatrix.launch(scenario: .full, appearance: appearance, contentSize: size, startingTab: "workspaces")
        XCTAssertTrue(element(containing: "feature/mobile", in: list).waitForExistence(timeout: 15))
        let archived = list.buttons["workspaces-archived"].firstMatch
        reveal(archived, in: list)
        archived.tap()
        list.swipeUp()
        XCTAssertTrue(element(containing: "Prototype", in: list).waitForExistence(timeout: 5))
        shoot("workspaces-archived")
        list.terminate()
    }

    // MARK: Helpers

    private func openWorkspace(in app: XCUIApplication) {
        XCTAssertTrue(app.navigationBars["Workspaces"].waitForExistence(timeout: 15), "Workspaces did not open")
        let workspace = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Aiden Agent")).firstMatch
        XCTAssertTrue(workspace.waitForExistence(timeout: 15), "No Aiden Agent workspace")
        workspace.tap()
        XCTAssertTrue(app.navigationBars["Aiden Agent"].waitForExistence(timeout: 10), "The workspace did not open")
    }

    private func openGit(in app: XCUIApplication) {
        openWorkspace(in: app)
        let git = app.buttons["git"].firstMatch
        XCTAssertTrue(git.waitForExistence(timeout: 10), "No Git on the workspace page")
        git.tap()
        XCTAssertTrue(app.navigationBars["Git"].waitForExistence(timeout: 10), "Git did not open")
        let branch = app.buttons["git-branch"].firstMatch
        XCTAssertTrue(branch.waitForExistence(timeout: 10))
        XCTAssertTrue(branch.label.contains("feature/mobile"), "Git doesn't name its branch: \(branch.label)")
    }

    private func openAdd(in app: XCUIApplication) {
        XCTAssertTrue(app.navigationBars["Workspaces"].waitForExistence(timeout: 15), "Workspaces did not open")
        app.buttons["Add workspace"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Add workspace"].waitForExistence(timeout: 5), "Add workspace didn't open")
    }

    /// Scrolls until `element` can be tapped.
    private func reveal(_ element: XCUIElement, in app: XCUIApplication) {
        for _ in 0..<8 where !(element.exists && element.isHittable) { app.swipeUp() }
    }

    private func element(containing text: String, in app: XCUIApplication) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }
}
