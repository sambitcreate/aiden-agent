import UIKit
import XCTest
@testable import AidenOnTheGo

@MainActor
final class AidenMachinePreferencesTests: XCTestCase {
    private var suiteName = ""
    private var defaults: UserDefaults!

    override func setUp() {
        super.setUp()
        suiteName = "AidenMachinePreferencesTests.\(UUID().uuidString)"
        defaults = UserDefaults(suiteName: suiteName)
    }

    override func tearDown() {
        defaults.removePersistentDomain(forName: suiteName)
        defaults = nil
        super.tearDown()
    }

    private func makeStore() -> AidenMachinePreferencesStore {
        AidenMachinePreferencesStore(defaults: defaults)
    }

    // MARK: Host object IDs

    func testStorageKeyRoundTripsIDsThatContainColons() {
        let id = AidenHostObjectID(instanceId: "a:b", deviceId: "d", objectId: "bot:1:2")
        XCTAssertEqual(AidenHostObjectID(storageKey: id.storageKey), id)
        XCTAssertNotEqual(
            id.storageKey, AidenHostObjectID(instanceId: "a", deviceId: "b:d", objectId: "bot:1:2").storageKey)
    }

    func testStorageKeyCountsUTF8BytesNotCharacters() {
        let id = AidenHostObjectID(instanceId: "é", deviceId: "d", objectId: "o")
        XCTAssertEqual(id.storageKey, "2:é1:d1:o")
        XCTAssertEqual(AidenHostObjectID(storageKey: id.storageKey), id)
    }

    func testMalformedStorageKeysReturnNil() {
        let malformed = [
            "",
            "1:a1:b",  // two segments
            "1:a1:b1:c1:d",  // four segments
            "1:a1:b1:cX",  // trailing bytes
            "9:a1:b1:c",  // length runs past the end
            "x:a1:b1:c",  // non-numeric length
            "-1:a1:b1:c",  // negative length
            "1a1:b1:c",  // missing colon
            "1:a1:b1:",  // truncated payload
            "9223372036854775808:a1:b1:c",  // Int.max + 1
            "9223372036854775807:a1:b1:c",  // Int.max, far past the end
            "99999999999999999999:a1:b1:c",  // many digits, overflows Int
            "01:a1:b1:c",  // non-canonical leading zero
            "1:a01:b1:c",  // non-canonical leading zero later on
            "00:1:b1:c",  // two zeros
            "1:é1:b1:c",  // length 1 splits a two-byte character
        ]
        for key in malformed {
            XCTAssertNil(AidenHostObjectID(storageKey: key), key)
        }
    }

    func testAHostObjectIDRoundTripsThroughCodable() throws {
        let id = AidenHostObjectID(instanceId: "a:b", deviceId: "é", objectId: "bot:1")
        let data = try JSONEncoder().encode(id)
        XCTAssertEqual(try JSONDecoder().decode(AidenHostObjectID.self, from: data), id)
    }

    func testEmptySegmentsRoundTrip() {
        let id = AidenHostObjectID(instanceId: "", deviceId: "", objectId: "")
        XCTAssertEqual(id.storageKey, "0:0:0:")
        XCTAssertEqual(AidenHostObjectID(storageKey: id.storageKey), id)
    }

    // MARK: Machine preferences

    private func storeLegacy(_ json: String) {
        defaults.set(Data(json.utf8), forKey: "aiden.machine-preferences.v1")
    }

    func testANewMachineIsAnIMacInTheFirstFinish() {
        let first = makeStore().preferences(for: "m1")
        XCTAssertEqual(first.kind, .imac)
        XCTAssertEqual(first.finish, .blue)
    }

    func testTheFirstElevenMachinesEachWearADifferentFinishThenItWraps() {
        let store = makeStore()
        let finishes = (0..<11).map { store.preferences(for: "m\($0)").finish }
        XCTAssertEqual(Set(finishes).count, AidenMachineFinish.allCases.count, "\(finishes)")
        // The quiet neutrals come last, after every colour.
        XCTAssertEqual(Array(finishes.suffix(2)), [.spaceBlack, .silver])
        XCTAssertEqual(store.preferences(for: "twelfth").finish, finishes[0])
    }

    func testTheFirstFewMachinesWearFinishesFarApartInHue() {
        let store = makeStore()
        let firstFour = (0..<4).map { store.preferences(for: "m\($0)").finish }
        XCTAssertEqual(firstFour, [.blue, .orange, .green, .purple])
    }

    func testANewMachineTakesTheLeastWornFinish() {
        let store = makeStore()
        XCTAssertEqual(store.preferences(for: "m1").finish, .blue)
        XCTAssertEqual(store.preferences(for: "m2").finish, .orange)
        store.update("m2") { $0.finish = .green }
        // blue and green are taken, orange is free again.
        XCTAssertEqual(store.preferences(for: "m3").finish, .orange)
    }

    func testAnAutoAssignedFinishSurvivesANewStoreOnTheSameDefaults() {
        let first = makeStore()
        _ = first.preferences(for: "m1")
        let assigned = first.preferences(for: "m2").finish
        let relaunched = makeStore()
        XCTAssertEqual(relaunched.preferences(for: "m2").finish, assigned)
        XCTAssertEqual(relaunched.preferences(for: "m1").finish, .blue)
        XCTAssertEqual(relaunched.preferences(for: "m3").finish, .green)
    }

    func testPreferencesSurviveARelaunchAndRemoveClearsThem() {
        let first = makeStore()
        first.update("m1") {
            $0.nameOverride = "Studio"
            $0.kind = .linuxWorkstation
            $0.finish = .citrus
            $0.isHidden = true
        }
        let relaunched = makeStore()
        let restored = relaunched.preferences(for: "m1")
        XCTAssertEqual(restored.nameOverride, "Studio")
        XCTAssertEqual(restored.kind, .linuxWorkstation)
        XCTAssertEqual(restored.finish, .citrus)
        XCTAssertTrue(restored.isHidden)

        relaunched.remove("m1")
        let afterRemove = makeStore().preferences(for: "m1")
        XCTAssertNil(afterRemove.nameOverride)
        XCTAssertEqual(afterRemove.kind, .imac)
        XCTAssertFalse(afterRemove.isHidden)
    }

    func testRemoveFreesTheFinishForTheNextMachine() {
        let store = makeStore()
        _ = store.preferences(for: "m1")
        _ = store.preferences(for: "m2")
        store.remove("m1")
        XCTAssertEqual(store.preferences(for: "m3").finish, .blue)
    }

    func testEachOldSymbolOpensAsTheNearestNewDevice() {
        let legacy: [(String, AidenMachineKind)] = [
            ("desktopcomputer", .imac),
            ("macstudio", .macStudio),
            ("laptopcomputer", .macbook),
            ("macmini", .macMini),
            ("server.rack", .linuxWorkstation),
            ("house", .imac),
            ("gamecontroller", .imac),
        ]
        storeLegacy(
            "{"
                + legacy.enumerated().map { index, entry in
                    #""m\#(index)":{"symbol":"\#(entry.0)","color":"blue","isHidden":false}"#
                }.joined(separator: ",") + "}")
        let store = makeStore()
        for (index, entry) in legacy.enumerated() {
            XCTAssertEqual(store.saved(for: "m\(index)")?.kind, entry.1, entry.0)
        }
    }

    func testEachOldColourOpensAsTheNearestFinish() {
        let legacy: [(String, AidenMachineFinish)] = [
            ("blue", .blue), ("teal", .green), ("green", .green), ("amber", .yellow),
            ("orange", .orange), ("red", .orange), ("pink", .pink), ("purple", .purple),
            ("slate", .spaceBlack), ("chartreuse", .silver),
        ]
        storeLegacy(
            "{"
                + legacy.enumerated().map { index, entry in
                    #""m\#(index)":{"symbol":"desktopcomputer","color":"\#(entry.0)"}"#
                }.joined(separator: ",") + "}")
        let store = makeStore()
        for (index, entry) in legacy.enumerated() {
            XCTAssertEqual(store.saved(for: "m\(index)")?.finish, entry.1, entry.0)
        }
    }

    func testAnOldEntryKeepsItsNameAndHidingAndSavesBackInTheNewWords() throws {
        storeLegacy(
            #"{"studio":{"nameOverride":"Desk","symbol":"laptopcomputer","color":"teal","isHidden":true},"#
                + #""odd":{"symbol":42,"color":null}}"#)
        let store = makeStore()
        let studio = try XCTUnwrap(store.saved(for: "studio"))
        XCTAssertEqual(studio.nameOverride, "Desk")
        XCTAssertTrue(studio.isHidden)
        XCTAssertEqual(studio.kind, .macbook)
        XCTAssertEqual(studio.finish, .green)
        // A value of the wrong type falls back without losing the entry or its neighbour.
        let odd = try XCTUnwrap(store.saved(for: "odd"))
        XCTAssertEqual(odd.kind, .imac)
        XCTAssertEqual(odd.finish, .silver)

        store.update("studio") { $0.isHidden = false }
        let saved = try XCTUnwrap(defaults.data(forKey: "aiden.machine-preferences.v1"))
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: saved) as? [String: [String: Any]])
        XCTAssertEqual(json["studio"]?["symbol"] as? String, "macbook")
        XCTAssertEqual(json["studio"]?["color"] as? String, "green")
        XCTAssertEqual(makeStore().saved(for: "studio")?.nameOverride, "Desk")
    }

    func testEveryKindAndFinishHasItsOwnName() {
        let kinds = AidenMachineKind.allCases.map(\.title)
        XCTAssertEqual(
            kinds, ["iMac", "MacBook", "Mac mini", "Mac Studio", "Linux Mini PC", "Linux Workstation", "Linux Desktop"])
        let finishes = AidenMachineFinish.allCases.map(\.title)
        XCTAssertEqual(Set(finishes).count, finishes.count)
        XCTAssertFalse(finishes.contains(where: \.isEmpty))
    }

    func testAnEmptyNameOverrideClearsToNil() {
        let store = makeStore()
        store.update("m1") { $0.nameOverride = "Studio" }
        store.update("m1") { $0.nameOverride = "   \n " }
        XCTAssertNil(store.preferences(for: "m1").nameOverride)
        XCTAssertNil(makeStore().preferences(for: "m1").nameOverride)
    }

    func testNameOverrideIsTrimmed() {
        let store = makeStore()
        store.update("m1") { $0.nameOverride = "  Studio \n" }
        XCTAssertEqual(store.preferences(for: "m1").nameOverride, "Studio")
    }

    func testCorruptStoredPreferencesFallBackToEmpty() {
        defaults.set(Data("not json".utf8), forKey: "aiden.machine-preferences.v1")
        let store = makeStore()
        XCTAssertEqual(store.preferences(for: "m1").finish, .blue)
        XCTAssertEqual(store.preferences(for: "m1").kind, .imac)
        store.update("m1") { $0.nameOverride = "Recovered" }
        XCTAssertEqual(makeStore().preferences(for: "m1").nameOverride, "Recovered")
    }
}
