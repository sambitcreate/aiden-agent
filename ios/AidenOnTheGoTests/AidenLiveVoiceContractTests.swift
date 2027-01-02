import XCTest
@testable import AidenOnTheGo

/// Contract revision 72: a Live voice call. The shared fixture decodes, and
/// anything outside the contract (a named model or voice, another audio
/// format, an unknown event) is refused rather than guessed at.
final class AidenLiveVoiceContractTests: XCTestCase {
    private func fixture(_ keyPath: String...) throws -> Any {
        let url = try XCTUnwrap(Bundle(for: Self.self).url(forResource: "contract", withExtension: "json"))
        var value: Any = try JSONSerialization.jsonObject(with: Data(contentsOf: url))
        for key in keyPath { value = try XCTUnwrap((value as? [String: Any])?[key], key) }
        return value
    }

    private func data(_ object: Any) throws -> Data {
        try JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
    }

    private func decode<Value: Decodable>(_ type: Value.Type, _ json: String) throws -> Value {
        try AidenRemoteJSONDecoder.decode(type, from: Data(json.utf8))
    }

    func testTheSharedFixtureDecodesStatusSessionAndEvents() throws {
        XCTAssertEqual(try fixture("contractRevision") as? Int, 77)
        XCTAssertEqual(try fixture("liveVoice", "capability") as? String, AidenRemoteCapability.liveVoice.rawValue)

        let status = try AidenRemoteJSONDecoder.decode(
            AidenLiveVoiceStatus.self, from: data(fixture("liveVoice", "status")))
        XCTAssertEqual(status, .available(camera: true, maxDurationSeconds: 900))
        let unavailable = try AidenRemoteJSONDecoder.decode(
            AidenLiveVoiceStatus.self, from: data(fixture("liveVoice", "statusUnavailable")))
        guard case .unavailable(let reason, let message) = unavailable else { return XCTFail("expected unavailable") }
        XCTAssertEqual(reason, .googleOAuthUnsupported)
        XCTAssertTrue(message.contains("Google API key"))

        let session = try AidenRemoteJSONDecoder.decode(
            AidenLiveVoiceSession.self, from: data(fixture("liveVoice", "start")))
        XCTAssertEqual(session.sessionId, "live_fixture_session_000001")
        // 40 ms of 16 kHz mono 16-bit audio is 1,280 bytes; a post holds ten.
        XCTAssertEqual(session.chunkBytes, 1_280)
        XCTAssertEqual(session.maxBytesPerPost, 12_800)
        XCTAssertTrue(session.camera)

        let frames = try XCTUnwrap(try fixture("liveVoice", "events") as? [Any])
        let events = try frames.map { try AidenRemoteJSONDecoder.decode(AidenLiveVoiceEvent.self, from: data($0)) }
        XCTAssertEqual(events.first, .ready)
        XCTAssertEqual(events.last, .ended(reason: .user, message: nil))
        XCTAssertTrue(events.contains(.interrupted))
        XCTAssertTrue(events.contains(.turnComplete))
        XCTAssertTrue(events.contains(.audio(Data(count: 8))), "the fixture's audio is eight bytes of silence")
        XCTAssertTrue(
            events.contains(.caption(line: 1, role: .user, text: "What's on my calendar today?", isFinal: true)))
        XCTAssertTrue(
            events.contains(
                .caption(line: 2, role: .model, text: "You have two meetings this afternoon.", isFinal: true)))
    }

    func testAStatusOrSessionOutsideTheContractIsRefused() throws {
        XCTAssertThrowsError(
            try decode(
                AidenLiveVoiceStatus.self, #"{"available":true,"camera":true,"maxDurationSeconds":900,"model":"x"}"#))
        XCTAssertThrowsError(
            try decode(AidenLiveVoiceStatus.self, #"{"available":true,"camera":true,"maxDurationSeconds":0}"#))
        XCTAssertThrowsError(
            try decode(AidenLiveVoiceStatus.self, #"{"available":false,"reason":"rate_limited","message":"no"}"#))

        var start = try XCTUnwrap(try fixture("liveVoice", "start") as? [String: Any])
        func refusesStart(_ edit: (inout [String: Any]) -> Void, _ why: String) throws {
            var changed = start
            edit(&changed)
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenLiveVoiceSession.self, from: data(changed)), why)
        }
        try refusesStart({ $0["sessionId"] = "chat_000000000000000001" }, "not a Live session id")
        try refusesStart({ $0["voice"] = "any" }, "the phone never picks or learns a voice")
        try refusesStart(
            { value in
                var input = value["input"] as! [String: Any]
                input["sampleRate"] = 48_000
                value["input"] = input
            }, "another input rate")
        try refusesStart(
            { value in
                var input = value["input"] as! [String: Any]
                input["maxBytesPerPost"] = 12_000
                value["input"] = input
            }, "a post limit that splits a chunk")
        try refusesStart(
            { value in
                var output = value["output"] as! [String: Any]
                output["encoding"] = "opus"
                value["output"] = output
            }, "another output encoding")
        start["camera"] = false
        XCTAssertFalse(try AidenRemoteJSONDecoder.decode(AidenLiveVoiceSession.self, from: data(start)).camera)
    }

    func testEventsOutsideTheContractAreRefused() throws {
        XCTAssertThrowsError(try decode(AidenLiveVoiceEvent.self, #"{"type":"audio","data":"not base64!"}"#))
        XCTAssertThrowsError(
            try decode(AidenLiveVoiceEvent.self, #"{"type":"caption","line":0,"role":"user","text":"hi","final":true}"#)
        )
        XCTAssertThrowsError(
            try decode(
                AidenLiveVoiceEvent.self, #"{"type":"caption","line":1,"role":"system","text":"hi","final":true}"#))
        let long = String(repeating: "a", count: AidenLiveVoiceWire.maxCaptionCharacters + 1)
        XCTAssertThrowsError(
            try decode(
                AidenLiveVoiceEvent.self, #"{"type":"caption","line":1,"role":"user","text":"\#(long)","final":true}"#))
        XCTAssertThrowsError(try decode(AidenLiveVoiceEvent.self, #"{"type":"ended","reason":"crashed"}"#))
        XCTAssertThrowsError(try decode(AidenLiveVoiceEvent.self, #"{"type":"ready","extra":1}"#))
        XCTAssertThrowsError(try decode(AidenLiveVoiceEvent.self, #"{"type":"tool_call"}"#))

        XCTAssertEqual(
            try decode(
                AidenLiveVoiceEvent.self,
                #"{"type":"ended","reason":"failed","message":"The Live call could not start."}"#),
            .ended(reason: .failed, message: "The Live call could not start.")
        )
        XCTAssertEqual(
            try decode(AidenLiveVoiceEvent.self, #"{"type":"ended","reason":"idle"}"#),
            .ended(reason: .idle, message: nil))
    }

    func testTheEventStreamParsesNamedFramesAndRefusesAMismatchedName() throws {
        var parser = AidenLiveVoiceSSEParser()
        XCTAssertNil(try parser.consume(line: ": keep-alive"))
        XCTAssertNil(try parser.consume(line: ""), "a comment alone is no event")
        XCTAssertNil(try parser.consume(line: "event: caption"))
        XCTAssertNil(
            try parser.consume(line: #"data: {"type":"caption","line":3,"role":"model","text":"Sure.","final":false}"#))
        XCTAssertEqual(try parser.consume(line: ""), .caption(line: 3, role: .model, text: "Sure.", isFinal: false))

        XCTAssertNil(try parser.consume(line: #"data: {"type":"turn_complete"}"#))
        XCTAssertEqual(try parser.consume(line: ""), .turnComplete, "the event name is optional")

        XCTAssertNil(try parser.consume(line: "event: ready"))
        XCTAssertNil(try parser.consume(line: #"data: {"type":"interrupted"}"#))
        XCTAssertThrowsError(try parser.consume(line: ""))

        var large = AidenLiveVoiceSSEParser()
        let oversized = "data: " + String(repeating: "a", count: AidenLiveVoiceWire.maxSSEFrameBytes)
        XCTAssertThrowsError(try large.consume(line: oversized))
    }
}
