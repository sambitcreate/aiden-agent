import XCTest
@testable import AidenOnTheGo

/// Settings → Agent Slider: how one computer's stops are read, kept and replaced.
@MainActor
final class AidenAgentSliderSettingsModelTests: XCTestCase {
    private func catalog(_ name: String) -> AidenModelCatalog {
        AidenModelCatalog(providers: [], defaults: ["modelId": name])
    }

    private func name(_ model: AidenAgentSliderSettingsModel) -> String? { model.catalog?.defaults["modelId"] }

    private func answering(_ name: String) -> () -> AidenAgentSliderSettingsModel.Source? {
        { .init(read: { self.catalog(name) }, isCurrent: { true }) }
    }

    private func failing() -> () -> AidenAgentSliderSettingsModel.Source? {
        { .init(read: { throw URLError(.timedOut) }, isCurrent: { true }) }
    }

    func testAReadShowsTheComputersStops() async {
        let model = AidenAgentSliderSettingsModel()
        XCTAssertNil(model.catalog)
        XCTAssertNil(model.errorMessage, "nothing read and nothing wrong is the skeleton")
        await model.load(instanceId: "studio", source: answering("first"))
        XCTAssertEqual(name(model), "first")
        XCTAssertNil(model.errorMessage)
    }

    func testAFailureIsSaidAndTryAgainTakesItAwayAtOnce() async {
        let model = AidenAgentSliderSettingsModel()
        await model.load(instanceId: "studio", source: failing())
        XCTAssertEqual(model.errorMessage, AidenAgentSliderSettingsModel.couldNotLoad)
        XCTAssertNil(model.catalog)

        var during: String? = "not asked"
        await model.load(instanceId: "studio") {
            .init(read: { during = model.errorMessage; return self.catalog("second") }, isCurrent: { true })
        }
        XCTAssertNil(during, "the old failure stayed while it was asked again")
        XCTAssertEqual(name(model), "second")
    }

    func testAnotherReadOfTheSameComputerKeepsItsStopsEvenWhenItFails() async {
        let model = AidenAgentSliderSettingsModel()
        await model.load(instanceId: "studio", source: answering("first"))
        var during: String?
        await model.load(instanceId: "studio") {
            .init(read: { during = self.name(model); throw URLError(.timedOut) }, isCurrent: { true })
        }
        XCTAssertEqual(during, "first", "the stops left the screen while they were read again")
        XCTAssertEqual(name(model), "first")
        XCTAssertEqual(model.errorMessage, AidenAgentSliderSettingsModel.couldNotLoad)
    }

    func testAnotherComputerNeverShowsTheLastOnesStops() async {
        let model = AidenAgentSliderSettingsModel()
        await model.load(instanceId: "studio", source: answering("studio"))
        var during: String? = "not asked"
        await model.load(instanceId: "laptop") {
            .init(read: { during = self.name(model); throw URLError(.timedOut) }, isCurrent: { true })
        }
        XCTAssertNil(during)
        XCTAssertNil(model.catalog)
        XCTAssertEqual(model.errorMessage, AidenAgentSliderSettingsModel.couldNotLoad)
    }

    func testWithNoConnectionItSaysToConnect() async {
        let model = AidenAgentSliderSettingsModel()
        await model.load(instanceId: nil) { nil }
        XCTAssertEqual(model.errorMessage, AidenAgentSliderSettingsModel.notConnected)
        XCTAssertNil(model.catalog)
    }

    /// Leaving the page, or a newer Try again, cancels the read that is out.
    func testACancelledReadChangesNothing() async {
        let model = AidenAgentSliderSettingsModel()
        await model.load(instanceId: "studio", source: answering("first"))
        for fails in [false, true] {
            let read = Task {
                await model.load(instanceId: "studio") {
                    .init(read: {
                        withUnsafeCurrentTask { $0?.cancel() }
                        if fails { throw URLError(.cancelled) }
                        return self.catalog("late")
                    }, isCurrent: { true })
                }
            }
            await read.value
            XCTAssertEqual(name(model), "first")
            XCTAssertNil(model.errorMessage)
        }
    }

    /// Two reads of one computer overlap: only the newer one's answer shows.
    func testAnOlderReadsLateAnswerIsDropped() async {
        let model = AidenAgentSliderSettingsModel()
        await model.load(instanceId: "studio") {
            .init(read: {
                await model.load(instanceId: "studio", source: self.answering("newer"))
                return self.catalog("older")
            }, isCurrent: { true })
        }
        XCTAssertEqual(name(model), "newer")
        XCTAssertNil(model.errorMessage)
    }

    func testACancelledTryAgainLeavesTheFailureItWasAskedFrom() async {
        let model = AidenAgentSliderSettingsModel()
        await model.load(instanceId: "studio", source: failing())
        await Task {
            await model.load(instanceId: "studio") {
                .init(read: {
                    withUnsafeCurrentTask { $0?.cancel() }
                    throw URLError(.cancelled)
                }, isCurrent: { true })
            }
        }.value
        XCTAssertEqual(model.errorMessage, AidenAgentSliderSettingsModel.couldNotLoad, "no way left to try again")
    }

    /// The pairing was replaced under the same computer while it was asked, and
    /// nothing else would ask again, so the skeleton would stay for good.
    func testAReadWhoseConnectionWasReplacedAsksOverTheNewOne() async {
        let model = AidenAgentSliderSettingsModel()
        var connections = [(current: false, name: "old pairing"), (current: true, name: "new pairing")]
        await model.load(instanceId: "studio") {
            let connection = connections.removeFirst()
            return .init(read: { self.catalog(connection.name) }, isCurrent: { connection.current })
        }
        XCTAssertEqual(name(model), "new pairing")
        XCTAssertNil(model.errorMessage)

        var unpaired = [false]
        await model.load(instanceId: "studio") {
            guard let current = unpaired.popLast() else { return nil }
            return .init(read: { throw URLError(.timedOut) }, isCurrent: { current })
        }
        XCTAssertEqual(model.errorMessage, AidenAgentSliderSettingsModel.notConnected)
    }
}
