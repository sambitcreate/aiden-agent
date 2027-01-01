import CoreGraphics
import ImageIO
import Network
import UniformTypeIdentifiers
import XCTest
@testable import AidenOnTheGo

/// Contract revision 26 (`mobile-simulators-v1`): the phone simulator viewer's
/// wire shapes, MJPEG parsing, helper messages and viewer state.
final class AidenSimulatorViewerTests: XCTestCase {
    override func tearDown() {
        AidenSimulatorMockURLProtocol.handler = nil
        super.tearDown()
    }

    // MARK: Fixture

    private func fixture() throws -> [String: Any] {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        let root = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        return try XCTUnwrap(root["mobileSimulators"] as? [String: Any])
    }

    private func fixtureData(_ key: String) throws -> Data {
        try JSONSerialization.data(withJSONObject: XCTUnwrap(fixture()[key]))
    }

    private func mjpegFixture() throws -> [String: Any] {
        try XCTUnwrap(fixture()["mjpeg"] as? [String: Any])
    }

    private func base64(_ value: Any?) throws -> Data {
        try XCTUnwrap(Data(base64Encoded: XCTUnwrap(value as? String)))
    }

    private func base64List(_ value: Any?) throws -> [Data] {
        try XCTUnwrap(value as? [String]).map { try XCTUnwrap(Data(base64Encoded: $0)) }
    }

    private func screen(from value: Any?) throws -> AidenSimulatorScreenConfig? {
        guard let record = value as? [String: Any] else { return nil }
        return AidenSimulatorScreenConfig(
            width: try XCTUnwrap(record["width"] as? Double),
            height: try XCTUnwrap(record["height"] as? Double),
            orientation: try XCTUnwrap(AidenSimulatorOrientation(rawValue: XCTUnwrap(record["orientation"] as? String)))
        )
    }

    // MARK: MJPEG

    private func parse(_ chunks: [Data], boundary: String) throws -> [Data] {
        var parser = AidenMJPEGMultipartParser(boundary: boundary)
        return try chunks.flatMap { try parser.append($0) }
    }

    func testMJPEGParserEmitsExactlyTheFixtureFramesHoweverTheStreamIsChunked() throws {
        let mjpeg = try mjpegFixture()
        let boundary = AidenMJPEGMultipartParser.boundary(fromContentType: mjpeg["contentType"] as? String)
        XCTAssertEqual(boundary, "frame")
        let cases = [
            (try base64(mjpeg["streamBase64"]), try base64List(mjpeg["framesBase64"])),
            (try base64(mjpeg["unlengthedStreamBase64"]), try base64List(mjpeg["unlengthedFramesBase64"])),
        ]
        for (stream, frames) in cases {
            XCTAssertEqual(try parse([stream], boundary: boundary), frames, "whole stream")
            XCTAssertEqual(try parse(stream.map { Data([$0]) }, boundary: boundary), frames, "byte by byte")
            for split in 0...stream.count {
                XCTAssertEqual(
                    try parse([stream.prefix(split), stream.dropFirst(split)].map { Data($0) }, boundary: boundary),
                    frames,
                    "split at \(split)"
                )
            }
        }
    }

    func testMJPEGParserHonoursContentLengthWhenTheJPEGContainsTheBoundary() throws {
        let mjpeg = try mjpegFixture()
        let frames = try base64List(mjpeg["framesBase64"])
        // The fixture's second frame embeds `\r\n--frame`; a boundary scan would cut it.
        XCTAssertNotNil(frames[1].range(of: Data("\r\n--frame".utf8)))
        XCTAssertEqual(try parse([base64(mjpeg["streamBase64"])], boundary: "frame").last, frames[1])
    }

    func testMJPEGParserNeverEmitsAPartialFrame() throws {
        let mjpeg = try mjpegFixture()
        let lengthed = try base64(mjpeg["streamBase64"])
        let lengthedFrames = try base64List(mjpeg["framesBase64"])
        // Missing the last JPEG bytes: only the first frame is complete.
        XCTAssertEqual(try parse([lengthed.dropLast(4)], boundary: "frame"), [lengthedFrames[0]])

        let unlengthed = try base64(mjpeg["unlengthedStreamBase64"])
        let unlengthedFrames = try base64List(mjpeg["unlengthedFramesBase64"])
        // Without the closing delimiter the second part's end is unknown.
        let withoutTerminator = unlengthed.dropLast("\r\n--frame\r\n".utf8.count)
        XCTAssertEqual(try parse([withoutTerminator], boundary: "frame"), [unlengthedFrames[0]])

        // Every prefix yields a prefix of the frame list, never a truncated frame.
        for length in 0...lengthed.count {
            let emitted = try parse([lengthed.prefix(length)], boundary: "frame")
            XCTAssertEqual(emitted, Array(lengthedFrames.prefix(emitted.count)), "prefix \(length)")
        }
    }

    func testMJPEGParserRejectsPartsLargerThanEightMebibytes() throws {
        var lengthed = AidenMJPEGMultipartParser()
        let header = "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: \(8 * 1_048_576 + 1)\r\n\r\n"
        XCTAssertThrowsError(try lengthed.append(Data(header.utf8))) { error in
            XCTAssertEqual(error as? AidenMJPEGMultipartParser.Failure, .partTooLarge)
        }

        var unlengthed = AidenMJPEGMultipartParser()
        XCTAssertEqual(try unlengthed.append(Data("--frame\r\nContent-Type: image/jpeg\r\n\r\n".utf8)), [])
        let chunk = Data(repeating: 0xAB, count: 1_048_576)
        var thrown: Error?
        for _ in 0..<9 where thrown == nil {
            do { _ = try unlengthed.append(chunk) } catch { thrown = error }
        }
        XCTAssertEqual(thrown as? AidenMJPEGMultipartParser.Failure, .partTooLarge)
    }

    func testMJPEGBoundaryComesFromTheContentTypeHeader() throws {
        XCTAssertEqual(AidenMJPEGMultipartParser.boundary(fromContentType: nil), "frame")
        XCTAssertEqual(AidenMJPEGMultipartParser.boundary(fromContentType: "multipart/x-mixed-replace"), "frame")
        XCTAssertEqual(
            AidenMJPEGMultipartParser.boundary(fromContentType: "multipart/x-mixed-replace;boundary=\"--sim42\""),
            "sim42"
        )
        let boundary = AidenMJPEGMultipartParser.boundary(
            fromContentType: "multipart/x-mixed-replace; charset=binary; BOUNDARY=sim42"
        )
        XCTAssertEqual(boundary, "sim42")
        let jpeg = Data([0xFF, 0xD8, 0x01, 0xFF, 0xD9])
        let stream = Data("--sim42\r\nContent-Type: image/jpeg\r\n\r\n".utf8) + jpeg + Data("\r\n--sim42--\r\n".utf8)
        XCTAssertEqual(try parse([stream], boundary: boundary), [jpeg])
        // A parser expecting the default boundary sees no part at all.
        XCTAssertEqual(try parse([stream], boundary: "frame"), [])
    }

    func testDecoderMailboxKeepsOnlyTheNewestWaitingFrame() {
        var mailbox = AidenLatestFrameMailbox()
        XCTAssertTrue(mailbox.offer(Data([1])), "an idle decoder starts a pass")
        XCTAssertEqual(mailbox.take(), Data([1]))
        XCTAssertFalse(mailbox.offer(Data([2])), "a running pass picks frames up itself")
        XCTAssertFalse(mailbox.offer(Data([3])))
        XCTAssertEqual(mailbox.take(), Data([3]), "the stale frame was dropped")
        XCTAssertNil(mailbox.take())
        XCTAssertTrue(mailbox.offer(Data([4])), "the pass ended, so the next frame starts another")
    }

    func testDecodedFramesWaitForTheMainThreadOneAtATime() {
        let slot = AidenLatestFrameSlot<Int>()
        // The first frame schedules the only hop; frames decoded while it waits replace it.
        XCTAssertTrue(slot.offer(1))
        XCTAssertFalse(slot.offer(2))
        XCTAssertFalse(slot.offer(3))
        XCTAssertEqual(slot.take(), 3)
        // Nothing is left behind, and the next frame schedules a new hop.
        XCTAssertNil(slot.take())
        XCTAssertTrue(slot.offer(4))
        XCTAssertEqual(slot.take(), 4)

        // A stalled main thread: thousands of frames from the decoder schedule one hop.
        let stalled = AidenLatestFrameSlot<Int>()
        let hops = NSLock()
        var scheduled = 0
        DispatchQueue.concurrentPerform(iterations: 2_000) { index in
            if stalled.offer(index) { hops.withLock { scheduled += 1 } }
        }
        XCTAssertEqual(scheduled, 1)
        XCTAssertNotNil(stalled.take())
        XCTAssertNil(stalled.take())
    }

    func testFrameDecoderDecodesARealJPEG() throws {
        let data = NSMutableData()
        let context = try XCTUnwrap(CGContext(
            data: nil, width: 6, height: 4, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
        ))
        context.setFillColor(red: 1, green: 0, blue: 0, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 6, height: 4))
        let image = try XCTUnwrap(context.makeImage())
        let destination = try XCTUnwrap(CGImageDestinationCreateWithData(data as CFMutableData, UTType.jpeg.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(destination, image, nil)
        XCTAssertTrue(CGImageDestinationFinalize(destination))

        let decoded = try XCTUnwrap(AidenSimulatorFrameDecoder.decode(data as Data))
        XCTAssertEqual(decoded.width, 6)
        XCTAssertEqual(decoded.height, 4)
        XCTAssertNil(AidenSimulatorFrameDecoder.decode(Data([0xFF, 0xD8, 0xFF, 0xD9])))
    }

    // MARK: Helper messages

    private func message(for vector: [String: Any]) throws -> Data {
        let command = try XCTUnwrap(vector["command"] as? [String: Any])
        let screen = try screen(from: vector["screen"])
        switch command["kind"] as? String {
        case "hardwareKeyboard":
            return AidenSimulatorHelperMessage.hardwareKeyboard(enabled: try XCTUnwrap(command["enabled"] as? Bool))
        case "touch":
            let phase = try XCTUnwrap(AidenSimulatorTouchPhase(rawValue: XCTUnwrap(command["phase"] as? String)))
            return AidenSimulatorHelperMessage.touch(
                phase,
                x: try XCTUnwrap(command["x"] as? Double),
                y: try XCTUnwrap(command["y"] as? Double),
                screen: screen
            )
        case "button":
            let button: AidenSimulatorButton
            switch command["button"] as? String {
            case "home": button = .home
            case "lock": button = .lock
            case "appSwitcher": button = .appSwitcher
            default: throw XCTSkip("Unknown button in fixture")
            }
            return AidenSimulatorHelperMessage.button(button)
        case "rotate":
            return AidenSimulatorHelperMessage.rotate(from: screen)
        default:
            XCTFail("Unknown command \(command)")
            return Data()
        }
    }

    func testHelperMessagesMatchEveryFixtureVector() throws {
        let vectors = try XCTUnwrap(fixture()["inputMessages"] as? [[String: Any]])
        XCTAssertFalse(vectors.isEmpty)
        for vector in vectors {
            let encoded = try message(for: vector)
            XCTAssertEqual(encoded.first, try XCTUnwrap((vector["tag"] as? NSNumber)?.uint8Value), "\(vector)")
            let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded.dropFirst()) as? NSDictionary)
            let expected = try XCTUnwrap(vector["payload"] as? NSDictionary)
            XCTAssertEqual(payload, expected, "\(vector["command"] ?? "")")
        }
    }

    func testRetryBudgetRefillsOnlyAfterAStableConnection() {
        typealias Policy = AidenSimulatorInputRetryPolicy
        var budget = AidenSimulatorRetryBudget()
        // Connected, then dropped well after the stable interval: one retry, again and again.
        for round in 0..<3 {
            let start = Double(round) * 100
            budget.succeeded(at: start)
            let used = budget.ended(at: start + AidenSimulatorRetryBudget.stableInterval + 1)
            XCTAssertEqual(Policy.decision(closeCode: 1001, httpStatus: 101, retriesUsed: used), .retry(after: 1), "drop \(round)")
            budget.spend()
        }

        // A connection that drops right after connecting keeps its spent budget and gives up.
        var flapping = AidenSimulatorRetryBudget()
        flapping.succeeded(at: 0)
        XCTAssertEqual(flapping.ended(at: 1), 0)
        flapping.spend()
        flapping.succeeded(at: 2)
        XCTAssertEqual(Policy.decision(closeCode: 1001, httpStatus: 101, retriesUsed: flapping.ended(at: 3)), .giveUp)

        // A connection that never succeeded never refills.
        var never = AidenSimulatorRetryBudget()
        never.spend()
        XCTAssertEqual(never.ended(at: 1_000), 1)
    }

    func testTouchTrackerPairsEveryBeginWithOneEndEvenWhenTheGestureIsCancelled() {
        typealias Touch = AidenSimulatorTouchTracker.Touch
        var tracker = AidenSimulatorTouchTracker()
        // A touch that starts in the letterbox never begins.
        XCTAssertNil(tracker.changed(inside: nil, clamped: CGPoint(x: 0, y: 0.5)))
        XCTAssertNil(tracker.ended(clamped: CGPoint(x: 0, y: 0.5)))

        XCTAssertEqual(tracker.changed(inside: CGPoint(x: 0.2, y: 0.3), clamped: CGPoint(x: 0.2, y: 0.3)),
                       Touch(phase: .begin, point: CGPoint(x: 0.2, y: 0.3)))
        // Once down, the finger follows the clamped point off the frame's edge.
        XCTAssertEqual(tracker.changed(inside: nil, clamped: CGPoint(x: 1, y: 0.4)),
                       Touch(phase: .move, point: CGPoint(x: 1, y: 0.4)))

        // The system cancels the gesture (edge swipe, Notification Center): no onEnded.
        // The finger is lifted where it last was, exactly once.
        XCTAssertEqual(tracker.cancel(), Touch(phase: .end, point: CGPoint(x: 1, y: 0.4)))
        XCTAssertNil(tracker.cancel())
        XCTAssertNil(tracker.ended(clamped: CGPoint(x: 1, y: 0.4)))

        // The next touch begins again rather than moving a finger the helper already lifted.
        XCTAssertEqual(tracker.changed(inside: CGPoint(x: 0.5, y: 0.5), clamped: CGPoint(x: 0.5, y: 0.5))?.phase, .begin)
        // A normal end followed by the gesture state reset sends one end, not two.
        XCTAssertEqual(tracker.ended(clamped: CGPoint(x: 0.6, y: 0.5)), Touch(phase: .end, point: CGPoint(x: 0.6, y: 0.5)))
        XCTAssertNil(tracker.cancel())

        // A dropped socket forgets the contact without sending anything.
        _ = tracker.changed(inside: CGPoint(x: 0.1, y: 0.1), clamped: CGPoint(x: 0.1, y: 0.1))
        tracker.reset()
        XCTAssertFalse(tracker.isTracking)
        XCTAssertEqual(tracker.changed(inside: CGPoint(x: 0.1, y: 0.2), clamped: CGPoint(x: 0.1, y: 0.2))?.phase, .begin)
    }

    func testTouchesAreClampedToTheFrame() throws {
        let encoded = AidenSimulatorHelperMessage.touch(.move, x: -0.2, y: 1.7, screen: nil)
        let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded.dropFirst()) as? [String: Any])
        XCTAssertEqual(payload["x"] as? Double, 0)
        XCTAssertEqual(payload["y"] as? Double, 1)
    }

    func testScreenConfigDecodingMatchesEveryFixtureVector() throws {
        let vectors = try XCTUnwrap(fixture()["screenConfigs"] as? [[String: Any]])
        XCTAssertFalse(vectors.isEmpty)
        for vector in vectors {
            let tag = try XCTUnwrap((vector["tag"] as? NSNumber)?.uint8Value)
            let payload = try JSONSerialization.data(withJSONObject: XCTUnwrap(vector["payload"]))
            let decoded = AidenSimulatorHelperMessage.screenConfig(from: Data([tag]) + payload)
            XCTAssertEqual(decoded, try screen(from: vector["screen"]), "\(vector)")
        }
        XCTAssertNil(AidenSimulatorHelperMessage.screenConfig(from: Data([0x82]) + Data("not json".utf8)))
        XCTAssertNil(AidenSimulatorHelperMessage.screenConfig(
            from: Data([0x82]) + Data(#"{"width":true,"height":10,"orientation":"portrait"}"#.utf8)
        ))
    }

    func testInputCloseRefusalsStopAndOtherClosesRetryOnce() {
        typealias Policy = AidenSimulatorInputRetryPolicy
        for code in [1008, 4401] {
            XCTAssertEqual(Policy.decision(closeCode: code, httpStatus: nil, retriesUsed: 0), .refused)
        }
        // A dropped socket is not a refusal: the HTTP status says when the upgrade was refused.
        XCTAssertEqual(Policy.decision(closeCode: 1006, httpStatus: 101, retriesUsed: 0), .retry(after: 1))
        for status in [401, 403] {
            XCTAssertEqual(Policy.decision(closeCode: nil, httpStatus: status, retriesUsed: 0), .refused)
        }
        XCTAssertEqual(Policy.decision(closeCode: 1001, httpStatus: 101, retriesUsed: 0), .retry(after: 1))
        XCTAssertEqual(Policy.decision(closeCode: nil, httpStatus: nil, retriesUsed: 0), .retry(after: 1))
        XCTAssertEqual(Policy.decision(closeCode: 1001, httpStatus: 101, retriesUsed: 1), .giveUp)
    }

    // MARK: Listing

    func testFixtureListingDecodesChatDevicesAndToolVersions() throws {
        let listing = try AidenRemoteJSONDecoder.decode(AidenSimulatorListing.self, from: fixtureData("listing"))
        XCTAssertTrue(listing.sharing)
        XCTAssertEqual(listing.status, .ready)
        XCTAssertEqual(listing.devices.map(\.platform), [.ios, .ios, .android, .android])
        XCTAssertEqual(listing.devices.map(\.kind), [.iphone, .ipad, .other, .other])
        XCTAssertEqual(listing.devices.map(\.booted), [true, false, true, false])
        // A stopped emulator is listed by its AVD name, as the desktop lists it.
        XCTAssertEqual(listing.devices.last?.id, "Pixel_9_API_35")
        XCTAssertEqual(listing.devices.filter(\.platform.isViewableOnPhone).count, 2)
        XCTAssertEqual(listing.chatDevices.map(\.name), ["iPhone 17 Pro", "Pixel 9"])
        XCTAssertEqual(listing.toolVersions, AidenSimulatorToolVersions(hub: "0.12.0", agent: "0.21.12"))
        XCTAssertTrue(listing.showsChatDeviceButton)
        XCTAssertEqual(listing.defaultViewerDeviceId, "5A0C1F3E-0000-4000-8000-000000000001")

        let off = try AidenRemoteJSONDecoder.decode(AidenSimulatorListing.self, from: fixtureData("sharingOff"))
        XCTAssertFalse(off.sharing)
        XCTAssertTrue(off.devices.isEmpty)
        XCTAssertFalse(off.showsChatDeviceButton)
        XCTAssertNil(off.defaultViewerDeviceId)

        let opened = try AidenRemoteJSONDecoder.decode(AidenSimulatorOpenResponse.self, from: fixtureData("openResponse"))
        XCTAssertTrue(opened.device.booted)
        XCTAssertEqual(opened.device.kind, .ipad)
        XCTAssertTrue(try AidenRemoteJSONDecoder.decode(
            AidenSimulatorShutdownResponse.self,
            from: fixtureData("shutdownResponse")
        ).ok)
        XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(
            AidenSimulatorShutdownResponse.self,
            from: Data(#"{"ok":false}"#.utf8)
        ))
    }

    private func mutatedListing(_ mutate: (inout [String: Any]) -> Void) throws -> Data {
        var listing = try XCTUnwrap(fixture()["listing"] as? [String: Any])
        mutate(&listing)
        return try JSONSerialization.data(withJSONObject: listing)
    }

    private func mutateFirstDevice(_ listing: inout [String: Any], _ change: (inout [String: Any]) -> Void) {
        var devices = listing["devices"] as? [[String: Any]] ?? []
        change(&devices[0])
        listing["devices"] = devices
    }

    func testUnknownPlatformKindAndStatusDoNotFailTheListing() throws {
        let data = try mutatedListing { listing in
            listing["status"] = "warming-up"
            listing["futureField"] = ["nested": true]
            mutateFirstDevice(&listing) { device in
                device["platform"] = "visionos"
                device["kind"] = "headset"
                device["futureField"] = 1
            }
        }
        let listing = try AidenRemoteJSONDecoder.decode(AidenSimulatorListing.self, from: data)
        XCTAssertEqual(listing.status, .unavailable)
        XCTAssertEqual(listing.devices[0].platform, .other("visionos"))
        XCTAssertFalse(listing.devices[0].platform.isViewableOnPhone)
        XCTAssertEqual(listing.devices[0].kind, .other)
        XCTAssertEqual(listing.devices.count, 4)
    }

    func testIdentifiersFollowTheDesktopDevicePattern() {
        for id in ["5A0C1F3E-0000-4000-8000-000000000001", "emulator-5554", "Pixel_9_API_35", "Pixel.9", "a"] {
            XCTAssertTrue(AidenSimulatorDevice.isValidIdentifier(id), id)
        }
        for id in ["", ".hidden", "_x", "-flag", "../etc/passwd", "bad id", "a/b", String(repeating: "a", count: 129)] {
            XCTAssertFalse(AidenSimulatorDevice.isValidIdentifier(id), id)
        }
    }

    func testListingSkipsDevicesItCannotUseAndKeepsTheRest() throws {
        let skipped: [(String, Data)] = [
            ("bad id", try mutatedListing { listing in mutateFirstDevice(&listing) { $0["id"] = "../etc/passwd" } }),
            ("long id", try mutatedListing { listing in
                mutateFirstDevice(&listing) { $0["id"] = String(repeating: "a", count: 129) }
            }),
            ("missing platform", try mutatedListing { listing in mutateFirstDevice(&listing) { $0["platform"] = nil } }),
            ("missing booted", try mutatedListing { listing in mutateFirstDevice(&listing) { $0["booted"] = nil } }),
        ]
        for (label, data) in skipped {
            let listing = try AidenRemoteJSONDecoder.decode(AidenSimulatorListing.self, from: data)
            XCTAssertEqual(
                listing.devices.map(\.id),
                ["5A0C1F3E-0000-4000-8000-000000000002", "emulator-5554", "Pixel_9_API_35"],
                label
            )
            // The skipped device leaves the chat; the emulator keeps the button.
            XCTAssertEqual(listing.chatDeviceIds, ["emulator-5554"], label)
            XCTAssertTrue(listing.showsChatDeviceButton, label)
        }
        let duplicate = try AidenRemoteJSONDecoder.decode(
            AidenSimulatorListing.self,
            from: mutatedListing { listing in
                var devices = listing["devices"] as? [[String: Any]] ?? []
                devices.append(devices[0])
                listing["devices"] = devices
            }
        )
        XCTAssertEqual(duplicate.devices.count, 4)

        let rejected: [(String, Data)] = [
            ("missing sharing", try mutatedListing { $0["sharing"] = nil }),
            ("devices while sharing off", try mutatedListing { $0["sharing"] = false }),
        ]
        for (label, data) in rejected {
            XCTAssertThrowsError(try AidenRemoteJSONDecoder.decode(AidenSimulatorListing.self, from: data), label)
        }
        // A chat id that is not a listed device is dropped, not trusted.
        let badChatId = try AidenRemoteJSONDecoder.decode(
            AidenSimulatorListing.self,
            from: mutatedListing { $0["chatDeviceIds"] = ["bad id", "emulator-5554"] }
        )
        XCTAssertEqual(badChatId.chatDeviceIds, ["emulator-5554"])
        // A chat id the listing does not contain is dropped, not trusted.
        let stray = try AidenRemoteJSONDecoder.decode(
            AidenSimulatorListing.self,
            from: mutatedListing { $0["chatDeviceIds"] = ["emulator-5554", "Missing-Device"] }
        )
        XCTAssertEqual(stray.chatDeviceIds, ["emulator-5554"])
        XCTAssertEqual(stray.defaultViewerDeviceId, "emulator-5554")
    }

    func testRetryRefetchKeepsTheChatAttachment() throws {
        let chatListing = try AidenRemoteJSONDecoder.decode(AidenSimulatorListing.self, from: fixtureData("listing"))
        let refreshed = try AidenRemoteJSONDecoder.decode(
            AidenSimulatorListing.self,
            from: mutatedListing { listing in
                listing["chatDeviceIds"] = nil
                listing["toolVersions"] = nil
                listing["devices"] = (listing["devices"] as? [[String: Any]])?.filter { $0["id"] as? String != "emulator-5554" }
            }
        )
        let merged = refreshed.keepingChatDevices(of: chatListing)
        XCTAssertEqual(merged.chatDeviceIds, ["5A0C1F3E-0000-4000-8000-000000000001"])
        XCTAssertEqual(merged.toolVersions, chatListing.toolVersions)
    }

    // MARK: Client

    private func makeClient() -> AidenRemoteClient {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [AidenSimulatorMockURLProtocol.self]
        return AidenRemoteClient(
            endpoint: URL(string: "https://aiden.test:7443/api/aiden/v1")!,
            credential: "device-credential",
            session: URLSession(configuration: configuration)
        )
    }

    private static func response(_ request: URLRequest, status: Int = 200, data: Data) -> (HTTPURLResponse, Data) {
        (HTTPURLResponse(
            url: request.url!,
            statusCode: status,
            httpVersion: nil,
            headerFields: ["Content-Type": "application/json"]
        )!, data)
    }

    func testClientRoutesListOpenAndShutdownThroughTheSimulatorEndpoints() async throws {
        let listingData = try fixtureData("listing")
        let openData = try fixtureData("openResponse")
        let shutdownData = try fixtureData("shutdownResponse")
        var requests: [String] = []
        var openBodies: [NSDictionary] = []
        AidenSimulatorMockURLProtocol.handler = { request in
            let url = try XCTUnwrap(request.url)
            requests.append("\(request.httpMethod ?? "?") \(url.path)?\(url.query ?? "")")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Protocol-Version"), "1")
            switch (request.httpMethod, url.path) {
            case ("GET", "/api/aiden/v1/simulators"):
                return Self.response(request, data: listingData)
            case ("POST", "/api/aiden/v1/simulators/open"):
                let body = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.body(of: request)) as? NSDictionary)
                openBodies.append(body)
                XCTAssertGreaterThanOrEqual(request.timeoutInterval, 120)
                return Self.response(request, data: openData)
            case ("POST", "/api/aiden/v1/simulators/shutdown"):
                let body = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.body(of: request)) as? NSDictionary)
                XCTAssertEqual(body, ["deviceId": "5A0C1F3E-0000-4000-8000-000000000001"])
                return Self.response(request, data: shutdownData)
            default:
                XCTFail("Unexpected request \(url)")
                return Self.response(request, status: 500, data: Data("{}".utf8))
            }
        }
        let client = makeClient()
        let listing = try await client.simulators(chatId: "chat_fixture_01")
        XCTAssertEqual(listing.chatDeviceIds.count, 2)
        _ = try await client.simulators()
        let opened = try await client.openSimulator(deviceId: "5A0C1F3E-0000-4000-8000-000000000002")
        XCTAssertTrue(opened.booted)
        XCTAssertEqual(openBodies, [["deviceId": "5A0C1F3E-0000-4000-8000-000000000002"]])
        try await client.shutdownSimulator(deviceId: "5A0C1F3E-0000-4000-8000-000000000001")
        XCTAssertEqual(requests, [
            "GET /api/aiden/v1/simulators?chatId=chat_fixture_01",
            "GET /api/aiden/v1/simulators?",
            "POST /api/aiden/v1/simulators/open?",
            "POST /api/aiden/v1/simulators/shutdown?",
        ])

        // An open response naming another device is a contract violation.
        do {
            _ = try await client.openSimulator(deviceId: "5A0C1F3E-0000-4000-8000-000000000009")
            XCTFail("Expected a mismatched device to be rejected")
        } catch {
            XCTAssertEqual((error as? AidenRemoteClientError)?.errorDescription, AidenRemoteClientError.invalidResponse.errorDescription)
        }
        // An unsafe device id never reaches the network.
        let before = requests.count
        do {
            try await client.shutdownSimulator(deviceId: "../escape")
            XCTFail("Expected an unsafe device id to be rejected")
        } catch {}
        XCTAssertEqual(requests.count, before)
    }

    func testRefusalsAndSharingOffMapToTheirViewerMessages() async throws {
        let refusal = try fixtureData("refusal")
        AidenSimulatorMockURLProtocol.handler = { request in
            if request.url?.path.hasSuffix("/shutdown") == true {
                return Self.response(request, status: 404, data: Data(
                    #"{"error":{"code":"not_found","message":"Simulator sharing is off on this Mac.","requestId":"r1","retryable":false}}"#.utf8
                ))
            }
            return Self.response(request, status: 403, data: refusal)
        }
        let client = makeClient()
        do {
            _ = try await client.simulators(chatId: "chat_fixture_01")
            XCTFail("Expected a refusal")
        } catch {
            XCTAssertEqual(AidenSimulatorViewerCopy.message(for: error), AidenSimulatorViewerCopy.refused)
        }
        do {
            try await client.shutdownSimulator(deviceId: "5A0C1F3E-0000-4000-8000-000000000001")
            XCTFail("Expected sharing off")
        } catch {
            XCTAssertEqual(AidenSimulatorViewerCopy.message(for: error), AidenSimulatorViewerCopy.sharingOff)
        }
        XCTAssertEqual(AidenSimulatorViewerCopy.message(for: URLError(.timedOut)), AidenSimulatorViewerCopy.generic)
        XCTAssertEqual(AidenSimulatorViewerCopy.message(for: AidenSimulatorStreamFailure(httpStatus: 403)), AidenSimulatorViewerCopy.refused)
        XCTAssertEqual(AidenSimulatorViewerCopy.message(for: AidenSimulatorStreamFailure(httpStatus: 404)), AidenSimulatorViewerCopy.sharingOff)
        XCTAssertEqual(AidenSimulatorViewerCopy.message(for: AidenSimulatorStreamFailure(httpStatus: 429)), AidenSimulatorViewerCopy.generic)
    }

    func testHubRelayRequestsCarryCredentialsAndNoOrigin() throws {
        let client = makeClient()
        let deviceId = "5A0C1F3E-0000-4000-8000-000000000001"
        let routes = try XCTUnwrap(fixture()["hubRoutes"] as? [String: String])

        let stream = try client.simulatorStreamRequest(deviceId: deviceId)
        XCTAssertEqual(stream.httpMethod, "GET")
        XCTAssertEqual(stream.url?.scheme, "https")
        XCTAssertEqual(stream.url?.port, 7443)
        let mjpeg = try XCTUnwrap(routes["mjpeg"]).replacingOccurrences(of: "{deviceId}", with: deviceId)
        XCTAssertEqual(stream.url?.path, "/api/aiden/v1" + mjpeg)
        let socket = try client.simulatorInputRequest(deviceId: deviceId)
        XCTAssertEqual(socket.url?.scheme, "wss")
        XCTAssertEqual(socket.url?.host, "aiden.test")
        XCTAssertEqual(socket.url?.port, 7443)
        let input = try XCTUnwrap(routes["input"]).replacingOccurrences(of: "{deviceId}", with: deviceId)
        XCTAssertEqual(
            "\(try XCTUnwrap(socket.url?.path))?\(try XCTUnwrap(socket.url?.query))",
            "/api/aiden/v1" + input
        )
        for request in [stream, socket] {
            XCTAssertEqual(request.value(forHTTPHeaderField: "Authorization"), "Bearer device-credential")
            XCTAssertEqual(request.value(forHTTPHeaderField: "Aiden-Protocol-Version"), "1")
            XCTAssertNil(request.value(forHTTPHeaderField: "Origin"))
            XCTAssertFalse(request.url?.absoluteString.contains("device-credential") ?? true, "no credential in URLs")
        }
        XCTAssertThrowsError(try client.simulatorStreamRequest(deviceId: "a/b"))
        XCTAssertThrowsError(try client.simulatorInputRequest(deviceId: "a&b=c"))
        // A client without pinned trust cannot open the viewer's own session.
        XCTAssertThrowsError(try client.makeSimulatorTransport())
    }

    func testServerAdvertisesTheViewerOnlyWithItsFeatureToken() throws {
        func server(features: [String]) throws -> AidenServer {
            let json = """
            {"protocolVersion":1,"instanceId":"instance-sim","name":"Sim Mac","appVersion":"1.0",
            "capabilities":["server:read","simulators:mobile"],"serverCapabilities":["server:read","simulators:mobile"],
            "features":\(String(decoding: try JSONSerialization.data(withJSONObject: features), as: UTF8.self)),
            "connectionMode":"lan","serverTime":"2026-10-08T10:00:00Z"}
            """
            return try AidenRemoteJSONDecoder.decode(AidenServer.self, from: Data(json.utf8))
        }
        let feature = try XCTUnwrap(fixture()["feature"] as? String)
        XCTAssertTrue(try server(features: [feature]).supportsMobileSimulators)
        XCTAssertFalse(try server(features: ["phone-run-control-v1"]).supportsMobileSimulators)
        XCTAssertEqual(
            AidenRemoteCapability.simulatorsMobile.rawValue,
            try XCTUnwrap(fixture()["capability"] as? String)
        )
    }

    // MARK: Viewer state

    func testControlsGreetWhileConnectingThenHideOnceInputConnects() {
        var controls = AidenSimulatorControlsState()
        XCTAssertTrue(controls.isVisible)
        XCTAssertFalse(controls.showsBackdrop, "no backdrop to dismiss before input works")

        controls.apply(.backdropTapped)
        XCTAssertTrue(controls.isVisible, "the backdrop cannot hide controls while connecting")

        controls.apply(.inputConnected)
        XCTAssertFalse(controls.isVisible)
        XCTAssertTrue(controls.inputConnected)

        controls.apply(.toggle)
        XCTAssertTrue(controls.isVisible)
        XCTAssertTrue(controls.showsBackdrop)
        controls.apply(.backdropTapped)
        XCTAssertFalse(controls.isVisible)

        controls.apply(.reveal)
        XCTAssertTrue(controls.isVisible)
        controls.apply(.toggle)
        XCTAssertFalse(controls.isVisible)

        controls.apply(.inputDisconnected)
        XCTAssertTrue(controls.isVisible, "a lost socket brings the controls back")
        XCTAssertFalse(controls.inputConnected)

        controls.apply(.inputConnected)
        controls.apply(.connecting)
        XCTAssertTrue(controls.isVisible, "reloading shows the controls again")
        XCTAssertFalse(controls.showsBackdrop)
    }

    func testShakeNeedsTwoStrongJoltsWithinTheWindowAndThenCoolsDown() {
        var detector = AidenShakeDetector()
        // Resting phone: 1 g of gravity, never a jolt.
        XCTAssertFalse(detector.ingest(x: 0, y: 0, z: -1, timestamp: 0))
        XCTAssertFalse(detector.ingest(x: 0, y: 0, z: -1, timestamp: 0.05))

        // A single jolt is a bump, not a shake.
        XCTAssertFalse(detector.ingest(x: 1.5, y: 0, z: -1.2, timestamp: 1.0))
        // A second jolt within 600 ms completes the shake.
        XCTAssertTrue(detector.ingest(x: -1.6, y: 0.2, z: -1.0, timestamp: 1.4))

        // Cooldown: two more jolts within a second of the shake are ignored.
        XCTAssertFalse(detector.ingest(x: 2, y: 0, z: 0, timestamp: 1.6))
        XCTAssertFalse(detector.ingest(x: 2, y: 0, z: 0, timestamp: 1.8))

        // After the cooldown, jolts farther apart than 600 ms never pair up.
        XCTAssertFalse(detector.ingest(x: 2, y: 0, z: 0, timestamp: 3.0))
        XCTAssertFalse(detector.ingest(x: 2, y: 0, z: 0, timestamp: 3.7))
        XCTAssertFalse(detector.ingest(x: 2, y: 0, z: 0, timestamp: 4.4))

        // Below the 1.8 g threshold nothing counts, however often.
        var calm = AidenShakeDetector()
        for step in 0..<20 {
            XCTAssertFalse(calm.ingest(x: 1.0, y: 1.0, z: 0.9, timestamp: Double(step) * 0.05))
        }
    }

    func testTouchMappingFollowsTheAspectFitFrameAndIgnoresTheLetterbox() throws {
        // A 1:2 frame in a 300x300 container is 150x300, centered at x 75...225.
        let imageSize = CGSize(width: 1206, height: 2412)
        let container = CGSize(width: 300, height: 300)
        XCTAssertEqual(
            AidenSimulatorTouchMapping.fittedRect(imageSize: imageSize, in: container),
            CGRect(x: 75, y: 0, width: 150, height: 300)
        )
        let center = try XCTUnwrap(AidenSimulatorTouchMapping.normalizedPoint(
            CGPoint(x: 150, y: 150), imageSize: imageSize, container: container
        ))
        XCTAssertEqual(center.x, 0.5, accuracy: 0.0001)
        XCTAssertEqual(center.y, 0.5, accuracy: 0.0001)
        let corner = try XCTUnwrap(AidenSimulatorTouchMapping.normalizedPoint(
            CGPoint(x: 112.5, y: 225), imageSize: imageSize, container: container
        ))
        XCTAssertEqual(corner.x, 0.25, accuracy: 0.0001)
        XCTAssertEqual(corner.y, 0.75, accuracy: 0.0001)
        XCTAssertNil(AidenSimulatorTouchMapping.normalizedPoint(
            CGPoint(x: 20, y: 150), imageSize: imageSize, container: container
        ), "letterbox touches never reach the device")
        XCTAssertEqual(
            AidenSimulatorTouchMapping.normalizedPoint(
                CGPoint(x: 20, y: 400), imageSize: imageSize, container: container, clamped: true
            ),
            CGPoint(x: 0, y: 1),
            "a drag that leaves the frame stays pinned to its edge"
        )
        XCTAssertNil(AidenSimulatorTouchMapping.normalizedPoint(
            CGPoint(x: 1, y: 1), imageSize: .zero, container: container
        ))
    }

    func testRawPortraitFramesAreShownTurnedToTheDeviceOrientation() {
        // serve-sim's raw portrait framebuffer, 1:2, in a square 400-point viewer.
        let raw = CGSize(width: 100, height: 200)
        let container = CGSize(width: 400, height: 400)
        let upright = CGRect(x: 100, y: 0, width: 200, height: 400)
        let sideways = CGRect(x: 0, y: 100, width: 400, height: 200)
        let cases: [(AidenSimulatorOrientation, AidenSimulatorDisplayRotation, CGRect)] = [
            (.portrait, .none, upright),
            (.landscapeLeft, .clockwise, sideways),
            (.portraitUpsideDown, .halfTurn, upright),
            (.landscapeRight, .counterClockwise, sideways),
        ]
        for (orientation, rotation, rect) in cases {
            let screen = AidenSimulatorScreenConfig(width: 1206, height: 2622, orientation: orientation)
            XCTAssertEqual(AidenSimulatorDisplayRotation(screen: screen), rotation, "\(orientation)")
            XCTAssertEqual(
                AidenSimulatorTouchMapping.displayRect(imageSize: raw, rotation: rotation, in: container),
                rect,
                "\(orientation)"
            )
        }
        // A landscape-sized config already streams landscape frames: nothing turns.
        let rotated = AidenSimulatorScreenConfig(width: 2622, height: 1206, orientation: .landscapeLeft)
        XCTAssertEqual(AidenSimulatorDisplayRotation(screen: rotated), .none)
        XCTAssertEqual(
            AidenSimulatorTouchMapping.displayRect(
                imageSize: CGSize(width: 200, height: 100), rotation: .none, in: container
            ),
            sideways
        )
        XCTAssertEqual(AidenSimulatorDisplayRotation(screen: nil), .none)
    }

    func testATapLandsOnTheRawPixelShownUnderIt() throws {
        // Draw raw pixels the way the viewer does (unturned size, turned about the
        // shown rect's center), then tap there: the encoded touch must name the
        // same raw pixel.
        let raw = CGSize(width: 1206, height: 2622)
        let container = CGSize(width: 390, height: 700)
        let rawPoints = [CGPoint(x: 0.25, y: 0.75), CGPoint(x: 0.1, y: 0.2), CGPoint(x: 0.9, y: 0.6)]
        for orientation in AidenSimulatorOrientation.allCases {
            let screen = AidenSimulatorScreenConfig(width: raw.width, height: raw.height, orientation: orientation)
            let rotation = AidenSimulatorDisplayRotation(screen: screen)
            let shown = AidenSimulatorTouchMapping.displayRect(imageSize: raw, rotation: rotation, in: container)
            let drawn = rotation.isSideways
                ? CGSize(width: shown.height, height: shown.width)
                : shown.size
            let turn = CGAffineTransform(rotationAngle: rotation.degrees * .pi / 180)
            for rawPoint in rawPoints {
                let offset = CGPoint(x: (rawPoint.x - 0.5) * drawn.width, y: (rawPoint.y - 0.5) * drawn.height)
                    .applying(turn)
                let location = CGPoint(x: shown.midX + offset.x, y: shown.midY + offset.y)
                let tap = try XCTUnwrap(AidenSimulatorTouchMapping.normalizedPoint(
                    location, imageSize: raw, rotation: rotation, container: container
                ), "\(orientation) \(rawPoint)")
                let encoded = AidenSimulatorHelperMessage.touch(.begin, x: tap.x, y: tap.y, screen: screen)
                let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded.dropFirst()) as? [String: Any])
                XCTAssertEqual(try XCTUnwrap(payload["x"] as? Double), rawPoint.x, accuracy: 0.0001, "\(orientation)")
                XCTAssertEqual(try XCTUnwrap(payload["y"] as? Double), rawPoint.y, accuracy: 0.0001, "\(orientation)")
            }
        }
    }

    func testFixtureTouchVectorsTappedOnTheShownFrameEncodeTheirPayloads() throws {
        let vectors = try XCTUnwrap(fixture()["inputMessages"] as? [[String: Any]])
        let container = CGSize(width: 390, height: 700)
        var checked = 0
        for vector in vectors {
            let command = try XCTUnwrap(vector["command"] as? [String: Any])
            guard command["kind"] as? String == "touch", let screen = try screen(from: vector["screen"]) else { continue }
            let phase = try XCTUnwrap(AidenSimulatorTouchPhase(rawValue: XCTUnwrap(command["phase"] as? String)))
            // The fixture's command point is in the displayed frame.
            let imageSize = CGSize(width: screen.width, height: screen.height)
            let rotation = AidenSimulatorDisplayRotation(screen: screen)
            let shown = AidenSimulatorTouchMapping.displayRect(imageSize: imageSize, rotation: rotation, in: container)
            let shownX = try XCTUnwrap(command["x"] as? Double)
            let shownY = try XCTUnwrap(command["y"] as? Double)
            let location = CGPoint(x: shown.minX + shownX * shown.width, y: shown.minY + shownY * shown.height)
            let tap = try XCTUnwrap(AidenSimulatorTouchMapping.normalizedPoint(
                location, imageSize: imageSize, rotation: rotation, container: container
            ))
            let encoded = AidenSimulatorHelperMessage.touch(phase, x: tap.x, y: tap.y, screen: screen)
            let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded.dropFirst()) as? [String: Any])
            let expected = try XCTUnwrap(vector["payload"] as? [String: Any])
            XCTAssertEqual(payload["type"] as? String, expected["type"] as? String)
            XCTAssertEqual(try XCTUnwrap(payload["x"] as? Double), try XCTUnwrap(expected["x"] as? Double), accuracy: 0.0001)
            XCTAssertEqual(try XCTUnwrap(payload["y"] as? Double), try XCTUnwrap(expected["y"] as? Double), accuracy: 0.0001)
            checked += 1
        }
        XCTAssertGreaterThanOrEqual(checked, 5, "every orientation vector is exercised")
    }

    func testRotationCyclesThroughTheFourOrientations() {
        XCTAssertEqual(
            AidenSimulatorOrientation.allCases.map(\.next),
            [.landscapeLeft, .portraitUpsideDown, .landscapeRight, .portrait]
        )
    }

    private static func body(of request: URLRequest) -> Data {
        if let body = request.httpBody { return body }
        guard let stream = request.httpBodyStream else { return Data() }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4_096)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            guard count > 0 else { break }
            data.append(buffer, count: count)
        }
        return data
    }
}

private final class AidenSimulatorMockURLProtocol: URLProtocol, @unchecked Sendable {
    static var handler: ((URLRequest) throws -> (HTTPURLResponse, Data))?

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let handler = Self.handler else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }
        do {
            let (response, data) = try handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}
}

// MARK: - One stream connection

/// A stream's connection as the test plays it: nothing arrives until told.
private final class AidenSimulatorStreamStub: URLProtocol {
    private static let lock = NSLock()
    private static var loading: AidenSimulatorStreamStub?

    static var current: AidenSimulatorStreamStub? {
        get { lock.withLock { loading } }
        set { lock.withLock { loading = newValue } }
    }

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() { Self.current = self }
    override func stopLoading() {}

    func respond(_ status: Int = 200) {
        client?.urlProtocol(self, didReceive: HTTPURLResponse(
            url: request.url!, statusCode: status, httpVersion: nil,
            headerFields: ["Content-Type": "multipart/x-mixed-replace; boundary=sim"]
        )!, cacheStoragePolicy: .notAllowed)
    }

    func send(_ data: Data) { client?.urlProtocol(self, didLoad: data) }
    func sendPart(_ jpeg: Data) {
        send(Data("--sim\r\nContent-Type: image/jpeg\r\nContent-Length: \(jpeg.count)\r\n\r\n".utf8) + jpeg + Data("\r\n".utf8))
    }

    func finish() { client?.urlProtocolDidFinishLoading(self) }
}

/// The names of the events a stream or socket sent, in order.
private final class AidenSimulatorEventLog: @unchecked Sendable {
    private let lock = NSLock()
    private var names: [String] = []
    var all: [String] { lock.withLock { names } }
    func add(_ name: String) { lock.withLock { names.append(name) } }

    func add(_ event: AidenSimulatorFrameStream.Event) {
        switch event {
        case .receiving: add("receiving")
        case .frame(let image): add("frame \(image.width)")
        case .failed(let failure): add("failed \(failure)")
        }
    }

    func add(_ event: AidenSimulatorInputSocket.Event) {
        switch event {
        case .connected: add("connected")
        case .screen(let screen): add("screen \(Int(screen.width))x\(Int(screen.height))")
        case .closed(let code, let status): add("closed \(code.map(String.init) ?? "-") \(status.map(String.init) ?? "-")")
        }
    }
}

private func aidenTestJPEG(width: Int, height: Int) throws -> Data {
    let data = NSMutableData()
    let context = try XCTUnwrap(CGContext(
        data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
    ))
    context.setFillColor(red: 0, green: 0, blue: 1, alpha: 1)
    context.fill(CGRect(x: 0, y: 0, width: width, height: height))
    let destination = try XCTUnwrap(CGImageDestinationCreateWithData(data as CFMutableData, UTType.jpeg.identifier as CFString, 1, nil))
    CGImageDestinationAddImage(destination, try XCTUnwrap(context.makeImage()), nil)
    XCTAssertTrue(CGImageDestinationFinalize(destination))
    return data as Data
}

@MainActor
private func aidenEventually(
    _ what: String,
    file: StaticString = #filePath,
    line: UInt = #line,
    _ condition: () -> Bool
) async {
    for _ in 0..<600 {
        if condition() { return }
        try? await Task.sleep(for: .milliseconds(5))
    }
    XCTFail("timed out waiting for \(what)", file: file, line: line)
}

@MainActor
final class AidenSimulatorConnectionTests: XCTestCase {
    override func tearDown() {
        AidenSimulatorStreamStub.current = nil
        super.tearDown()
    }

    private func transport(stubbed: Bool = true) -> AidenSimulatorTransport {
        AidenSimulatorTransport(
            trust: AidenSimulatorTransportTrust(host: "aiden.test", port: 7443, fingerprint: "pin", policy: .system),
            protocolClasses: stubbed ? [AidenSimulatorStreamStub.self] : nil
        )
    }

    private func openStream(_ log: AidenSimulatorEventLog, on transport: AidenSimulatorTransport) async throws
        -> (stream: AidenSimulatorFrameStream, connection: AidenSimulatorStreamStub) {
        let stream = transport.makeFrameStream(request: URLRequest(url: URL(string: "https://aiden.test:7443/stream.mjpeg")!)) { log.add($0) }
        stream.start()
        await aidenEventually("the request") { AidenSimulatorStreamStub.current != nil }
        return (stream, try XCTUnwrap(AidenSimulatorStreamStub.current))
    }

    private func settle() async { try? await Task.sleep(for: .milliseconds(60)) }

    func testAStreamSaysOnceThatBytesArriveThenSendsFramesUntilItDrops() async throws {
        let log = AidenSimulatorEventLog()
        let transport = transport()
        let (stream, connection) = try await openStream(log, on: transport)
        connection.respond()
        connection.sendPart(try aidenTestJPEG(width: 6, height: 4))
        await aidenEventually("the first frame") { log.all.count == 2 }
        connection.sendPart(try aidenTestJPEG(width: 8, height: 4))
        await aidenEventually("the second frame") { log.all.count == 3 }
        connection.finish()
        await aidenEventually("the end") { log.all.count == 4 }
        XCTAssertEqual(log.all, ["receiving", "frame 6", "frame 8", "failed disconnected"])
        stream.cancel()
        await settle()
        XCTAssertEqual(log.all.count, 4)
    }

    func testARefusedStreamEndsOnce() async throws {
        for (status, failure) in [(403, "refused"), (404, "notFound"), (429, "capacity"), (500, "status(500)")] {
            AidenSimulatorStreamStub.current = nil
            let log = AidenSimulatorEventLog()
            let transport = transport()
            let (_, connection) = try await openStream(log, on: transport)
            connection.respond(status)
            await aidenEventually("the refusal") { !log.all.isEmpty }
            await settle()
            XCTAssertEqual(log.all, ["failed \(failure)"])
        }
    }

    func testAPartOverTheLimitEndsTheStreamOnce() async throws {
        let log = AidenSimulatorEventLog()
        let transport = transport()
        let (_, connection) = try await openStream(log, on: transport)
        connection.respond()
        connection.send(Data("--sim\r\nContent-Type: image/jpeg\r\nContent-Length: 99999999\r\n\r\n".utf8))
        await aidenEventually("the end") { log.all.count >= 2 }
        await settle()
        XCTAssertEqual(log.all, ["receiving", "failed partTooLarge"])
    }

    func testACancelledStreamSaysNothingMore() async throws {
        let log = AidenSimulatorEventLog()
        let transport = transport()
        let (stream, connection) = try await openStream(log, on: transport)
        connection.respond()
        connection.sendPart(try aidenTestJPEG(width: 6, height: 4))
        await aidenEventually("the first frame") { log.all.count == 2 }
        stream.cancel()
        connection.finish()
        await settle()
        XCTAssertEqual(log.all, ["receiving", "frame 6"])
    }

    func testAFrameStillDecodingWhenTheStreamDropsIsntShownAfterIt() async throws {
        let big = try aidenTestJPEG(width: 7_000, height: 7_000)
        let clock = ContinuousClock()
        let decoding = clock.measure { _ = AidenSimulatorFrameDecoder.decode(big) }
        let log = AidenSimulatorEventLog()
        let transport = transport()
        let (stream, connection) = try await openStream(log, on: transport)
        connection.respond()
        connection.sendPart(big)
        connection.finish()
        await aidenEventually("the drop") { log.all.contains("failed disconnected") }
        try await Task.sleep(for: decoding * 3 + .milliseconds(200))
        XCTAssertEqual(log.all.last, "failed disconnected")
        // The viewer still holds it then.
        stream.cancel()
    }

    // MARK: The input socket

    private func openSocket(_ log: AidenSimulatorEventLog, to port: UInt16, on transport: AidenSimulatorTransport) -> AidenSimulatorInputSocket {
        transport.makeInputSocket(request: URLRequest(url: URL(string: "ws://127.0.0.1:\(port)/ws")!)) { log.add($0) }
    }

    func testASocketSendsOnlyWhileItIsOpenAndClosesQuietlyWhenAsked() async throws {
        let helper = try await SimulatorHelperServer.started()
        let log = AidenSimulatorEventLog()
        let transport = transport(stubbed: false)
        let socket = openSocket(log, to: helper.port, on: transport)
        socket.send(Data([1]))
        socket.start()
        socket.send(Data([2]))
        await aidenEventually("the socket to open") { log.all == ["connected"] }
        socket.send(Data([3]))
        await aidenEventually("the message") { helper.received.count == 2 }
        XCTAssertEqual(helper.received, [AidenSimulatorHelperMessage.hardwareKeyboard(enabled: false), Data([3])])

        helper.send(Data([0x82]) + Data(#"{"width":1206,"height":2622,"orientation":"portrait"}"#.utf8))
        await aidenEventually("the screen") { log.all.count == 2 }
        XCTAssertEqual(log.all.last, "screen 1206x2622")

        socket.close()
        socket.send(Data([4]))
        await settle()
        XCTAssertEqual(log.all.count, 2, "closing it itself isn't news")
        XCTAssertEqual(helper.received.count, 2)
    }

    func testTheHelperClosingASocketIsReportedOnceWithItsCode() async throws {
        let helper = try await SimulatorHelperServer.started()
        let log = AidenSimulatorEventLog()
        let transport = transport(stubbed: false)
        let socket = openSocket(log, to: helper.port, on: transport)
        socket.start()
        await aidenEventually("the socket to open") { log.all == ["connected"] }
        helper.close(code: 4401)
        await aidenEventually("the close") { log.all.count == 2 }
        await settle()
        XCTAssertEqual(log.all, ["connected", "closed 4401 101"])
        socket.close()
        await settle()
        XCTAssertEqual(log.all.count, 2)
    }

    func testASocketNothingAnswersIsReportedClosedOnce() async throws {
        let helper = try await SimulatorHelperServer.started()
        let port = helper.port
        helper.stop()
        await settle()
        let log = AidenSimulatorEventLog()
        let transport = transport(stubbed: false)
        openSocket(log, to: port, on: transport).start()
        await aidenEventually("the failure") { !log.all.isEmpty }
        await settle()
        XCTAssertEqual(log.all, ["closed - -"])
    }
}

// MARK: - The machines

final class AidenSimulatorMachineTests: XCTestCase {
    private typealias Stream = AidenSimulatorFrameStreamMachine
    private typealias Socket = AidenSimulatorInputSocketMachine
    private typealias Viewer = AidenSimulatorViewerMachine

    private func name(_ event: Any) -> String { Mirror(reflecting: event).children.first?.label ?? "\(event)" }

    func testEveryStreamStateAnswersTheEventsItAllowsAndRefusesTheRest() {
        let states: [(Stream.State, [Stream.Event])] = [
            (.ready, []), (.connecting, [.start]), (.receiving, [.start, .bytes]),
            (.finished, [.start, .bytes, .completed]), (.finished, [.start, .cancel]),
        ]
        let events: [Stream.Event] = [.start, .refused(.capacity), .bytes, .unreadable, .frame, .completed, .cancel]
        let lost = Stream.Effect.reportFailure(.disconnected)
        for (state, path) in states {
            var start = Stream()
            for event in path { _ = start.handle(event) }
            XCTAssertEqual(start.state, state)
            let allowed: [String: (Stream.State, [Stream.Effect])] = switch state {
            case .ready: ["start": (.connecting, [.connect]), "cancel": (.finished, [.disconnect])]
            case .connecting: [
                "refused": (.finished, [.reportFailure(.capacity), .disconnect]), "bytes": (.receiving, [.reportReceiving]),
                "completed": (.finished, [lost]), "cancel": (.finished, [.disconnect]),
            ]
            case .receiving: [
                "bytes": (.receiving, []), "unreadable": (.finished, [.reportFailure(.partTooLarge), .disconnect]),
                "frame": (.receiving, [.reportFrame]), "completed": (.finished, [lost]), "cancel": (.finished, [.disconnect]),
            ]
            case .finished: [
                "refused": (.finished, []), "bytes": (.finished, []), "unreadable": (.finished, []),
                "frame": (.finished, []), "completed": (.finished, []), "cancel": (.finished, []),
            ]
            }
            for event in events {
                _ = AidenMachineTrace.take(from: Stream.self)
                var machine = start
                let effects = machine.handle(event)
                let answer = allowed[name(event)]
                XCTAssertEqual(machine.state, answer?.0 ?? state, "\(state) + \(event)")
                XCTAssertEqual(effects, answer?.1 ?? [], "\(state) + \(event)")
                XCTAssertEqual(AidenMachineTrace.take(from: Stream.self).map(\.event), answer == nil ? [name(event)] : [], "\(state)")
            }
        }
    }

    func testEverySocketStateAnswersTheEventsItAllowsAndRefusesTheRest() {
        let screen = AidenSimulatorScreenConfig(width: 1206, height: 2622, orientation: .portrait)
        let states: [(Socket.State, [Socket.Event])] = [
            (.ready, []), (.connecting, [.start]), (.open, [.start, .opened]),
            (.closing(code: 4401), [.start, .opened, .peerClosed(code: 4401)]), (.closed, [.start, .close]),
        ]
        let events: [Socket.Event] = [
            .start, .opened, .screen(screen), .peerClosed(code: 1001), .completed(httpStatus: 101), .close,
        ]
        for (state, path) in states {
            var start = Socket()
            for event in path { _ = start.handle(event) }
            XCTAssertEqual(start.state, state)
            let allowed: [String: (Socket.State, [Socket.Effect])] = switch state {
            case .ready: ["start": (.connecting, [.connect]), "close": (.closed, [.disconnect])]
            case .connecting: [
                "opened": (.open, [.turnHardwareKeyboardOff, .reportConnected]), "screen": (.connecting, [.reportScreen(screen)]),
                "peerClosed": (.closing(code: 1001), []), "completed": (.closed, [.reportClosed(code: nil, httpStatus: 101)]),
                "close": (.closed, [.disconnect]),
            ]
            case .open: [
                "screen": (.open, [.reportScreen(screen)]), "peerClosed": (.closing(code: 1001), []),
                "completed": (.closed, [.reportClosed(code: nil, httpStatus: 101)]), "close": (.closed, [.disconnect]),
            ]
            case .closing: [
                "screen": (.closing(code: 4401), [.reportScreen(screen)]),
                "completed": (.closed, [.reportClosed(code: 4401, httpStatus: 101)]), "close": (.closed, [.disconnect]),
            ]
            case .closed: [
                "opened": (.closed, []), "screen": (.closed, []), "peerClosed": (.closed, []),
                "completed": (.closed, []), "close": (.closed, []),
            ]
            }
            for event in events {
                _ = AidenMachineTrace.take(from: Socket.self)
                var machine = start
                let effects = machine.handle(event)
                let answer = allowed[name(event)]
                XCTAssertEqual(machine.state, answer?.0 ?? state, "\(state) + \(event)")
                XCTAssertEqual(effects, answer?.1 ?? [], "\(state) + \(event)")
                XCTAssertEqual(AidenMachineTrace.take(from: Socket.self).map(\.event), answer == nil ? [name(event)] : [], "\(state)")
            }
        }
    }

    // MARK: The viewer's

    private let phone = AidenSimulatorDevice(id: "phone", name: "iPhone", platform: .ios, version: "26.0", booted: true, kind: .iphone)
    private var phoneOff: AidenSimulatorDevice {
        AidenSimulatorDevice(id: "phone", name: "iPhone", platform: .ios, version: "26.0", booted: false, kind: .iphone)
    }

    /// One viewer in each state, all but the first two on run 1.
    private var everyViewer: [String: Viewer] {
        let live: [Viewer.Event] = [.activate(.device(phone))]
        let connecting = live + [.bytesArrived(1)]
        let connected = connecting + [.inputOpened(1, at: 0)]
        return [
            "away": [],
            "on the Mac": [.activate(.openOnMac)],
            "failed": live + [.streamEnded(1, .refused, at: 0)],
            "booting": [.activate(.device(phoneOff))],
            "waiting for bytes": live,
            "connecting input": connecting,
            "connected": connected,
            "reopening input": connected + [.inputEnded(1, closeCode: nil, httpStatus: nil, at: 1)],
            "without input": connected + [.inputEnded(1, closeCode: 4401, httpStatus: nil, at: 1)],
            "reopening the stream": connected + [.streamEnded(1, .disconnected, at: 1)],
        ].mapValues { (events: [Viewer.Event]) in
            var machine = Viewer()
            for event in events { _ = machine.handle(event) }
            return machine
        }
    }

    private let screen = AidenSimulatorScreenConfig(width: 1206, height: 2622, orientation: .portrait)

    private func everyRunEvent(_ id: Int) -> [Viewer.Event] {
        [
            .booted(id), .bootRefused(id, message: "No"), .bytesArrived(id), .frameArrived(id, at: 2),
            .streamEnded(id, .disconnected, at: 2), .streamUnavailable(id, message: "No"), .streamDue(id),
            .inputOpened(id, at: 2), .screenReported(id, screen), .inputEnded(id, closeCode: nil, httpStatus: nil, at: 2),
            .inputUnavailable(id, message: "No"), .inputDue(id),
        ]
    }

    func testEveryViewerStateAnswersTheEventsOfItsRunAndRefusesTheRest() {
        let openInput = Viewer.Effect.openInput(1, deviceId: "phone")
        let openStream = Viewer.Effect.openStream(1, deviceId: "phone")
        let streamDropped: [Viewer.Effect] = [.dropStream, .reopenStream(1, after: 1)]
        let live: [String: [Viewer.Effect]] = [
            "bytesArrived": [], "frameArrived": [.showFrame], "streamEnded": streamDropped, "streamUnavailable": [], "inputDue": [],
        ]
        let answers: [String: [String: [Viewer.Effect]]] = [
            "booting": ["booted": [openStream], "bootRefused": []],
            "failed": [
                "bytesArrived": [], "frameArrived": [], "streamEnded": [], "inputOpened": [],
                "screenReported": [], "inputEnded": [],
            ],
            "waiting for bytes": live.merging(["bytesArrived": [openInput]]) { $1 },
            "connecting input": live.merging([
                "inputOpened": [.inputOpened], "screenReported": [.setScreen(screen)],
                "inputEnded": [.inputEnded, .reopenInput(1, after: 1)], "inputUnavailable": [.showInputMessage("No")],
            ]) { $1 },
            "connected": live.merging([
                "screenReported": [.setScreen(screen)], "inputEnded": [.inputEnded, .reopenInput(1, after: 1)],
            ]) { $1 },
            "reopening input": live.merging(["inputDue": [openInput]]) { $1 },
            "without input": live,
            "reopening the stream": live.merging(["streamDue": [openStream], "frameArrived": [], "bytesArrived": [openInput]]) { $1 }
                .filter { $0.key != "streamEnded" },
        ]
        for (label, start) in everyViewer where start.run != nil {
            for event in everyRunEvent(1) {
                _ = AidenMachineTrace.take(from: Viewer.self)
                var machine = start
                let effects = machine.handle(event)
                if let expected = answers[label]?[name(event)] {
                    XCTAssertEqual(effects, expected, "\(label) + \(event)")
                    XCTAssertEqual(AidenMachineTrace.take(from: Viewer.self), [], "\(label) + \(event)")
                } else {
                    XCTAssertEqual(effects, [], "\(label) + \(event)")
                    XCTAssertEqual(machine, start, "\(label) + \(event)")
                    XCTAssertEqual(AidenMachineTrace.take(from: Viewer.self).map(\.event), [name(event)], "\(label) + \(event)")
                }
            }
        }
    }

    func testAnEarlierRunsEventsChangeNothingInAViewer() {
        _ = AidenMachineTrace.take(from: Viewer.self)
        for (label, start) in everyViewer {
            for event in everyRunEvent(99) {
                var machine = start
                XCTAssertEqual(machine.handle(event), [], "\(label) + \(event)")
                XCTAssertEqual(machine, start, "\(label) + \(event)")
            }
        }
        XCTAssertEqual(AidenMachineTrace.take(from: Viewer.self), [], "a late answer is normal")
    }

    func testEveryViewerStateStartsOverLeavesAndShutsDown() {
        for (label, start) in everyViewer {
            let isAway = start.state == .away
            var machine = start
            let wasRun = start.run
            let restarted = machine.handle(.restart(.device(phone)))
            if isAway {
                XCTAssertEqual(restarted, [], label)
                XCTAssertEqual(machine, start, label)
            } else {
                XCTAssertEqual(restarted.prefix(2), [.release, .resetInput], label)
                XCTAssertNotEqual(machine.run, wasRun, label)
                XCTAssertEqual(machine.phase, .connecting, label)
            }

            machine = start
            let activated = machine.handle(.activate(.openOnMac))
            XCTAssertEqual(activated, isAway ? [.release, .resetInput] : [], label)
            XCTAssertEqual(machine.phase, isAway ? .openOnMac : start.phase, label)

            machine = start
            XCTAssertEqual(machine.handle(.deactivate), isAway ? [] : [.liftFinger, .release], label)
            XCTAssertEqual(machine.state, .away, label)
            XCTAssertEqual(machine.phase, [.connecting, .streaming].contains(start.phase) ? .idle : start.phase, label)

            machine = start
            XCTAssertEqual(machine.handle(.shutDown(phone, isPicked: true)), [.release, .clearFrame, .markShutDown(phone)], label)
            XCTAssertEqual(machine.phase, .shutDown("iPhone"), label)
            XCTAssertNil(machine.run, label)

            machine = start
            XCTAssertEqual(machine.handle(.shutDown(phone, isPicked: false)), [.markShutDown(phone)], label)
            XCTAssertEqual(machine, start, label)
        }
    }

    func testAListingThatCantBeReadShowsOnlyWhereNothingStreams() {
        for (label, start) in everyViewer {
            var machine = start
            let effects = machine.handle(.listingFailed(message: "No"))
            if start.run == nil || label == "failed" {
                XCTAssertEqual(effects, [], label)
                XCTAssertEqual(machine.phase, .failed("No"), label)
            } else {
                XCTAssertEqual(effects, [.alert("No")], label)
                XCTAssertEqual(machine, start, label)
            }
        }
    }

    func testALateFrameDoesntEarnTheStreamAnotherRetry() {
        var machine = everyViewer["reopening the stream"]!
        XCTAssertEqual(machine.handle(.frameArrived(1, at: 2)), [])
        _ = machine.handle(.streamDue(1))
        XCTAssertEqual(machine.handle(.streamEnded(1, .disconnected, at: 9)), [.dropStream])
    }

    func testAStreamThatHeldForAWhileMayDropAgain() {
        var machine = everyViewer["reopening the stream"]!
        _ = machine.handle(.streamDue(1))
        _ = machine.handle(.frameArrived(1, at: 10))
        XCTAssertEqual(machine.handle(.streamEnded(1, .disconnected, at: 15)), [.dropStream, .reopenStream(1, after: 1)])
        _ = machine.handle(.streamDue(1))
        _ = machine.handle(.frameArrived(1, at: 20))
        XCTAssertEqual(machine.handle(.streamEnded(1, .disconnected, at: 24)), [.dropStream])
        XCTAssertEqual(machine.phase, .failed(AidenSimulatorViewerCopy.generic))
    }
}

/// A WebSocket server on this machine, standing in for the simulator helper.
private final class SimulatorHelperServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "SimulatorHelperServer")
    private let lock = NSLock()
    private var connection: NWConnection?
    private var messages: [Data] = []

    var port: UInt16 { listener.port?.rawValue ?? 0 }
    var received: [Data] { lock.withLock { messages } }

    private init() throws {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        parameters.defaultProtocolStack.applicationProtocols.insert(NWProtocolWebSocket.Options(), at: 0)
        listener = try NWListener(using: parameters)
        listener.newConnectionHandler = { [weak self] connection in
            guard let self else { return }
            lock.withLock { self.connection = connection }
            connection.start(queue: queue)
            receive(on: connection)
        }
    }

    deinit { stop() }

    static func started() async throws -> SimulatorHelperServer {
        let server = try SimulatorHelperServer()
        server.listener.start(queue: server.queue)
        await aidenEventually("the helper to listen") { server.port != 0 && server.listener.state == .ready }
        return server
    }

    func send(_ data: Data) {
        let context = NWConnection.ContentContext(identifier: "data", metadata: [NWProtocolWebSocket.Metadata(opcode: .binary)])
        lock.withLock { connection }?.send(content: data, contentContext: context, completion: .contentProcessed { _ in })
    }

    func close(code: UInt16) {
        let metadata = NWProtocolWebSocket.Metadata(opcode: .close)
        metadata.closeCode = .privateCode(code)
        let context = NWConnection.ContentContext(identifier: "close", metadata: [metadata])
        lock.withLock { connection }?.send(content: nil, contentContext: context, completion: .contentProcessed { _ in })
    }

    func stop() {
        lock.withLock { connection }?.cancel()
        listener.cancel()
    }

    private func receive(on connection: NWConnection) {
        connection.receiveMessage { [weak self] data, _, _, error in
            guard let self, error == nil else { return }
            if let data, !data.isEmpty { lock.withLock { self.messages.append(data) } }
            receive(on: connection)
        }
    }
}

// MARK: - One viewer session

private final class FakeSimulatorStream: AidenSimulatorFrameSource {
    let url: URL
    private let onEvent: @Sendable (AidenSimulatorFrameStream.Event) -> Void
    private(set) var isStarted = false
    private(set) var isCancelled = false

    init(url: URL, onEvent: @escaping @Sendable (AidenSimulatorFrameStream.Event) -> Void) {
        self.url = url
        self.onEvent = onEvent
    }

    func start() { isStarted = true }
    func cancel() { isCancelled = true }
    func say(_ event: AidenSimulatorFrameStream.Event) { onEvent(event) }
}

private final class FakeSimulatorSocket: AidenSimulatorInputChannel {
    private let onEvent: @Sendable (AidenSimulatorInputSocket.Event) -> Void
    private(set) var sent: [Data] = []
    private(set) var isClosed = false

    init(onEvent: @escaping @Sendable (AidenSimulatorInputSocket.Event) -> Void) { self.onEvent = onEvent }

    func start() {}
    func send(_ message: Data) { sent.append(message) }
    func close() { isClosed = true }
    func say(_ event: AidenSimulatorInputSocket.Event) { onEvent(event) }
}

private final class FakeSimulatorTransport: AidenSimulatorViewerTransport {
    private(set) var streams: [FakeSimulatorStream] = []
    private(set) var sockets: [FakeSimulatorSocket] = []
    private(set) var closes = 0

    func openFrames(
        request: URLRequest,
        onEvent: @escaping @Sendable (AidenSimulatorFrameStream.Event) -> Void
    ) -> any AidenSimulatorFrameSource {
        streams.append(FakeSimulatorStream(url: request.url!, onEvent: onEvent))
        return streams.last!
    }

    func openInput(
        request: URLRequest,
        onEvent: @escaping @Sendable (AidenSimulatorInputSocket.Event) -> Void
    ) -> any AidenSimulatorInputChannel {
        sockets.append(FakeSimulatorSocket(onEvent: onEvent))
        return sockets.last!
    }

    func close() { closes += 1 }
}

@MainActor
final class AidenSimulatorViewerModelTests: XCTestCase {
    private static let phone = AidenSimulatorDevice(id: "phone", name: "iPhone", platform: .ios, version: "26.0", booted: true, kind: .iphone)
    private static let tablet = AidenSimulatorDevice(id: "tablet", name: "iPad", platform: .ios, version: "26.0", booted: true, kind: .ipad)
    private static let pixel = AidenSimulatorDevice(id: "pixel", name: "Pixel", platform: .android, version: "16", booted: true, kind: .other)

    private let transport = FakeSimulatorTransport()
    private let pauses = Pauses()
    private let mac = Mac()

    /// The waits before a dropped connection is opened again.
    @MainActor
    private final class Pauses {
        private var waiting: [CheckedContinuation<Void, Never>] = []
        var count: Int { waiting.count }
        func wait(_ delay: TimeInterval) async { await withCheckedContinuation { waiting.append($0) } }
        func elapse() {
            let held = waiting
            waiting = []
            held.forEach { $0.resume() }
        }
    }

    /// The simulator routes, with an answer that can be held back.
    private final class Mac: @unchecked Sendable {
        private let lock = NSLock()
        private var seen: [String] = []
        private var refused = false
        let held = DispatchSemaphore(value: 0)
        private var holds = false
        var listing = #"{"sharing":true,"status":"ready","devices":[]}"#

        var requests: [String] { lock.withLock { seen } }
        func refuse(_ value: Bool = true) { lock.withLock { refused = value } }
        /// The next answers wait for `held`.
        func hold() { lock.withLock { holds = true } }
        func release() {
            lock.withLock { holds = false }
            held.signal()
        }

        func answer(_ request: URLRequest) throws -> (HTTPURLResponse, Data) {
            let path = request.url!.lastPathComponent
            let (fails, waits) = lock.withLock { () -> (Bool, Bool) in
                seen.append(path)
                return (refused, holds)
            }
            if waits { held.wait() }
            let body = switch path {
            case "open": #"{"device":{"id":"phone","name":"iPhone","platform":"ios","version":"26.0","booted":true,"kind":"iphone"}}"#
            case "shutdown": #"{"ok":true}"#
            default: listing
            }
            if fails { throw URLError(.timedOut) }
            return (HTTPURLResponse(
                url: request.url!, statusCode: 200, httpVersion: nil, headerFields: ["Content-Type": "application/json"]
            )!, Data(body.utf8))
        }
    }

    override func setUp() {
        super.setUp()
        AidenSimulatorMockURLProtocol.handler = { [mac] in try mac.answer($0) }
    }

    override func tearDown() {
        mac.release()
        AidenSimulatorMockURLProtocol.handler = nil
        super.tearDown()
    }

    private func listing(
        _ devices: [AidenSimulatorDevice]? = nil,
        sharing: Bool = true,
        chat: [String] = []
    ) -> AidenSimulatorListing {
        AidenSimulatorListing(sharing: sharing, status: .ready, devices: devices ?? [Self.phone, Self.tablet, Self.pixel], chatDeviceIds: chat)
    }

    private func viewer(_ listing: AidenSimulatorListing? = nil) -> AidenSimulatorViewerModel {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.protocolClasses = [AidenSimulatorMockURLProtocol.self]
        let client = AidenRemoteClient(
            endpoint: URL(string: "https://aiden.test:7443/api/aiden/v1")!,
            credential: "device-credential",
            session: URLSession(configuration: configuration)
        )
        return AidenSimulatorViewerModel(
            client: client,
            listing: listing ?? self.listing(),
            makeTransport: { [transport] in transport },
            pause: pauses.wait
        )
    }

    private func off(_ device: AidenSimulatorDevice) -> AidenSimulatorDevice {
        AidenSimulatorDevice(
            id: device.id, name: device.name, platform: device.platform, version: device.version, booted: false, kind: device.kind
        )
    }

    private func picture(_ width: Int = 4) throws -> CGImage {
        try XCTUnwrap(AidenSimulatorFrameDecoder.decode(aidenTestJPEG(width: width, height: 4)))
    }

    /// Lets events that hop to the main queue land.
    private func settle() async { try? await Task.sleep(for: .milliseconds(30)) }

    /// A viewer showing the phone, with its input connected.
    private func streamingViewer(_ listing: AidenSimulatorListing? = nil) async throws -> AidenSimulatorViewerModel {
        let model = viewer(listing)
        model.activate()
        await aidenEventually("the stream to open") { transport.streams.count == 1 && model.phase == .connecting }
        transport.streams[0].say(.receiving)
        await aidenEventually("the socket to open") { transport.sockets.count == 1 }
        transport.sockets[0].say(.connected)
        transport.streams[0].say(.frame(try picture()))
        await aidenEventually("the picture") { model.phase == .streaming && model.inputConnected }
        return model
    }

    func testAViewerConnectsThenShowsFramesAndTakesTouches() async throws {
        let model = viewer()
        XCTAssertEqual(model.phase, .idle)
        XCTAssertEqual(model.selectedDeviceId, "phone")
        model.activate()
        model.activate()
        await aidenEventually("the stream to open") { transport.streams.count == 1 && model.phase == .connecting }
        XCTAssertTrue(transport.streams[0].isStarted)
        XCTAssertTrue(transport.streams[0].url.path.contains("/helper/phone/"))
        XCTAssertTrue(transport.sockets.isEmpty, "input waits for the picture's bytes")

        transport.streams[0].say(.receiving)
        transport.streams[0].say(.receiving)
        await aidenEventually("the socket to open") { transport.sockets.count == 1 }
        model.home()
        XCTAssertTrue(transport.sockets[0].sent.isEmpty, "nothing is sent before input connects")
        transport.sockets[0].say(.connected)
        transport.sockets[0].say(.screen(AidenSimulatorScreenConfig(width: 1206, height: 2622, orientation: .portrait)))
        await aidenEventually("input") { model.inputConnected && model.screen != nil }
        XCTAssertFalse(model.controls.isVisible)
        XCTAssertEqual(model.phase, .connecting, "only a frame is streaming")

        transport.streams[0].say(.frame(try picture()))
        await aidenEventually("the picture") { model.phase == .streaming }
        XCTAssertNotNil(model.frame)
        model.home()
        XCTAssertEqual(transport.sockets[0].sent, [AidenSimulatorHelperMessage.button(.home)])
        await settle()
        XCTAssertEqual(transport.streams.count, 1)
        XCTAssertEqual(transport.sockets.count, 1)
        XCTAssertTrue(mac.requests.isEmpty)
    }

    func testAStoppedSimulatorIsStartedFirst() async throws {
        mac.hold()
        let model = viewer(listing([off(Self.phone)]))
        model.activate()
        await aidenEventually("the boot") { model.phase == .starting("iPhone") && mac.requests == ["open"] }
        XCTAssertTrue(transport.streams.isEmpty)
        mac.release()
        await aidenEventually("the stream to open") { transport.streams.count == 1 && model.phase == .connecting }
        XCTAssertEqual(model.selectedDevice?.booted, true)
    }

    func testABootThatFailsSaysSoAndLeavingDuringOneDropsItsAnswer() async throws {
        mac.refuse()
        let model = viewer(listing([off(Self.phone)]))
        model.activate()
        await aidenEventually("the failure") { model.phase == .failed(AidenSimulatorViewerCopy.generic) }

        mac.refuse(false)
        mac.hold()
        model.reload()
        await aidenEventually("the second boot") { model.phase == .starting("iPhone") && mac.requests.count == 2 }
        model.deactivate()
        XCTAssertEqual(model.phase, .starting("iPhone"))
        mac.release()
        await settle()
        XCTAssertTrue(transport.streams.isEmpty)
        XCTAssertEqual(model.phase, .starting("iPhone"))
    }

    func testLeavingLiftsTheFingerLetsGoAndKeepsTheLastFrame() async throws {
        let model = try await streamingViewer()
        model.touchChanged(inside: CGPoint(x: 0.5, y: 0.5), clamped: CGPoint(x: 0.5, y: 0.5))
        model.deactivate()
        XCTAssertEqual(transport.sockets[0].sent, [
            AidenSimulatorHelperMessage.touch(.begin, x: 0.5, y: 0.5, screen: nil),
            AidenSimulatorHelperMessage.touch(.end, x: 0.5, y: 0.5, screen: nil),
        ])
        XCTAssertTrue(transport.sockets[0].isClosed)
        XCTAssertTrue(transport.streams[0].isCancelled)
        XCTAssertEqual(transport.closes, 1)
        XCTAssertEqual(model.phase, .idle)
        XCTAssertFalse(model.inputConnected)
        XCTAssertNotNil(model.frame)

        transport.streams[0].say(.frame(try picture()))
        transport.sockets[0].say(.connected)
        await settle()
        XCTAssertEqual(model.phase, .idle, "nothing late brings it back")
        XCTAssertFalse(model.inputConnected)

        model.activate()
        await aidenEventually("a new stream") { transport.streams.count == 2 && model.phase == .connecting }
        XCTAssertTrue(model.controls.isVisible)
    }

    func testADroppedStreamIsReopenedOnceAndASecondDropFails() async throws {
        let model = try await streamingViewer()
        transport.streams[0].say(.failed(.disconnected))
        await aidenEventually("the wait") { pauses.count == 1 }
        XCTAssertEqual(model.phase, .streaming, "the picture stays while it reconnects")
        XCTAssertTrue(transport.sockets[0].isClosed)
        XCTAssertFalse(model.inputConnected)
        pauses.elapse()
        await aidenEventually("the second stream") { transport.streams.count == 2 }
        XCTAssertEqual(model.phase, .streaming)
        transport.streams[1].say(.receiving)
        await aidenEventually("the second socket") { transport.sockets.count == 2 }

        transport.streams[1].say(.failed(.disconnected))
        await aidenEventually("the failure") { model.phase == .failed(AidenSimulatorViewerCopy.generic) }
        XCTAssertEqual(pauses.count, 0)
        XCTAssertEqual(transport.streams.count, 2)

        model.reload()
        await aidenEventually("another try") { transport.streams.count == 3 && model.phase == .connecting }
    }

    func testADropBeforeTheFirstFrameKeepsConnecting() async throws {
        let model = viewer()
        model.activate()
        await aidenEventually("the stream to open") { transport.streams.count == 1 }
        transport.streams[0].say(.failed(.disconnected))
        await aidenEventually("the wait") { pauses.count == 1 }
        XCTAssertEqual(model.phase, .connecting)
        model.deactivate()
        pauses.elapse()
        await settle()
        XCTAssertEqual(transport.streams.count, 1, "a viewer that left opens nothing")
    }

    func testARefusedStreamFailsAtOnce() async throws {
        let model = viewer()
        model.activate()
        await aidenEventually("the stream to open") { transport.streams.count == 1 }
        transport.streams[0].say(.failed(.refused))
        await aidenEventually("the refusal") { model.phase == .failed(AidenSimulatorViewerCopy.refused) }
        XCTAssertEqual(pauses.count, 0)
    }

    func testDroppedInputIsRetriedOnceThenSaysSoWhileThePictureStays() async throws {
        let model = try await streamingViewer()
        transport.sockets[0].say(.closed(closeCode: 1006, httpStatus: 101))
        await aidenEventually("the wait") { pauses.count == 1 }
        XCTAssertFalse(model.inputConnected)
        XCTAssertNil(model.inputMessage)
        pauses.elapse()
        await aidenEventually("the second socket") { transport.sockets.count == 2 }
        transport.sockets[1].say(.closed(closeCode: nil, httpStatus: nil))
        await aidenEventually("the message") { model.inputMessage == AidenSimulatorViewerCopy.generic }
        XCTAssertEqual(model.phase, .streaming)
        transport.streams[0].say(.receiving)
        await settle()
        XCTAssertEqual(transport.sockets.count, 2, "once it gave up, only a reload asks again")

        model.reload()
        XCTAssertNil(model.inputMessage)
    }

    func testRefusedInputSaysSoAtOnce() async throws {
        let model = try await streamingViewer()
        transport.sockets[0].say(.closed(closeCode: 4401, httpStatus: 101))
        await aidenEventually("the message") { model.inputMessage == AidenSimulatorViewerCopy.refused }
        XCTAssertEqual(pauses.count, 0)
    }

    func testChoosingAnotherDeviceStartsOverOnIt() async throws {
        let model = try await streamingViewer()
        model.select("pixel")
        model.select("missing")
        XCTAssertEqual(model.selectedDeviceId, "phone", "only a device the phone can show")
        model.select("tablet")
        XCTAssertNil(model.frame)
        XCTAssertTrue(transport.streams[0].isCancelled)
        await aidenEventually("its stream") { transport.streams.count == 2 && model.phase == .connecting }
        XCTAssertTrue(transport.streams[1].url.path.contains("/helper/tablet/"))
        transport.streams[0].say(.frame(try picture()))
        await settle()
        XCTAssertNil(model.frame, "the other device's late frame isn't shown")
    }

    func testWhatCannotBeShownSaysWhyAndStaysWhenLeaving() async throws {
        let sharingOff = viewer(listing([], sharing: false))
        sharingOff.activate()
        XCTAssertEqual(sharingOff.phase, .failed(AidenSimulatorViewerCopy.sharingOff))
        sharingOff.deactivate()
        XCTAssertEqual(sharingOff.phase, .failed(AidenSimulatorViewerCopy.sharingOff))

        let empty = viewer(listing([]))
        empty.activate()
        XCTAssertEqual(empty.phase, .failed(AidenSimulatorViewerCopy.generic))

        let onMac = viewer(listing([Self.pixel], chat: ["pixel"]))
        onMac.activate()
        XCTAssertEqual(onMac.phase, .openOnMac)
        onMac.deactivate()
        XCTAssertEqual(onMac.phase, .openOnMac)
        XCTAssertTrue(transport.streams.isEmpty)
    }

    func testShuttingDownStopsTheStreamAndStartingItAgainIsAsked() async throws {
        let model = try await streamingViewer()
        mac.hold()
        let first = Task { await model.shutDown() }
        await aidenEventually("the request") { model.isShuttingDown && mac.requests == ["shutdown"] }
        await model.shutDown()
        XCTAssertEqual(model.phase, .streaming, "the picture stays until the Mac says it's off")
        mac.release()
        await first.value
        XCTAssertEqual(mac.requests, ["shutdown"])
        XCTAssertFalse(model.isShuttingDown)
        XCTAssertEqual(model.phase, .shutDown("iPhone"))
        XCTAssertNil(model.frame)
        XCTAssertEqual(model.selectedDevice?.booted, false)
        XCTAssertTrue(transport.streams[0].isCancelled)

        model.reload()
        await aidenEventually("its stream") { transport.streams.count == 2 }
        XCTAssertEqual(mac.requests, ["shutdown", "open"])
    }

    func testAShutdownThatFailsAlertsAndTheStreamGoesOn() async throws {
        let model = try await streamingViewer()
        mac.refuse()
        await model.shutDown()
        XCTAssertEqual(model.alertMessage, AidenSimulatorViewerCopy.generic)
        XCTAssertEqual(model.phase, .streaming)
        XCTAssertFalse(transport.streams[0].isCancelled)
        XCTAssertFalse(model.isShuttingDown)
    }

    func testRetryReadsTheListingAndStartsOver() async throws {
        let model = viewer(listing([], sharing: false))
        model.activate()
        mac.refuse()
        await model.retry()
        XCTAssertEqual(model.phase, .failed(AidenSimulatorViewerCopy.generic))
        XCTAssertFalse(model.isRefreshing)

        mac.refuse(false)
        mac.listing = #"{"sharing":true,"status":"ready","devices":[{"id":"phone","name":"iPhone","platform":"ios","version":"26.0","booted":true,"kind":"iphone"}]}"#
        await model.retry()
        await aidenEventually("the stream to open") { transport.streams.count == 1 && model.phase == .connecting }
        XCTAssertEqual(model.selectedDeviceId, "phone")
    }

    func testAShutDownSimulatorStaysOffWhenThePersonComesBack() async throws {
        let model = try await streamingViewer()
        await model.shutDown()
        model.deactivate()
        model.activate()
        await settle()
        XCTAssertEqual(mac.requests, ["shutdown"])
        XCTAssertEqual(model.phase, .shutDown("iPhone"))
        model.reload()
        await aidenEventually("the boot they asked for") { mac.requests == ["shutdown", "open"] }

        await model.shutDown()
        model.deactivate()
        model.select("tablet")
        model.activate()
        await aidenEventually("the other device's stream") { transport.streams.last?.url.path.contains("/helper/tablet/") == true }
    }

    func testAShutdownLeavesTheDeviceChosenMeanwhileAlone() async throws {
        let model = try await streamingViewer()
        mac.hold()
        let shutDown = Task { await model.shutDown() }
        await aidenEventually("the request") { mac.requests == ["shutdown"] }
        model.select("tablet")
        await aidenEventually("the tablet's stream") { transport.streams.count == 2 }
        transport.streams[1].say(.frame(try picture()))
        await aidenEventually("the tablet's picture") { model.phase == .streaming }
        mac.release()
        await shutDown.value
        XCTAssertEqual(model.phase, .streaming)
        XCTAssertNotNil(model.frame)
        XCTAssertFalse(transport.streams[1].isCancelled)
        XCTAssertEqual(model.listing.devices.first { $0.id == "phone" }?.booted, false)
    }

    func testAListingThatCantBeReadLeavesAWorkingStreamShowing() async throws {
        let model = try await streamingViewer()
        mac.refuse()
        await model.retry()
        XCTAssertEqual(model.phase, .streaming)
        XCTAssertEqual(model.alertMessage, AidenSimulatorViewerCopy.generic)
        XCTAssertFalse(transport.streams[0].isCancelled)
    }

    func testAFrameThatArrivesAfterTheStreamEndedIsDropped() async throws {
        let model = try await streamingViewer()
        transport.streams[0].say(.failed(.refused))
        transport.streams[0].say(.frame(try picture(8)))
        await settle()
        XCTAssertEqual(model.phase, .failed(AidenSimulatorViewerCopy.refused))
        XCTAssertEqual(model.frame?.width, 4)
    }
}
