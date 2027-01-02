import XCTest
@testable import AidenOnTheGo

/// The Add Computer page: the camera leads, and the address and code fields
/// open only when the person asks for them or something they need is in them.
final class AidenAddComputerLayoutTests: XCTestCase {
    private func layout(
        camera: AidenPairingCamera = .scanning,
        isPairing: Bool = false,
        opened: Bool = false,
        pickedNearby: Bool = false,
        typed: Bool = false,
        entryError: Bool = false,
        pairingFailed: Bool = false
    ) -> AidenAddComputerLayout {
        .resolve(
            camera: camera,
            isPairing: isPairing,
            openedManualEntry: opened,
            pickedNearby: pickedNearby,
            hasTypedEntry: typed,
            hasEntryError: entryError,
            pairingFailed: pairingFailed
        )
    }

    func testThePageOpensOnTheCameraWithTheFieldsFolded() {
        let fresh = layout(camera: .scanning)
        XCTAssertTrue(fresh.viewfinderScans)
        XCTAssertEqual(fresh.caption, .pointAtCode)
        XCTAssertFalse(fresh.showsManualEntry)
        XCTAssertFalse(fresh.offersCameraSettings)

        let warming = layout(camera: .starting)
        XCTAssertFalse(warming.viewfinderScans, "no sweep before the first frame")
        XCTAssertEqual(warming.caption, .pointAtCode)
        XCTAssertFalse(warming.showsManualEntry)
    }

    func testACameraThatCannotBeUsedSaysSoAndLeavesTheOtherWaysOneTapAway() {
        let denied = layout(camera: .denied)
        XCTAssertFalse(denied.viewfinderScans)
        XCTAssertEqual(denied.caption, .cameraOff)
        XCTAssertTrue(denied.offersCameraSettings)
        XCTAssertFalse(denied.showsManualEntry)

        let missing = layout(camera: .unavailable)
        XCTAssertEqual(missing.caption, .noCamera)
        XCTAssertFalse(missing.offersCameraSettings, "Settings can't give a device a camera")
    }

    func testPairingStopsTheSweepAndSaysItIsConnecting() {
        let pairing = layout(camera: .scanning, isPairing: true)
        XCTAssertFalse(pairing.viewfinderScans)
        XCTAssertEqual(pairing.caption, .connecting)

        let pairingWithoutCamera = layout(camera: .denied, isPairing: true)
        XCTAssertEqual(pairingWithoutCamera.caption, .connecting)
        XCTAssertFalse(pairingWithoutCamera.offersCameraSettings)
    }

    func testTheFieldsOpenWhenAskedForOrWhenTheyHoldSomethingToSee() {
        XCTAssertTrue(layout(opened: true).showsManualEntry)
        XCTAssertTrue(layout(pickedNearby: true).showsManualEntry, "Use fills the address and moves to the code")
        XCTAssertTrue(layout(typed: true).showsManualEntry, "typed text is never folded away")
        XCTAssertTrue(layout(entryError: true).showsManualEntry, "a refused field shows why")
        XCTAssertTrue(
            layout(pairingFailed: true).showsManualEntry, "a failed attempt shows why, by the fields to retry with")
    }

    func testAFailedScanKeepsTheCameraLookingForAnotherCode() {
        let failed = layout(camera: .scanning, pairingFailed: true)
        XCTAssertTrue(failed.viewfinderScans)
        XCTAssertEqual(failed.caption, .pointAtCode)
    }
}
