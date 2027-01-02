import SwiftUI
import UIKit
import XCTest
@testable import AidenOnTheGo

/// The model picker behind the composer's chip and the slider's Other models.
@MainActor
final class AidenModelPickerTests: XCTestCase {
    private func model(_ id: String, _ label: String) -> AidenModel {
        AidenModel(
            id: id, label: label, thinkingLevels: ["low", "high"],
            defaultThinkingLevel: "low", thinkingCanDisable: nil, hidden: nil
        )
    }

    private var providers: [AidenProvider] {
        [
            AidenProvider(
                id: "acme", label: "Acme", models: [model("small", "Rocket Small"), model("large", "Rocket Large")]),
            AidenProvider(id: "globex", label: "Globex", models: [model("tiny", "Comet Small")]),
        ]
    }

    private func found(_ query: String) -> [String: [String]] {
        Dictionary(
            uniqueKeysWithValues: AidenModelPickerSection.sections(providers, query: query)
                .map { ($0.id, $0.models.map(\.id)) })
    }

    func testSearchMatchesAModelsNameAndLeavesOutProvidersWithNone() {
        XCTAssertEqual(found("small"), ["acme": ["small"], "globex": ["tiny"]])
        XCTAssertEqual(found("LARGE"), ["acme": ["large"]])
        XCTAssertEqual(found("nothing like it"), [:])
    }

    func testAProvidersNameFindsAllItsModels() {
        XCTAssertEqual(found("acme"), ["acme": ["small", "large"]])
    }

    func testABlankSearchShowsEveryModelInTheMacsOrder() {
        for query in ["", "  \n"] {
            let sections = AidenModelPickerSection.sections(providers, query: query)
            XCTAssertEqual(sections.map(\.id), ["acme", "globex"])
            XCTAssertEqual(sections.flatMap(\.models).map(\.id), ["small", "large", "tiny"])
        }
    }

    /// A `Menu` built every model before it opened, so a long catalog froze
    /// the app. Opening the list costs a screenful of rows, however long it is.
    func testALongCatalogBuildsOnlyTheRowsOnScreen() throws {
        let long = (0..<50).map { provider in
            AidenProvider(
                id: "p\(provider)", label: "Provider \(provider)",
                models: (0..<12).map {
                    model("p\(provider)-m\($0)", "Model \(provider).\($0)")
                })
        }
        let scene = try XCTUnwrap(
            UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first, "no window scene"
        )
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 390, height: 844)
        window.rootViewController = UIHostingController(
            rootView: AidenModelPickerList(
                providers: long, selectedProviderId: "p0", selectedModelId: "p0-m0", selectedLevel: "low"
            ) { _, _, _ in })
        window.isHidden = false
        defer { window.isHidden = true }

        var list: UICollectionView?
        let deadline = Date().addingTimeInterval(5)
        while Date() < deadline {
            window.layoutIfNeeded()
            list = Self.collectionView(in: window)
            if list?.visibleCells.isEmpty == false { break }
            RunLoop.current.run(until: Date().addingTimeInterval(0.05))
        }

        let rows = try XCTUnwrap(list, "The picker isn't a list")
        let total = (0..<rows.numberOfSections).reduce(0) { $0 + rows.numberOfItems(inSection: $1) }
        XCTAssertGreaterThanOrEqual(total, 600, "The list doesn't hold the whole catalog")
        let built = Self.cellCount(in: rows)
        XCTAssertGreaterThan(built, 0)
        XCTAssertLessThan(built, 60, "Opening built \(built) of \(total) rows")
    }

    private static func collectionView(in view: UIView) -> UICollectionView? {
        if let found = view as? UICollectionView { return found }
        return view.subviews.lazy.compactMap { collectionView(in: $0) }.first
    }

    /// Every cell the list has made, on screen or waiting.
    private static func cellCount(in view: UIView) -> Int {
        view.subviews.reduce(view is UICollectionViewCell ? 1 : 0) { $0 + cellCount(in: $1) }
    }
}
