import Foundation
import XCTest
@testable import AidenOnTheGo

final class AidenBotContractTests: XCTestCase {
    private var sharedContractFixtureURL: URL? {
        Bundle(for: Self.self).url(forResource: "contract", withExtension: "json")
    }

    private func sharedFixtureObject() throws -> [String: Any] {
        let fixtureURL = try XCTUnwrap(sharedContractFixtureURL)
        return try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(contentsOf: fixtureURL)) as? [String: Any]
        )
    }

    private func data<Value>(for value: Value) throws -> Data {
        try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys])
    }

    private func assertSharedFixtureRejected(
        file: StaticString = #filePath,
        line: UInt = #line,
        _ mutation: (inout [String: Any]) throws -> Void
    ) throws {
        var fixture = try sharedFixtureObject()
        try mutation(&fixture)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteContractFixture.self,
                from: data(for: fixture)
            ),
            file: file,
            line: line
        )
    }

    private func assertCanonicalChatRejected(
        file: StaticString = #filePath,
        line: UInt = #line,
        _ mutation: (inout [String: Any]) throws -> Void
    ) throws {
        let fixture = try sharedFixtureObject()
        var chat = try XCTUnwrap(fixture["chat"] as? [String: Any])
        try mutation(&chat)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: chat)),
            file: file,
            line: line
        )
    }

    func testBotContractErrorsGiveSafeActionableRecoveryCopy() {
        let providerError = AidenBotContractError.invalidCombination(
            "no available provider and model"
        ).localizedDescription
        XCTAssertTrue(providerError.contains("Settings → Providers"))
        XCTAssertTrue(providerError.contains("chat model"))
        XCTAssertTrue(providerError.contains("Try Again"))
        XCTAssertFalse(providerError.contains("error 1"))

        XCTAssertTrue(
            AidenBotContractError.invalidCombination("unavailable custom access")
                .localizedDescription.contains("Review this Bot’s access choices"),
        )

        let invalidField = AidenBotContractError.invalidField("providerId").localizedDescription
        let invalidCombination = AidenBotContractError.invalidCombination(
            "private internal invariant"
        ).localizedDescription
        XCTAssertEqual(invalidField, invalidCombination)
        XCTAssertFalse(invalidField.contains("providerId"))
        XCTAssertFalse(invalidCombination.contains("private internal invariant"))
        XCTAssertTrue(invalidField.contains("Update Aiden Agent"))
    }

    func testBotEditorNoProviderBranchReturnsProviderSetupRecovery() throws {
        var fixture = try sharedFixtureObject()
        let decodedFixture = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: try data(for: fixture)
        )
        var catalogObject = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
        catalogObject["providers"] = []
        fixture["botCapabilityCatalog"] = catalogObject
        let catalog = try AidenRemoteJSONDecoder.decode(
            AidenBotCapabilityCatalog.self,
            from: data(for: catalogObject)
        )

        XCTAssertThrowsError(
            try aidenBotEditorResolvedDraft(
                mode: .create(defaultAccess: .recommended),
                catalog: catalog,
                bot: nil
            )
        ) { error in
            XCTAssertTrue(error.localizedDescription.contains("Settings → Providers"))
            XCTAssertTrue(error.localizedDescription.contains("Try Again"))
        }
        XCTAssertThrowsError(
            try aidenBotEditorResolvedDraft(
                mode: .edit(botID: decodedFixture.botDetail.id),
                catalog: catalog,
                bot: decodedFixture.botDetail
            )
        ) { error in
            XCTAssertTrue(error.localizedDescription.contains("Settings → Providers"))
            XCTAssertTrue(error.localizedDescription.contains("Try Again"))
        }
    }

    func testCheckedInSharedFixtureDecodesEveryBotProjectionDirectly() throws {
        let fixtureURL = try XCTUnwrap(sharedContractFixtureURL)
        let fixture = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )

        XCTAssertEqual(fixture.botSummary.id, "bot_fixture_01")
        XCTAssertEqual(fixture.botList.maxBots, 256)
        XCTAssertEqual(fixture.botDetail.id, fixture.botPolicy.botId)
        XCTAssertEqual(fixture.botAvatarMetadata.mimeType, .png)
        XCTAssertEqual(fixture.botAvatarMetadata.width, 512)
        XCTAssertEqual(fixture.botCreate.response.avatar.semantic, fixture.botCreate.request.avatar)
        // Omitted create access is Full on revision 25.
        XCTAssertNil(fixture.botCreate.request.access)
        XCTAssertEqual(fixture.botConversation.activityState, .waitingForApproval)
        XCTAssertEqual(fixture.botConversations.conversations, [fixture.botConversation])
        XCTAssertEqual(fixture.botConversationQuery.limit, 30)
        XCTAssertEqual(fixture.botChatCreate.response.chat.botId, fixture.botDetail.id)
        XCTAssertTrue(fixture.botCapabilityCatalog.shellAvailable)
        XCTAssertEqual(fixture.botPolicy.accessMode, .full)
        XCTAssertEqual(fixture.botPolicyUpdate.response.accessMode, .custom)
        XCTAssertEqual(
            fixture.botPolicyUpdate.request.catalogRevision,
            fixture.botCapabilityCatalog.revision
        )
        // Revision 25 durable sessions, routines and presets.
        XCTAssertEqual(fixture.botSession.state, .interrupted)
        XCTAssertTrue(fixture.botSession.stateView.interrupted)
        XCTAssertEqual(fixture.botSessionNeedsModel.state, .needsModel)
        XCTAssertFalse(fixture.botSessionNeedsModel.stateView.interrupted)
        XCTAssertEqual(fixture.botPresetCreate.response.bot.sessionState, .needsModel)
        XCTAssertEqual(fixture.botRoutines.routines.first?.botId, fixture.botSummary.id)
        XCTAssertEqual(fixture.botConnectionRequest.response.status, "sent")
        XCTAssertEqual(fixture.botAvatarUpload.response, fixture.botAvatarMetadata)
        XCTAssertFalse(fixture.legacyNonNegotiating.server.capabilities.contains(.botRead))
    }

    func testBotResponsesTolerateUnknownAdditiveFieldsAtEveryNestingLevel() throws {
        let fixture = try sharedFixtureObject()
        var detail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        detail["futureDetail"] = true

        var avatar = try XCTUnwrap(detail["avatar"] as? [String: Any])
        avatar["futureAvatar"] = true
        var semantic = try XCTUnwrap(avatar["semantic"] as? [String: Any])
        semantic["futureRecipe"] = true
        avatar["semantic"] = semantic
        var asset = try XCTUnwrap(avatar["asset"] as? [String: Any])
        asset["futureAsset"] = true
        avatar["asset"] = asset
        detail["avatar"] = avatar

        var access = try XCTUnwrap(detail["access"] as? [String: Any])
        access["futureAccess"] = true
        detail["access"] = access

        let decoded = try AidenRemoteJSONDecoder.decode(
            AidenBotDetail.self,
            from: data(for: detail)
        )
        XCTAssertEqual(decoded.id, "bot_fixture_01")
        XCTAssertEqual(decoded.avatar.asset?.assetRevision, "avatar_revision_3")

        detail["managedHomePath"] = "/Users/example/.aiden/bots/private"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: data(for: detail))
        )

        detail.removeValue(forKey: "managedHomePath")
        for forbiddenKey in [
            "authorizationHeader", "providerHeaders", "mcpHeaders", "connectionHeaders",
            "providerApiKey", "mcpApiKey", "connectionApiKey", "credentialMaterial",
            "skillPath", "skillPaths", "assetFilename", "avatarAssetFilename",
            "temporaryAssetURL", "temporaryURL",
        ] {
            detail["futureNested"] = [forbiddenKey: "private"]
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: data(for: detail)),
                "Expected recursive rejection for \(forbiddenKey)"
            )
        }

        detail.removeValue(forKey: "futureNested")
        detail["futureNested"] = ["systemPrompt": "private authority"]
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: data(for: detail))
        )

        for normalizedPrivateKey in [
            "Credential", "S_e.c-r e t", "API-Key", "access.token", "HEADERS",
            "end_point", "p a t h", "Tool-Args", "tool_results",
            "Reasoning.Content", "Instructions", "Opening-Greeting", "A\u{FEFF}PIKEY",
        ] {
            detail["futureNested"] = [normalizedPrivateKey: "private"]
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: data(for: detail)),
                "Expected normalized recursive rejection for \(normalizedPrivateKey)"
            )
        }

        for forbiddenKey in AidenRemoteProtocol.forbiddenWireKeys.sorted() {
            let alias =
                forbiddenKey
                .uppercased(with: Locale(identifier: "en_US"))
                .map { String($0) }
                .joined(separator: "_")
            detail["futureNested"] = [alias: "private"]
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: data(for: detail)),
                "Expected separator/case alias rejection for \(forbiddenKey)"
            )
        }

        let pairingBootstrap = try XCTUnwrap(fixture["pairingBootstrap"] as? [String: Any])
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteContractFixture.PairingBootstrap.self,
                from: data(for: pairingBootstrap)
            )
        )
        let pairingExchange = try XCTUnwrap(fixture["pairingExchange"] as? [String: Any])
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteContractFixture.PairingExchange.self,
                from: data(for: pairingExchange)
            )
        )
    }

    func testStandaloneAndSharedBotChatsRejectPrivateAdditionsButKeepKnownTimeline() throws {
        let fixture = try sharedFixtureObject()
        var chat = try XCTUnwrap(fixture["chat"] as? [String: Any])
        var messages = try XCTUnwrap(chat["messages"] as? [[String: Any]])
        messages[1]["timeline"] = Self.validTimeline()
        messages[1]["futureDisplay"] = ["safe": true]
        chat["futureChatDisplay"] = true
        chat["messages"] = messages
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: chat))
        )

        for privateKey in ["Reasoning_Content", "Tool-Arguments", "tool.result", "API Key"] {
            var unsafe = chat
            var unsafeMessages = try XCTUnwrap(unsafe["messages"] as? [[String: Any]])
            unsafeMessages[0]["futurePrivate"] = [privateKey: "private"]
            unsafe["messages"] = unsafeMessages
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: unsafe)),
                "Expected Bot Chat rejection for \(privateKey)"
            )
        }

        var createResponse = try XCTUnwrap(
            (fixture["botChatCreate"] as? [String: Any])?["response"] as? [String: Any]
        )
        createResponse["futureDisplay"] = ["safe": true]
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenBotChatCreateResponse.self,
                from: data(for: createResponse)
            )
        )
        createResponse["futureDisplay"] = ["end-point": "https://private.invalid"]
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotChatCreateResponse.self,
                from: data(for: createResponse)
            )
        )

        try assertSharedFixtureRejected { fixture in
            var detail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
            detail["futureDisplay"] = ["API_Key": "private"]
            fixture["botDetail"] = detail
        }
        try assertSharedFixtureRejected { fixture in
            var chat = try XCTUnwrap(fixture["chat"] as? [String: Any])
            var messages = try XCTUnwrap(chat["messages"] as? [[String: Any]])
            messages[0]["futureDisplay"] = ["Reasoning-Content": "private"]
            chat["messages"] = messages
            fixture["chat"] = chat
        }

        for alias in [
            "Provider_API-Key", "Authorization-Header", "Skill.Path",
            "Temporary Asset URL", "Avatar_Asset-Filename",
        ] {
            try assertSharedFixtureRejected { fixture in
                var summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
                summary["futureDisplay"] = [alias: "private"]
                fixture["botSummary"] = summary
            }
        }
    }

    func testRequiredIdentityRevisionEpochAndPathSafeGrantFieldsFailClosed() throws {
        let fixture = try sharedFixtureObject()
        var summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
        summary.removeValue(forKey: "id")
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotSummary.self, from: data(for: summary))
        )

        summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
        summary.removeValue(forKey: "revision")
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotSummary.self, from: data(for: summary))
        )

        var policy = try XCTUnwrap(fixture["botPolicy"] as? [String: Any])
        policy.removeValue(forKey: "policyEpoch")
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotAccessView.self, from: data(for: policy))
        )

        let unsafeGrant = Data(
            #"""
            {
              "providerId":"provider","modelId":"model","fileScopeIds":["../Documents"],
              "shellEnabled":false,"connectionIds":[],"skillIds":[],"otherCapabilityIds":[]
            }
            """#.utf8)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotCustomSelection.self, from: unsafeGrant)
        )

        let missingModel = Data(
            #"""
            {
              "providerId":"provider","fileScopeIds":[],"shellEnabled":false,
              "connectionIds":[],"skillIds":[],"otherCapabilityIds":[]
            }
            """#.utf8)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotCustomSelection.self, from: missingModel)
        )
    }

    func testSharedFixtureCrossIdentitiesFailClosed() throws {
        try assertSharedFixtureRejected { fixture in
            var chat = try XCTUnwrap(fixture["chat"] as? [String: Any])
            chat["botId"] = "bot_other"
            fixture["chat"] = chat
        }
        try assertSharedFixtureRejected { fixture in
            var detail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
            var access = try XCTUnwrap(detail["access"] as? [String: Any])
            access["botId"] = "bot_other"
            detail["access"] = access
            fixture["botDetail"] = detail
        }
        try assertSharedFixtureRejected { fixture in
            var create = try XCTUnwrap(fixture["botChatCreate"] as? [String: Any])
            var response = try XCTUnwrap(create["response"] as? [String: Any])
            response["botId"] = "bot_other"
            create["response"] = response
            fixture["botChatCreate"] = create
        }
        // A page's Bot scope is a query property (see the client route tests), so an
        // unfiltered page may legitimately list another Bot's conversation.
    }

    func testSharedFixtureBindsRevisionPairingAndInstallationIdentity() throws {
        var futureFixture = try sharedFixtureObject()
        futureFixture["contractRevision"] = 9
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteContractFixture.self,
                from: data(for: futureFixture)
            )
        )

        try assertSharedFixtureRejected { fixture in
            fixture["contractRevision"] = 6
        }
        try assertSharedFixtureRejected { fixture in
            var exchange = try XCTUnwrap(fixture["pairingExchange"] as? [String: Any])
            exchange["instanceId"] = "instance_other"
            fixture["pairingExchange"] = exchange
        }
        try assertSharedFixtureRejected { fixture in
            var exchange = try XCTUnwrap(fixture["pairingExchange"] as? [String: Any])
            exchange["endpoint"] = "https://other-fixture.example.test/api/aiden/v1"
            fixture["pairingExchange"] = exchange
        }
        try assertSharedFixtureRejected { fixture in
            var server = try XCTUnwrap(fixture["server"] as? [String: Any])
            server["instanceId"] = "instance_other"
            fixture["server"] = server
        }
        try assertSharedFixtureRejected { fixture in
            var server = try XCTUnwrap(fixture["server"] as? [String: Any])
            var grants = try XCTUnwrap(server["capabilities"] as? [String])
            grants.removeAll { $0 == "workspace:manage" }
            server["capabilities"] = grants
            fixture["server"] = server
        }
        try assertSharedFixtureRejected { fixture in
            var server = try XCTUnwrap(fixture["server"] as? [String: Any])
            var supported = try XCTUnwrap(server["serverCapabilities"] as? [String])
            supported.removeAll { $0 == "workspace:manage" }
            server["serverCapabilities"] = supported
            fixture["server"] = server
        }
        try assertSharedFixtureRejected { fixture in
            var legacy = try XCTUnwrap(fixture["legacyNonNegotiating"] as? [String: Any])
            var exchange = try XCTUnwrap(legacy["pairingExchange"] as? [String: Any])
            var server = try XCTUnwrap(legacy["server"] as? [String: Any])
            exchange["instanceId"] = "instance_other"
            server["instanceId"] = "instance_other"
            legacy["pairingExchange"] = exchange
            legacy["server"] = server
            fixture["legacyNonNegotiating"] = legacy
        }
    }

    func testSharedFixtureTreatsCustomSelectionArraysAsUnorderedSets() throws {
        var fixture = try sharedFixtureObject()

        var policyUpdate = try XCTUnwrap(fixture["botPolicyUpdate"] as? [String: Any])
        var policyResponse = try XCTUnwrap(policyUpdate["response"] as? [String: Any])
        var policyResponseCustom = try XCTUnwrap(policyResponse["custom"] as? [String: Any])
        policyResponseCustom["fileScopeIds"] = ["scope.documents", "scope.bot_home"]
        policyResponse["custom"] = policyResponseCustom
        policyUpdate["response"] = policyResponse
        fixture["botPolicyUpdate"] = policyUpdate

        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteContractFixture.self,
                from: data(for: fixture)
            )
        )
    }

    func testSameRevisionPolicyProjectionUsesSemanticCustomEquality() throws {
        var fixture = try sharedFixtureObject()
        let update = try XCTUnwrap(fixture["botPolicyUpdate"] as? [String: Any])
        let updateResponse = try XCTUnwrap(update["response"] as? [String: Any])
        let canonicalCustom = try XCTUnwrap(updateResponse["custom"] as? [String: Any])

        var detail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        var detailAccess = try XCTUnwrap(detail["access"] as? [String: Any])
        detailAccess["accessMode"] = "custom"
        detailAccess["custom"] = canonicalCustom
        detail["access"] = detailAccess
        fixture["botDetail"] = detail

        var policy = try XCTUnwrap(fixture["botPolicy"] as? [String: Any])
        var reorderedCustom = canonicalCustom
        reorderedCustom["fileScopeIds"] = ["scope.documents", "scope.bot_home"]
        policy["accessMode"] = "custom"
        policy["custom"] = reorderedCustom
        fixture["botPolicy"] = policy

        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteContractFixture.self,
                from: data(for: fixture)
            )
        )

        try assertSharedFixtureRejected { fixture in
            var detail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
            var detailAccess = try XCTUnwrap(detail["access"] as? [String: Any])
            detailAccess["summary"] = "A conflicting same-revision summary."
            detail["access"] = detailAccess
            fixture["botDetail"] = detail
        }
    }

    func testDifferingPolicyRevisionsMayRepresentAStaleProjection() throws {
        var fixture = try sharedFixtureObject()
        var policy = try XCTUnwrap(fixture["botPolicy"] as? [String: Any])
        policy["revision"] = "bot_policy_revision_stale"
        policy["policyEpoch"] = "bot_policy_epoch_stale"
        policy["summary"] = "A valid older policy projection."
        fixture["botPolicy"] = policy

        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteContractFixture.self,
                from: data(for: fixture)
            )
        )
    }

    func testSharedFixtureProjectionAndLifecycleInvariantsFailClosed() throws {
        try assertSharedFixtureRejected { fixture in
            var summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
            summary["health"] = "degraded"
            fixture["botSummary"] = summary

            var list = try XCTUnwrap(fixture["botList"] as? [String: Any])
            var bots = try XCTUnwrap(list["bots"] as? [[String: Any]])
            bots[0]["health"] = "degraded"
            list["bots"] = bots
            fixture["botList"] = list
        }
        try assertSharedFixtureRejected { fixture in
            var summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
            summary["updatedAt"] = "2026-08-18T18:46:00.000Z"
            fixture["botSummary"] = summary

            var list = try XCTUnwrap(fixture["botList"] as? [String: Any])
            var bots = try XCTUnwrap(list["bots"] as? [[String: Any]])
            bots[0]["updatedAt"] = "2026-08-18T18:46:00.000Z"
            list["bots"] = bots
            fixture["botList"] = list
        }
        try assertSharedFixtureRejected { fixture in
            var summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
            summary["health"] = "archived"
            summary["archivedAt"] = "2026-08-18T18:45:00.000Z"
            fixture["botSummary"] = summary

            var list = try XCTUnwrap(fixture["botList"] as? [String: Any])
            var bots = try XCTUnwrap(list["bots"] as? [[String: Any]])
            bots[0]["health"] = "archived"
            bots[0]["archivedAt"] = "2026-08-18T18:45:00.000Z"
            list["bots"] = bots
            fixture["botList"] = list
        }
    }

    func testAccessViewsAndMutationUnionsEnforceTheirDiscriminants() throws {
        XCTAssertEqual(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAccessUpdate.self,
                from: Data(
                    #"{"accessMode":"full","catalogRevision":"catalog_revision","confirmedForeground":true}"#.utf8
                )
            ),
            .full(catalogRevision: "catalog_revision")
        )
        XCTAssertEqual(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAccessUpdate.self,
                from: Data(
                    #"{"accessMode":"full","catalogRevision":"catalog_revision","confirmedForeground":true,"providerId":"provider_fixture","modelId":"model_fixture"}"#
                        .utf8
                )
            ),
            .full(
                catalogRevision: "catalog_revision",
                selection: AidenBotModelSelection(
                    providerId: "provider_fixture",
                    modelId: "model_fixture"
                )
            )
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAccessUpdate.self,
                from: Data(
                    #"{"accessMode":"full","catalogRevision":"catalog_revision","confirmedForeground":true,"providerId":"provider_fixture"}"#
                        .utf8
                )
            )
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAccessUpdate.self,
                from: Data(
                    #"{"accessMode":"full","catalogRevision":"catalog_revision","confirmedForeground":false}"#.utf8
                )
            )
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAccessUpdate.self,
                from: Data(#"{"accessMode":"full","confirmedForeground":true}"#.utf8)
            )
        )

        let custom = Data(
            #"""
            {
              "accessMode":"custom","catalogRevision":"catalog_revision","custom":{
                "providerId":"provider","modelId":"model","fileScopeIds":[],
                "shellEnabled":false,"connectionIds":[],"skillIds":[],"otherCapabilityIds":[]
              }
            }
            """#.utf8)
        guard
            case .custom(let catalogRevision, let selection, let visionSelection) = try AidenRemoteJSONDecoder.decode(
                AidenBotAccessUpdate.self,
                from: custom
            )
        else {
            return XCTFail("Expected Custom access")
        }
        XCTAssertEqual(catalogRevision, "catalog_revision")
        XCTAssertFalse(selection.shellEnabled)
        XCTAssertNil(visionSelection)

        let nestedExtra = Data(
            #"""
            {
              "accessMode":"custom","catalogRevision":"catalog_revision","custom":{
                "providerId":"provider","modelId":"model","fileScopeIds":[],
                "shellEnabled":false,"connectionIds":[],"skillIds":[],"otherCapabilityIds":[],
                "unexpected":true
              }
            }
            """#.utf8)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotAccessUpdate.self, from: nestedExtra)
        )

        let invalidFullView = Data(
            #"""
            {
              "botId":"bot_1","accessMode":"full","revision":"revision_1",
              "policyEpoch":"epoch_1","summary":"Full Access",
              "custom":{"providerId":"provider","modelId":"model","fileScopeIds":[],
                "shellEnabled":false,"connectionIds":[],"skillIds":[],"otherCapabilityIds":[]}
            }
            """#.utf8)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotAccessView.self, from: invalidFullView)
        )
    }

    func testMutationAvatarsAreNestedExactWhileResponseRecipesRemainAdditive() throws {
        let createWithExtraRecipeKey = Data(
            #"""
            {
              "name":"Scout","purpose":"","instructions":"Help.",
              "avatar":{"version":1,"shape":"orb","color":"sky","eyes":"wide","detail":"orbit","unexpected":true},
              "access":{"accessMode":"full","catalogRevision":"catalog_revision","confirmedForeground":true}
            }
            """#.utf8)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotCreateRequest.self,
                from: createWithExtraRecipeKey
            )
        )

        let responseRecipe = Data(
            #"""
            {
              "semantic":{"version":1,"shape":"orb","color":"sky","eyes":"wide","detail":"orbit","future":true}
            }
            """#.utf8)
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(AidenBotAvatarView.self, from: responseRecipe)
        )

        let createWithoutAccess = Data(
            #"""
            {
              "name":"Scout","purpose":"","instructions":"Help.",
              "avatar":{"version":1,"shape":"orb","color":"sky","eyes":"wide","detail":"orbit"}
            }
            """#.utf8)
        // Omitted access is Full on revision 25, so the create request is valid.
        let omitted = try AidenRemoteJSONDecoder.decode(AidenBotCreateRequest.self, from: createWithoutAccess)
        XCTAssertNil(omitted.access)
    }

    func testBotChatCreateOverridePairAndProjectionBoundsFailClosed() throws {
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenBotChatCreateRequest.self,
                from: Data(#"{}"#.utf8)
            )
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotChatCreateRequest.self,
                from: Data(#"{"providerId":"provider_fixture"}"#.utf8)
            )
        )

        let fixture = try sharedFixtureObject()
        let create = try XCTUnwrap(fixture["botChatCreate"] as? [String: Any])
        var response = try XCTUnwrap(create["response"] as? [String: Any])
        let messages: [[String: Any]] = (0..<10_000).map { index in
            [
                "id": "message_\(index)",
                "role": "user",
                "text": "",
                "createdAt": "2026-08-18T19:04:00.000Z",
            ]
        }
        response["messages"] = messages
        let maximumMessagesData = try data(for: response)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotChatCreateResponse.self,
                from: maximumMessagesData
            )
        ) { error in
            XCTAssertEqual(error as? AidenRemoteContractError, .payloadTooLarge)
        }
        XCTAssertNoThrow(
            try JSONDecoder.aidenRemote().decode(
                AidenBotChatCreateResponse.self,
                from: maximumMessagesData
            )
        )

        var oversizedMessages = messages
        oversizedMessages.append([
            "id": "message_10000",
            "role": "user",
            "text": "",
            "createdAt": "2026-08-18T19:04:00.000Z",
        ])
        response["messages"] = oversizedMessages
        XCTAssertThrowsError(
            try JSONDecoder.aidenRemote().decode(
                AidenBotChatCreateResponse.self,
                from: data(for: response)
            )
        )

        response["messages"] = []
        response["title"] = String(repeating: "T", count: 1_025)
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotChatCreateResponse.self,
                from: data(for: response)
            )
        )

        response["title"] = ""
        response["createdAt"] = "2026-08-18T19:04:01.000Z"
        response["updatedAt"] = "2026-08-18T19:04:00.000Z"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotChatCreateResponse.self,
                from: data(for: response)
            )
        )
    }

    func testGenericChatDecoderEnforcesBotAndMessageBoundsButToleratesAdditions() throws {
        let fixture = try sharedFixtureObject()
        var chat = try XCTUnwrap(fixture["chat"] as? [String: Any])
        chat["botId"] = "Bot.alpha:1_test-2"
        chat["futureChatField"] = ["safe": true]
        var messages = try XCTUnwrap(chat["messages"] as? [[String: Any]])
        messages[0]["futureMessageField"] = "safe"
        chat["messages"] = messages
        let decoded = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: chat))
        XCTAssertEqual(decoded.botId, "Bot.alpha:1_test-2")

        for unsafeBotID in ["../bot", "bot/slash", "bot\\windows", "bot space", "bót"] {
            try assertCanonicalChatRejected { candidate in
                candidate["botId"] = unsafeBotID
            }
        }
        try assertCanonicalChatRejected { candidate in
            var candidateMessages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            candidateMessages[0]["id"] = ""
            candidate["messages"] = candidateMessages
        }
        try assertCanonicalChatRejected { candidate in
            var candidateMessages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            candidateMessages[0]["id"] = String(repeating: "m", count: 129)
            candidate["messages"] = candidateMessages
        }
        try assertCanonicalChatRejected { candidate in
            var candidateMessages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            candidateMessages[0]["text"] = String(repeating: "t", count: 200_001)
            candidate["messages"] = candidateMessages
        }
        try assertCanonicalChatRejected { candidate in
            var candidateMessages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            candidateMessages[0]["attachments"] = (0..<21).map { index in
                [
                    "id": "attachment_\(index)",
                    "name": "note.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "size": 1,
                ] as [String: Any]
            }
            candidate["messages"] = candidateMessages
        }
        try assertCanonicalChatRejected { candidate in
            candidate["titlePending"] = false
        }
    }

    func testChatProviderModelPairAndPresentOptionalHintsFailClosed() throws {
        try assertCanonicalChatRejected { candidate in
            candidate.removeValue(forKey: "modelId")
        }
        try assertCanonicalChatRejected { candidate in
            candidate.removeValue(forKey: "providerId")
        }
        try assertCanonicalChatRejected { candidate in
            candidate["providerId"] = NSNull()
        }
        try assertCanonicalChatRejected { candidate in
            candidate["modelId"] = NSNull()
        }
        try assertCanonicalChatRejected { candidate in
            candidate["providerId"] = NSNull()
            candidate["modelId"] = NSNull()
        }
        try assertCanonicalChatRejected { candidate in
            candidate["titlePending"] = NSNull()
        }

        let fixture = try sharedFixtureObject()
        var response = try XCTUnwrap(
            (fixture["botChatCreate"] as? [String: Any])?["response"] as? [String: Any]
        )
        response["providerId"] = NSNull()
        response["modelId"] = NSNull()
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotChatCreateResponse.self,
                from: data(for: response)
            )
        )
    }

    func testChatTimelineValidatesCancellationClaimAndLegacyOffsets() throws {
        let fixture = try sharedFixtureObject()
        var validCancellation = try XCTUnwrap(fixture["chat"] as? [String: Any])
        var cancellationMessages = try XCTUnwrap(validCancellation["messages"] as? [[String: Any]])
        var cancellationTimeline = Self.validTimeline()
        cancellationTimeline["status"] = "cancelled"
        cancellationTimeline["cancellationOrigin"] = "user_stop"
        cancellationMessages[1]["timeline"] = cancellationTimeline
        validCancellation["messages"] = cancellationMessages
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: validCancellation))
        )

        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = Self.validTimeline()
            timeline["cancellationOrigin"] = "user_stop"
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = Self.validTimeline()
            timeline["status"] = "cancelled"
            timeline["cancellationOrigin"] = "future_origin"
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = Self.validTimeline()
            timeline["status"] = "cancelled"
            timeline["cancellationOrigin"] = NSNull()
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }

        var validClaim = try XCTUnwrap(fixture["chat"] as? [String: Any])
        var claimMessages = try XCTUnwrap(validClaim["messages"] as? [[String: Any]])
        var claimTimeline = Self.validTimeline()
        var claimSteps = try XCTUnwrap(claimTimeline["steps"] as? [[String: Any]])
        claimSteps[0]["status"] = "failed"
        claimTimeline["steps"] = claimSteps
        claimTimeline["claimCheck"] = [
            "kind": "unverified_success",
            "stepIds": ["tool-1"],
        ]
        claimMessages[1]["timeline"] = claimTimeline
        validClaim["messages"] = claimMessages
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: validClaim))
        )

        for invalidStepIDs: [Any] in [[], ["tool-1", "tool-1"], ["tool-404"]] {
            try assertCanonicalChatRejected { candidate in
                var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
                var timeline = claimTimeline
                timeline["claimCheck"] = [
                    "kind": "unverified_success",
                    "stepIds": invalidStepIDs,
                ]
                messages[1]["timeline"] = timeline
                candidate["messages"] = messages
            }
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = claimTimeline
            timeline["status"] = "running"
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = claimTimeline
            timeline["claimCheck"] = NSNull()
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = Self.validTimeline()
            timeline["version"] = 2
            var steps = try XCTUnwrap(timeline["steps"] as? [[String: Any]])
            steps[0]["contentOffset"] = -1
            timeline["steps"] = steps
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = Self.validTimeline()
            var steps = try XCTUnwrap(timeline["steps"] as? [[String: Any]])
            steps[0]["order"] = 200
            timeline["steps"] = steps
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
    }

    func testGenericChatDecoderRejectsUnsafeNestedAttachmentOutcomeAndTimelineFields() throws {
        let fixture = try sharedFixtureObject()
        var validChat = try XCTUnwrap(fixture["chat"] as? [String: Any])
        var validMessages = try XCTUnwrap(validChat["messages"] as? [[String: Any]])
        validMessages[0]["attachments"] = [
            [
                "id": "attachment_fixture_01",
                "name": "protocol.txt",
                "mimeType": "text/plain",
                "kind": "text",
                "size": 42,
            ]
        ]
        validMessages[0]["outcome"] = [
            "status": "failed",
            "category": "timeout",
            "attempts": 2,
            "retryExhausted": true,
        ]
        validMessages[1]["timeline"] = Self.validTimeline()
        validChat["messages"] = validMessages
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: validChat))
        )

        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            messages[0]["attachments"] = [
                [
                    "id": "attachment/secret",
                    "name": "protocol.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "size": 42,
                ]
            ]
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            messages[0]["attachments"] = [
                [
                    "id": "attachment_fixture_01",
                    "name": "../protocol.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "size": 42,
                ]
            ]
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            messages[0]["attachments"] = [
                [
                    "id": "attachment_fixture_01",
                    "name": "protocol.txt",
                    "mimeType": String(repeating: "m", count: 121),
                    "kind": "text",
                    "size": 42,
                ]
            ]
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            messages[0]["attachments"] = [
                [
                    "id": "attachment_fixture_01",
                    "name": "protocol.txt",
                    "mimeType": "text/plain",
                    "kind": "text",
                    "size": AidenRemoteProtocol.maxSafeInteger + 1,
                ]
            ]
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            messages[0]["outcome"] = [
                "status": "failed",
                "category": "private-provider-detail",
            ]
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            messages[0]["outcome"] = [
                "status": "failed",
                "attempts": 17,
            ]
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            messages[0]["outcome"] = [
                "status": "failed",
                "category": NSNull(),
            ]
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = Self.validTimeline()
            var steps = try XCTUnwrap(timeline["steps"] as? [[String: Any]])
            steps[0]["target"] = "/Users/private/secret"
            timeline["steps"] = steps
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = Self.validTimeline()
            var steps = try XCTUnwrap(timeline["steps"] as? [[String: Any]])
            steps[0].removeValue(forKey: "toolCallId")
            timeline["steps"] = steps
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            var timeline = Self.validTimeline()
            var steps = try XCTUnwrap(timeline["steps"] as? [[String: Any]])
            steps[0]["contentOffset"] = 10_000
            timeline["steps"] = steps
            messages[1]["timeline"] = timeline
            candidate["messages"] = messages
        }
        try assertCanonicalChatRejected { candidate in
            var messages = try XCTUnwrap(candidate["messages"] as? [[String: Any]])
            messages[1]["timeline"] = NSNull()
            candidate["messages"] = messages
        }
    }

    func testGenericChatTimelineOffsetsUseJavaScriptUTF16CodeUnits() throws {
        let fixture = try sharedFixtureObject()
        var chat = try XCTUnwrap(fixture["chat"] as? [String: Any])
        var messages = try XCTUnwrap(chat["messages"] as? [[String: Any]])
        messages[1]["text"] = "😀"
        var timeline = Self.validTimeline()
        var steps = try XCTUnwrap(timeline["steps"] as? [[String: Any]])
        steps[0]["contentOffset"] = 2
        timeline["steps"] = steps
        messages[1]["timeline"] = timeline
        chat["messages"] = messages

        let decoded = try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: chat))
        XCTAssertEqual(decoded.messages[1].timeline?.steps.first?.contentOffset, 2)

        steps[0]["contentOffset"] = 3
        timeline["steps"] = steps
        messages[1]["timeline"] = timeline
        chat["messages"] = messages
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: chat))
        )
    }

    func testConversationApprovalResponseRequiresWaitingState() throws {
        let fixture = try sharedFixtureObject()
        var conversation = try XCTUnwrap(fixture["botConversation"] as? [String: Any])
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenBotConversationItem.self,
                from: data(for: conversation)
            )
        )

        conversation["activityState"] = "idle"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotConversationItem.self,
                from: data(for: conversation)
            )
        )

        conversation["canRespondToApproval"] = false
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenBotConversationItem.self,
                from: data(for: conversation)
            )
        )
    }

    private static func validTimeline() -> [String: Any] {
        [
            "version": 3,
            "generationId": "stream_fixture_01",
            "status": "completed",
            "startedAt": 1_000,
            "finishedAt": 2_000,
            "steps": [
                [
                    "id": "tool-1",
                    "order": 0,
                    "kind": "tool",
                    "toolCallId": "call-1",
                    "toolName": "read_file",
                    "label": "Read file",
                    "status": "completed",
                    "startedAt": 1_000,
                    "updatedAt": 2_000,
                    "finishedAt": 2_000,
                    "contentOffset": 0,
                    "target": "README.md",
                ]
            ],
        ]
    }

    /// Revision 27 retires `openingGreeting`. A body from an older client is
    /// still accepted with the key ignored; a patch that only carried the
    /// greeting changes nothing and is rejected like an empty patch.
    func testIdentityPatchAcceptsAndIgnoresRetiredGreetingAndRejectsEmptyPatch() throws {
        let patch = try AidenRemoteJSONDecoder.decode(
            AidenBotIdentityPatch.self,
            from: Data(#"{"purpose":"Plans meals","openingGreeting":"Hi!"}"#.utf8)
        )
        XCTAssertEqual(patch.purpose, "Plans meals")
        let encoded = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(patch)) as? [String: Any]
        )
        XCTAssertEqual(Set(encoded.keys), ["purpose"])
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotIdentityPatch.self,
                from: Data(#"{"openingGreeting":"Hi!"}"#.utf8)
            )
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotIdentityPatch.self, from: Data(#"{}"#.utf8))
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotIdentityPatch.self,
                from: Data(#"{"purpose":"Plans meals","openingGreetings":"typo"}"#.utf8)
            ),
            "Only the retired key is tolerated; other unknown request keys still fail closed"
        )
    }

    func testAvatarUploadContractsFailClosedAtAuthorityBoundaries() throws {
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAvatarUpload.self,
                from: Data(#"{"mimeType":"image/jpeg","data":"AQID"}"#.utf8)
            )
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAvatarUpload.self,
                from: Data(#"{"mimeType":"image/png","data":"AQID","unexpected":true}"#.utf8)
            )
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAvatarAsset.self,
                from: Data(
                    #"{"assetRevision":"asset_1","mimeType":"image/jpeg","width":512,"height":512,"byteSize":1}"#.utf8)
            )
        )
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotAvatarAsset.self,
                from: Data(
                    #"{"assetRevision":"asset_1","mimeType":"image/png","width":511,"height":512,"byteSize":1}"#.utf8)
            )
        )
    }

    func testBotAndConversationTimestampsCannotMoveBackwards() throws {
        let fixture = try sharedFixtureObject()
        var summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
        summary["updatedAt"] = "2026-08-18T16:59:59.000Z"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotSummary.self, from: data(for: summary))
        )

        var conversation = try XCTUnwrap(fixture["botConversation"] as? [String: Any])
        conversation["updatedAt"] = "2026-08-18T18:49:59.000Z"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotConversationItem.self,
                from: data(for: conversation)
            )
        )
    }

    func testSubMillisecondTimestampOrderingFailsClosed() throws {
        let fixture = try sharedFixtureObject()

        var chat = try XCTUnwrap(fixture["chat"] as? [String: Any])
        chat["createdAt"] = "2026-08-18T19:04:00.1239Z"
        chat["updatedAt"] = "2026-08-18T19:04:00.1230Z"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: chat))
        )

        var summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
        summary["createdAt"] = "2026-08-18T19:04:00.1239Z"
        summary["updatedAt"] = "2026-08-18T19:04:00.1230Z"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenBotSummary.self, from: data(for: summary))
        )

        var conversation = try XCTUnwrap(fixture["botConversation"] as? [String: Any])
        conversation["createdAt"] = "2026-08-18T19:04:00.1239Z"
        conversation["updatedAt"] = "2026-08-18T19:04:00.1230Z"
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotConversationItem.self,
                from: data(for: conversation)
            )
        )

        chat["createdAt"] = "2026-08-18T19:04:00.1239000000000Z"
        chat["updatedAt"] = "2026-08-18T19:04:00.1239Z"
        XCTAssertNoThrow(
            try AidenRemoteJSONDecoder.decode(AidenChat.self, from: data(for: chat))
        )
    }

    func testSharedFixtureComparesCrossProjectionTimestampsAtFullWirePrecision() throws {
        try assertSharedFixtureRejected { fixture in
            var summary = try XCTUnwrap(fixture["botSummary"] as? [String: Any])
            summary["updatedAt"] = "2026-08-18T18:45:00.1239Z"
            fixture["botSummary"] = summary

            var list = try XCTUnwrap(fixture["botList"] as? [String: Any])
            var bots = try XCTUnwrap(list["bots"] as? [[String: Any]])
            bots[0]["updatedAt"] = "2026-08-18T18:45:00.1239Z"
            list["bots"] = bots
            fixture["botList"] = list

            var detail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
            detail["updatedAt"] = "2026-08-18T18:45:00.1230Z"
            fixture["botDetail"] = detail
        }

        try assertSharedFixtureRejected { fixture in
            var conversation = try XCTUnwrap(fixture["botConversation"] as? [String: Any])
            conversation["updatedAt"] = "2026-08-18T19:00:00.1239Z"
            fixture["botConversation"] = conversation

            var page = try XCTUnwrap(fixture["botConversations"] as? [String: Any])
            var conversations = try XCTUnwrap(page["conversations"] as? [[String: Any]])
            conversations[0]["updatedAt"] = "2026-08-18T19:00:00.1230Z"
            page["conversations"] = conversations
            fixture["botConversations"] = page
        }
    }

    func testCatalogEnforces512AggregateModelCeiling() throws {
        let models: [[String: Any]] = (0..<256).map {
            [
                "id": "model_\($0)",
                "label": "Model \($0)",
                "available": true,
                "supportsImages": false,
            ]
        }
        let catalog: [String: Any] = [
            "revision": "catalog_revision",
            "providers": [
                ["id": "provider_one", "label": "One", "available": true, "models": models],
                ["id": "provider_two", "label": "Two", "available": true, "models": models],
            ],
            "fileScopes": [],
            "shellAvailable": true,
            "connections": [],
            "skills": [],
            "otherCapabilities": [],
            "notice": [
                "version": "bot-full-access-v1",
                "requiresAcknowledgement": true,
            ],
        ]
        let decoded = try AidenRemoteJSONDecoder.decode(
            AidenBotCapabilityCatalog.self,
            from: data(for: catalog)
        )
        XCTAssertEqual(decoded.providers.reduce(0) { $0 + $1.models.count }, 512)

        var oversizedCatalog = catalog
        var providers = try XCTUnwrap(oversizedCatalog["providers"] as? [[String: Any]])
        providers.append([
            "id": "provider_three",
            "label": "Three",
            "available": true,
            "models": [
                [
                    "id": "model_extra",
                    "label": "Extra",
                    "available": true,
                    "supportsImages": false,
                ]
            ],
        ])
        oversizedCatalog["providers"] = providers
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenBotCapabilityCatalog.self,
                from: data(for: oversizedCatalog)
            )
        )
    }

    func testGloballyDisabledSkillsRejectStaleSelectionsAndAllowSkillFreeChoices() throws {
        let fixture = try sharedFixtureObject()
        var catalogObject = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
        catalogObject["skills"] = [] as [[String: Any]]
        let catalog = try AidenRemoteJSONDecoder.decode(
            AidenBotCapabilityCatalog.self, from: data(for: catalogObject)
        )
        let update = try XCTUnwrap(fixture["botPolicyUpdate"] as? [String: Any])
        let request = try XCTUnwrap(update["request"] as? [String: Any])
        var selectionObject = try XCTUnwrap(request["custom"] as? [String: Any])
        let stale = try AidenRemoteJSONDecoder.decode(
            AidenBotCustomSelection.self, from: data(for: selectionObject)
        )
        XCTAssertFalse(stale.skillIds.isEmpty)
        XCTAssertFalse(catalog.containsAvailable(stale))
        selectionObject["skillIds"] = [] as [String]
        let skillFree = try AidenRemoteJSONDecoder.decode(
            AidenBotCustomSelection.self, from: data(for: selectionObject)
        )
        XCTAssertTrue(catalog.containsAvailable(skillFree))
    }

    func testDisabledSkillsPreserveSavedDraftsWithoutGrantingNewChoices() throws {
        let fixture = try sharedFixtureObject()
        let decoded = try AidenRemoteJSONDecoder.decode(AidenRemoteContractFixture.self, from: data(for: fixture))
        let saved = try XCTUnwrap(decoded.botPolicyUpdate.response.custom)
        var object = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
        object["skillsEnabled"] = false
        object["skills"] = try XCTUnwrap(object["skills"] as? [[String: Any]]).map { value in
            var option = value
            option["available"] = false
            return option
        }
        let catalog = try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: data(for: object))
        XCTAssertTrue(catalog.containsAvailable(saved))
        let draft = try XCTUnwrap(AidenBotCustomAccessDraft(access: decoded.botPolicyUpdate.response, catalog: catalog))
        XCTAssertEqual(draft.skillIDs, Set(saved.skillIds))
        XCTAssertTrue(draft.isSaveable(in: catalog))
        XCTAssertTrue(try XCTUnwrap(AidenBotCustomAccessDraft(catalog: catalog)).skillIDs.isEmpty)
        var unknownDraft = draft
        unknownDraft.skillIDs = ["skill.unknown"]
        XCTAssertFalse(unknownDraft.isSaveable(in: catalog))
        var unavailableConnection = object
        unavailableConnection["connections"] = try XCTUnwrap(object["connections"] as? [[String: Any]]).map { value in
            var option = value
            option["available"] = false
            return option
        }
        XCTAssertFalse(
            try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: data(for: unavailableConnection))
                .containsAvailable(saved))
        object["skillsEnabled"] = true
        XCTAssertFalse(
            try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: data(for: object))
                .containsAvailable(saved))
        XCTAssertTrue(decoded.botCapabilityCatalog.containsAvailable(saved))
    }

    func testSkillsGateWireDefaultsAndValidation() throws {
        let fixture = try sharedFixtureObject()
        var object = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
        object.removeValue(forKey: "skillsEnabled")
        XCTAssertTrue(
            try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: data(for: object)).skillsEnabled)
        object["skillsEnabled"] = false
        XCTAssertFalse(
            try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: data(for: object)).skillsEnabled)
        for invalid: Any in [NSNull(), "false", 0] {
            object["skillsEnabled"] = invalid
            XCTAssertThrowsError(
                try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: data(for: object)))
        }
    }

    func testCatalogKeepsResponseTombstonesButRejectsUnavailableMutationSelections() throws {
        let fixture = try sharedFixtureObject()
        var catalogObject = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
        var connections = try XCTUnwrap(catalogObject["connections"] as? [[String: Any]])
        connections[0]["available"] = false
        catalogObject["connections"] = connections
        let catalog = try AidenRemoteJSONDecoder.decode(
            AidenBotCapabilityCatalog.self,
            from: data(for: catalogObject)
        )

        let policyUpdate = try XCTUnwrap(fixture["botPolicyUpdate"] as? [String: Any])
        let request = try XCTUnwrap(policyUpdate["request"] as? [String: Any])
        let selectionObject = try XCTUnwrap(request["custom"] as? [String: Any])
        let selection = try AidenRemoteJSONDecoder.decode(
            AidenBotCustomSelection.self,
            from: data(for: selectionObject)
        )
        XCTAssertTrue(catalog.contains(selection))
        XCTAssertFalse(catalog.containsAvailable(selection))

        try assertSharedFixtureRejected { fixture in
            var catalog = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
            var providers = try XCTUnwrap(catalog["providers"] as? [[String: Any]])
            providers[0]["available"] = false
            catalog["providers"] = providers
            fixture["botCapabilityCatalog"] = catalog
        }
        try assertSharedFixtureRejected { fixture in
            var catalog = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
            var connections = try XCTUnwrap(catalog["connections"] as? [[String: Any]])
            connections[0]["available"] = false
            catalog["connections"] = connections
            fixture["botCapabilityCatalog"] = catalog
        }
        try assertSharedFixtureRejected { fixture in
            var catalog = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
            catalog["shellAvailable"] = false
            fixture["botCapabilityCatalog"] = catalog

            var update = try XCTUnwrap(fixture["botPolicyUpdate"] as? [String: Any])
            var updateRequest = try XCTUnwrap(update["request"] as? [String: Any])
            var requestCustom = try XCTUnwrap(updateRequest["custom"] as? [String: Any])
            requestCustom["shellEnabled"] = true
            updateRequest["custom"] = requestCustom
            update["request"] = updateRequest
            var updateResponse = try XCTUnwrap(update["response"] as? [String: Any])
            var responseCustom = try XCTUnwrap(updateResponse["custom"] as? [String: Any])
            responseCustom["shellEnabled"] = true
            updateResponse["custom"] = responseCustom
            update["response"] = updateResponse
            fixture["botPolicyUpdate"] = update
        }
    }

    func testBotChatCreateResponseCannotSelectAnUnavailableProviderModelPair() throws {
        try assertSharedFixtureRejected { fixture in
            var catalog = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
            var providers = try XCTUnwrap(catalog["providers"] as? [[String: Any]])
            providers.append([
                "id": "provider_tombstone",
                "label": "Unavailable provider",
                "available": true,
                "models": [
                    [
                        "id": "model_tombstone",
                        "label": "Unavailable model",
                        "available": false,
                        "supportsImages": false,
                    ]
                ],
            ])
            catalog["providers"] = providers
            fixture["botCapabilityCatalog"] = catalog

            var create = try XCTUnwrap(fixture["botChatCreate"] as? [String: Any])
            var request = try XCTUnwrap(create["request"] as? [String: Any])
            request.removeValue(forKey: "providerId")
            request.removeValue(forKey: "modelId")
            create["request"] = request
            var response = try XCTUnwrap(create["response"] as? [String: Any])
            response["providerId"] = "provider_tombstone"
            response["modelId"] = "model_tombstone"
            create["response"] = response
            fixture["botChatCreate"] = create
        }
    }

    func testCanonicalBotChatCannotSelectAMissingProvider() throws {
        try assertSharedFixtureRejected { fixture in
            var chat = try XCTUnwrap(fixture["chat"] as? [String: Any])
            chat["providerId"] = "provider_missing"
            fixture["chat"] = chat
        }
    }

    func testSharedFixtureBindsMutationsToCatalogRevisionAndBotCeiling() throws {
        try assertSharedFixtureRejected { fixture in
            var update = try XCTUnwrap(fixture["botPolicyUpdate"] as? [String: Any])
            var request = try XCTUnwrap(update["request"] as? [String: Any])
            request["catalogRevision"] = "stale_catalog_revision"
            update["request"] = request
            fixture["botPolicyUpdate"] = update
        }
        try assertSharedFixtureRejected { fixture in
            var create = try XCTUnwrap(fixture["botCreate"] as? [String: Any])
            var request = try XCTUnwrap(create["request"] as? [String: Any])
            request["access"] = [
                "accessMode": "custom",
                "catalogRevision": "bot_catalog_revision_3",
                "custom": [
                    "providerId": "provider_fixture",
                    "modelId": "model_fixture",
                    "fileScopeIds": ["scope.bot_home"],
                    "shellEnabled": false,
                    "connectionIds": [],
                    "skillIds": [],
                    "otherCapabilityIds": [],
                ],
            ]
            create["request"] = request
            fixture["botCreate"] = create
        }
    }

    func testBotWriteAuthorityCannotExistWithoutBotRead() throws {
        let fixture = try sharedFixtureObject()
        var pairingExchange = try XCTUnwrap(fixture["pairingExchange"] as? [String: Any])
        let pairingCapabilities = try XCTUnwrap(pairingExchange["capabilities"] as? [String])
        pairingExchange["capabilities"] = pairingCapabilities.filter { $0 != "bot:read" }
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteContractFixture.PairingExchange.self,
                from: data(for: pairingExchange)
            )
        )

        var server = try XCTUnwrap(fixture["server"] as? [String: Any])
        let serverGrants = try XCTUnwrap(server["capabilities"] as? [String])
        server["capabilities"] = serverGrants.filter { $0 != "bot:read" }
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(AidenServer.self, from: data(for: server))
        )

        let installation: [String: Any] = [
            "instanceId": "instance_fixture_01",
            "deviceId": "device_fixture_01",
            "name": "Fixture Aiden",
            "endpoint": "https://aiden-fixture.example.test/api/aiden/v1",
            "serverSpkiSha256": "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "credentialScope": "fixture_scope",
            "capabilities": ["server:read", "bot:write"],
            "deviceCapabilities": ["server:read", "bot:write"],
            "serverCapabilities": ["server:read", "bot:read", "bot:write"],
            "createdAt": "2026-08-18T19:00:00.000Z",
        ]
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenInstallation.self,
                from: data(for: installation)
            )
        )

        let installationWithUnsupportedGrant: [String: Any] = [
            "instanceId": "instance_fixture_01",
            "deviceId": "device_fixture_01",
            "name": "Fixture Aiden",
            "endpoint": "https://aiden-fixture.example.test/api/aiden/v1",
            "serverSpkiSha256": "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            "credentialScope": "fixture_scope",
            "capabilities": ["server:read", "workspace:manage"],
            "deviceCapabilities": ["server:read", "workspace:manage"],
            "serverCapabilities": ["server:read"],
            "createdAt": "2026-08-18T19:00:00.000Z",
        ]
        XCTAssertThrowsError(
            try AidenRemoteJSONDecoder.decode(
                AidenInstallation.self,
                from: data(for: installationWithUnsupportedGrant)
            )
        )

        try assertSharedFixtureRejected { fixture in
            let capabilities = try XCTUnwrap(fixture["capabilities"] as? [String])
            fixture["capabilities"] = capabilities.filter { $0 != "bot:read" }
        }
    }

    /// Host-issued IDs model the old partial-tool binding and its replacement
    /// service binding. Their identical labels must never establish authority.
    private func composioServiceFixture(retainOldChoice: Bool = true) throws -> (
        baseline: AidenBotDetail, oldCatalog: AidenBotCapabilityCatalog, catalog: AidenBotCapabilityCatalog
    ) {
        let fixture = try sharedFixtureObject()
        var catalog = try XCTUnwrap(fixture["botCapabilityCatalog"] as? [String: Any])
        let old: [String: Any] = ["id": "connection.composio.partial", "label": "Composio", "available": true]
        let service: [String: Any] = ["id": "connection.composio.service", "label": "Composio", "available": true]
        let calendar: [String: Any] = ["id": "connection.calendar", "label": "Calendar", "available": true]
        catalog["revision"] = "catalog.composio.partial"
        catalog["connections"] = [old, calendar]
        let oldCatalog = try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: data(for: catalog))
        catalog["revision"] = "catalog.composio.service"
        var retained = old
        retained["available"] = false
        catalog["connections"] = [service, calendar] + (retainOldChoice ? [retained] : [])
        let currentCatalog = try AidenRemoteJSONDecoder.decode(AidenBotCapabilityCatalog.self, from: data(for: catalog))
        let update = try XCTUnwrap(fixture["botPolicyUpdate"] as? [String: Any])
        var access = try XCTUnwrap(update["response"] as? [String: Any])
        var custom = try XCTUnwrap(access["custom"] as? [String: Any])
        custom["connectionIds"] = ["connection.composio.partial"]
        access["custom"] = custom
        var detail = try XCTUnwrap(fixture["botDetail"] as? [String: Any])
        detail["access"] = access
        let baseline = try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: data(for: detail))
        return (baseline, oldCatalog, currentCatalog)
    }

    func testComposioServiceOffersOneCurrentAllowChoiceAndKeepsGenericConnections() throws {
        let fixture = try composioServiceFixture()
        let visible = aidenBotVisibleCapabilityOptions(fixture.catalog.connections, selectedIDs: [])
        XCTAssertEqual(visible.map(\.id), ["connection.composio.service", "connection.calendar"])
        XCTAssertEqual(visible.map(\.label), ["Composio", "Calendar"])
        let draft = try XCTUnwrap(AidenBotCustomAccessDraft(access: fixture.baseline.access, catalog: fixture.catalog))
        let selectedRows = aidenBotVisibleCapabilityOptions(
            fixture.catalog.connections, selectedIDs: draft.connectionIDs)
        let oldChoice = try XCTUnwrap(selectedRows.first { $0.id == "connection.composio.partial" })
        XCTAssertFalse(oldChoice.available)
        XCTAssertTrue(aidenBotCapabilityOptionTitle(oldChoice, isSelected: true).contains("Unavailable"))
        XCTAssertFalse(draft.connectionIDs.contains("connection.composio.service"))
    }

    func testStaleComposioCustomSelectionNeverRebindsDuringUnrelatedEditOrRebase() throws {
        for retainedTombstone in [true, false] {
            let fixture = try composioServiceFixture(retainOldChoice: retainedTombstone)
            var draft = try XCTUnwrap(AidenBotEditorDraft(detail: fixture.baseline, catalog: fixture.oldCatalog))
            draft.name = "Renamed helper"
            let rebased = try aidenBotEditorRebasedDraft(
                draft, baseline: fixture.baseline,
                baselineCatalog: fixture.oldCatalog, authoritative: fixture.baseline,
                authoritativeCatalog: fixture.catalog)
            XCTAssertEqual(try rebased.identityPatch(comparedTo: fixture.baseline)?.name, "Renamed helper")
            XCTAssertEqual(rebased.customAccess.connectionIDs, ["connection.composio.partial"])
            XCTAssertFalse(rebased.isSaveable(catalog: fixture.catalog))
            XCTAssertThrowsError(try rebased.accessUpdate(catalog: fixture.catalog)) { error in
                XCTAssertEqual(error as? AidenBotContractError, .invalidCombination("unavailable custom access"))
            }
        }
    }

    func testExplicitComposioServiceSelectionAllowsOnlyTheNewHostBinding() throws {
        let fixture = try composioServiceFixture()
        var draft = try XCTUnwrap(AidenBotEditorDraft(detail: fixture.baseline, catalog: fixture.catalog))
        draft.customAccess.connectionIDs.remove("connection.composio.partial")
        draft.customAccess.connectionIDs.insert("connection.composio.service")
        guard case .custom(let revision, let selection, _) = try draft.accessUpdate(catalog: fixture.catalog) else {
            return XCTFail("Custom service selection must remain Custom")
        }
        XCTAssertEqual(revision, "catalog.composio.service")
        XCTAssertEqual(selection.connectionIds, ["connection.composio.service"])
        XCTAssertFalse(selection.connectionIds.contains("connection.calendar"))
        XCTAssertTrue(fixture.catalog.containsAvailable(selection))
        XCTAssertTrue(try draft.changesAccess(comparedTo: fixture.baseline, catalog: fixture.catalog))
    }

    @MainActor
    func testUnrelatedAdvancedSaveCannotSendAReplacementComposioGrant() async throws {
        let fixture = try composioServiceFixture()
        var draft = try XCTUnwrap(AidenBotEditorDraft(detail: fixture.baseline, catalog: fixture.oldCatalog))
        draft.name = "Renamed helper"
        let encoder = JSONEncoder()
        encoder.dateEncodingStrategy = .iso8601
        var authoritativeObject = try XCTUnwrap(
            JSONSerialization.jsonObject(with: encoder.encode(fixture.baseline)) as? [String: Any])
        authoritativeObject["name"] = draft.name
        authoritativeObject["revision"] = "bot_revision_renamed"
        let authoritative = try AidenRemoteJSONDecoder.decode(AidenBotDetail.self, from: data(for: authoritativeObject))
        var accessWrites = 0
        let outcome = await aidenBotAdvancedSave(
            draft: draft, baseline: fixture.baseline, catalog: fixture.catalog,
            operations: AidenBotAdvancedSaveOperations(
                waitForConnection: { _ in true },
                updateIdentity: { _, _ in authoritative }, updateAccess: { _, _ in accessWrites += 1 },
                readBot: { authoritative }, readCatalog: { fixture.catalog }))
        XCTAssertEqual(accessWrites, 0, "An unrelated edit cannot authorize a replacement connection binding")
        XCTAssertEqual(outcome, .failed(AidenBotAdvancedCopy.changedOnMac))
        XCTAssertEqual(authoritative.access.custom?.connectionIds, ["connection.composio.partial"])
    }

    func testCustomAccessDraftStartsFromAllAvailableFullAccessChoices() throws {
        let fixtureURL = try XCTUnwrap(sharedContractFixtureURL)
        let fixture = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
        let draft = try XCTUnwrap(
            AidenBotCustomAccessDraft(
                access: fixture.botPolicy,
                catalog: fixture.botCapabilityCatalog
            )
        )

        XCTAssertTrue(draft.isSaveable(in: fixture.botCapabilityCatalog))
        XCTAssertEqual(
            draft.connectionIDs,
            Set(fixture.botCapabilityCatalog.connections.filter(\.available).map(\.id))
        )
        XCTAssertEqual(
            draft.skillIDs,
            Set(fixture.botCapabilityCatalog.skills.filter(\.available).map(\.id))
        )
        XCTAssertEqual(draft.shellEnabled, fixture.botCapabilityCatalog.shellAvailable)
    }

    func testCustomAccessDraftPreservesAnExistingCustomReduction() throws {
        let fixtureURL = try XCTUnwrap(sharedContractFixtureURL)
        let fixture = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
        let access = fixture.botPolicyUpdate.response
        let draft = try XCTUnwrap(
            AidenBotCustomAccessDraft(
                access: access,
                catalog: fixture.botCapabilityCatalog
            )
        )

        XCTAssertEqual(try draft.selection(), try XCTUnwrap(access.custom))
    }

    func testBotEditorCustomizeFirstBuildsCustomCreateRequestOnlyOnSave() throws {
        let fixtureURL = try XCTUnwrap(sharedContractFixtureURL)
        let fixture = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
        var draft = try XCTUnwrap(
            AidenBotEditorDraft(catalog: fixture.botCapabilityCatalog, defaultAccess: .custom)
        )
        draft.name = "  Research Helper  "
        draft.purpose = "  Finds and explains sources  "
        draft.instructions = "  Verify important claims before answering.  "

        XCTAssertFalse(draft.usesFullAccess)
        let request = try draft.createRequest(catalog: fixture.botCapabilityCatalog)
        XCTAssertEqual(request.name, "Research Helper")
        XCTAssertEqual(request.purpose, "Finds and explains sources")
        let encoded = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? [String: Any]
        )
        XCTAssertNil(encoded["openingGreeting"], "Revision 27 never sends a greeting")
        XCTAssertEqual(request.instructions, "Verify important claims before answering.")
        XCTAssertEqual(request.avatar, .recipe(AidenBotEditorDraft.defaultAvatar))
        guard case .custom(let revision, let selection, let visionSelection) = request.access else {
            return XCTFail("Customize First must create a Custom Bot")
        }
        XCTAssertEqual(revision, fixture.botCapabilityCatalog.revision)
        XCTAssertTrue(fixture.botCapabilityCatalog.containsAvailable(selection))
        XCTAssertEqual(visionSelection, fixture.botDetail.visionModelSelection)
    }

    func testBotEditorIdentityDraftDoesNotCreateEmptyPatch() throws {
        let fixtureURL = try XCTUnwrap(sharedContractFixtureURL)
        let fixture = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
        let draft = try XCTUnwrap(
            AidenBotEditorDraft(
                detail: fixture.botDetail,
                catalog: fixture.botCapabilityCatalog
            )
        )

        XCTAssertNil(try draft.identityPatch(comparedTo: fixture.botDetail))
    }

    func testFullAccessBotModelIsOwnedByNewAndEditBotSettings() throws {
        var object = try sharedFixtureObject()
        var catalog = try XCTUnwrap(object["botCapabilityCatalog"] as? [String: Any])
        var providers = try XCTUnwrap(catalog["providers"] as? [[String: Any]])
        var provider = try XCTUnwrap(providers.first)
        var models = try XCTUnwrap(provider["models"] as? [[String: Any]])
        models.append([
            "id": "model_fixture_2",
            "label": "Fixture Model 2",
            "available": true,
            "supportsImages": true,
        ])
        provider["models"] = models
        providers[0] = provider
        catalog["providers"] = providers
        object["botCapabilityCatalog"] = catalog
        let fixture = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: data(for: object)
        )
        var draft = try XCTUnwrap(
            AidenBotEditorDraft(detail: fixture.botDetail, catalog: fixture.botCapabilityCatalog)
        )
        XCTAssertEqual(draft.customAccess.modelID, "model_fixture")
        XCTAssertFalse(
            try draft.changesAccess(
                comparedTo: fixture.botDetail,
                catalog: fixture.botCapabilityCatalog
            ))

        draft.customAccess.modelID = "model_fixture_2"
        XCTAssertTrue(
            try draft.changesAccess(
                comparedTo: fixture.botDetail,
                catalog: fixture.botCapabilityCatalog
            ))
        guard
            case .full(_, let selection, let visionSelection) = try draft.accessUpdate(
                catalog: fixture.botCapabilityCatalog)
        else {
            return XCTFail("Full Access must carry the model selected in Edit Bot")
        }
        XCTAssertEqual(selection?.providerId, "provider_fixture")
        XCTAssertEqual(selection?.modelId, "model_fixture_2")
        XCTAssertNil(visionSelection)
    }

    func testBotEditorConflictRebasePreservesOnlyUserEditedFields() throws {
        var originalObject = try sharedFixtureObject()
        var originalCatalog = try XCTUnwrap(
            originalObject["botCapabilityCatalog"] as? [String: Any]
        )
        var providers = try XCTUnwrap(originalCatalog["providers"] as? [[String: Any]])
        var provider = try XCTUnwrap(providers.first)
        var models = try XCTUnwrap(provider["models"] as? [[String: Any]])
        models.append([
            "id": "model_fixture_2",
            "label": "Fixture Model 2",
            "available": true,
            "supportsImages": true,
        ])
        provider["models"] = models
        providers[0] = provider
        originalCatalog["providers"] = providers
        originalObject["botCapabilityCatalog"] = originalCatalog
        let original = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: data(for: originalObject)
        )
        var userDraft = try XCTUnwrap(
            AidenBotEditorDraft(
                detail: original.botDetail,
                catalog: original.botCapabilityCatalog
            )
        )
        userDraft.name = "User-edited Scout"

        var authoritativeObject = originalObject
        var authoritativeBot = try XCTUnwrap(
            authoritativeObject["botDetail"] as? [String: Any]
        )
        authoritativeBot["purpose"] = "Purpose changed on the Mac"
        authoritativeBot["instructions"] = "Instructions changed on the Mac."
        authoritativeBot["revision"] = "bot_revision_8"
        authoritativeBot["modelSelection"] = [
            "providerId": "provider_fixture",
            "modelId": "model_fixture_2",
        ]
        authoritativeObject["botDetail"] = authoritativeBot
        let authoritative = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: data(for: authoritativeObject)
        )

        let rebased = try aidenBotEditorRebasedDraft(
            userDraft,
            baseline: original.botDetail,
            baselineCatalog: original.botCapabilityCatalog,
            authoritative: authoritative.botDetail,
            authoritativeCatalog: authoritative.botCapabilityCatalog
        )

        XCTAssertEqual(rebased.name, "User-edited Scout")
        XCTAssertEqual(rebased.purpose, "Purpose changed on the Mac")
        XCTAssertEqual(rebased.instructions, "Instructions changed on the Mac.")
        XCTAssertEqual(rebased.customAccess.modelID, "model_fixture_2")
    }

    func testBotEditorDirtyStateDistinguishesCleanCreateAndEditBaselines() throws {
        let fixtureURL = try XCTUnwrap(sharedContractFixtureURL)
        let fixture = try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: Data(contentsOf: fixtureURL)
        )
        let cleanCreate = try XCTUnwrap(
            AidenBotEditorDraft(catalog: fixture.botCapabilityCatalog, defaultAccess: .custom)
        )
        XCTAssertFalse(
            aidenBotEditorIsDirty(
                draft: cleanCreate,
                cleanCreateDraft: cleanCreate,
                baselineBot: nil,
                catalog: fixture.botCapabilityCatalog,
                isCreating: true
            ))
        var dirtyCreate = cleanCreate
        dirtyCreate.name = "Helper"
        XCTAssertTrue(
            aidenBotEditorIsDirty(
                draft: dirtyCreate,
                cleanCreateDraft: cleanCreate,
                baselineBot: nil,
                catalog: fixture.botCapabilityCatalog,
                isCreating: true
            ))

        var editDraft = try XCTUnwrap(
            AidenBotEditorDraft(detail: fixture.botDetail, catalog: fixture.botCapabilityCatalog)
        )
        XCTAssertFalse(
            aidenBotEditorIsDirty(
                draft: editDraft,
                cleanCreateDraft: nil,
                baselineBot: fixture.botDetail,
                catalog: fixture.botCapabilityCatalog,
                isCreating: false
            ))
        XCTAssertTrue(
            aidenBotEditorIsDirty(
                draft: editDraft,
                cleanCreateDraft: nil,
                baselineBot: fixture.botDetail,
                catalog: fixture.botCapabilityCatalog,
                isCreating: false,
                hasAvatarCandidate: true
            ), "An accepted photo preview must require an explicit use or discard decision.")
        editDraft.purpose += " updated"
        XCTAssertTrue(
            aidenBotEditorIsDirty(
                draft: editDraft,
                cleanCreateDraft: nil,
                baselineBot: fixture.botDetail,
                catalog: fixture.botCapabilityCatalog,
                isCreating: false
            ))
    }

    func testBotEditorCreateFailureFreezesOnlyAmbiguousOutcomes() throws {
        func refusal(_ status: Int, _ code: String) throws -> AidenRemoteClientError {
            let body = try AidenRemoteJSONDecoder.decode(
                AidenRemoteErrorEnvelope.Body.self,
                from: Data(#"{"code":"\#(code)","message":"Refused.","requestId":"req_test_1","retryable":false}"#.utf8)
            )
            return .server(statusCode: status, body: body)
        }
        XCTAssertTrue(
            aidenBotEditorCreateFailureIsAmbiguous(URLError(.networkConnectionLost)),
            "A lost response may follow a committed POST and must retain the exact key."
        )
        XCTAssertTrue(
            aidenBotEditorCreateFailureIsAmbiguous(AidenRemoteClientError.invalidResponse),
            "A malformed success response is still ambiguous."
        )
        XCTAssertTrue(
            aidenBotEditorCreateFailureIsAmbiguous(AidenRemoteClientError.unexpectedStatus(503))
        )
        XCTAssertTrue(
            aidenBotEditorCreateFailureIsAmbiguous(AidenRemoteClientError.unexpectedStatus(409)),
            "An unparsed 409 body cannot prove the request did not reach the host."
        )
        XCTAssertTrue(
            aidenBotEditorCreateFailureIsAmbiguous(try refusal(409, "idempotency_in_flight")),
            "An in-flight conflict must retain the key for replay."
        )
        XCTAssertTrue(
            aidenBotEditorCreateFailureIsAmbiguous(try refusal(500, "internal_error")),
            "A live 500 internal_error may have committed and must retain the key."
        )
        XCTAssertFalse(
            aidenBotEditorCreateFailureIsAmbiguous(try refusal(409, "internal_error")),
            "A decoded replayed 409 internal_error is a settled Bot-ledger rejection and must release the key."
        )
        XCTAssertFalse(
            aidenBotEditorCreateFailureIsAmbiguous(try refusal(409, "revision_conflict")),
            "A definite before-effect conflict must unlock the draft for correction."
        )
        XCTAssertFalse(
            aidenBotEditorCreateFailureIsAmbiguous(try refusal(422, "invalid_request")),
            "A structured validation refusal must unlock the draft for correction."
        )
    }

    func testCustomAccessOnlyShowsAvailableOptionsAndSelectedTombstones() throws {
        let available = try AidenRemoteJSONDecoder.decode(
            AidenBotCapabilityOption.self,
            from: data(for: [
                "id": "skill:available",
                "label": "Available skill",
                "available": true,
                "description": "Ready to use",
            ])
        )
        let rejected = try AidenRemoteJSONDecoder.decode(
            AidenBotCapabilityOption.self,
            from: data(for: [
                "id": "skill:rejected",
                "label": "Invalid skill",
                "available": false,
                "description": "Unavailable",
            ])
        )

        XCTAssertEqual(
            aidenBotVisibleCapabilityOptions([available, rejected], selectedIDs: []),
            [available]
        )
        XCTAssertEqual(
            aidenBotVisibleCapabilityOptions(
                [available, rejected],
                selectedIDs: [rejected.id]
            ),
            [available, rejected]
        )
        XCTAssertEqual(
            aidenBotCapabilityOptionTitle(rejected, isSelected: true),
            "Previously selected skill — unavailable"
        )
    }

    func testSemanticAvatarPresentationUsesColourAndShape() {
        let recipe = AidenBotAvatarRecipe(shape: .hex, color: .coral)
        XCTAssertEqual(
            aidenBotAvatarPresentation(.recipe(recipe)),
            AidenBotAvatarPresentation(shape: .hex, color: .coral)
        )
    }

    // MARK: Contract revision 27: memory, proactivity and session cards

    private func decodedSharedFixture() throws -> AidenRemoteContractFixture {
        try AidenRemoteJSONDecoder.decode(
            AidenRemoteContractFixture.self,
            from: Data(contentsOf: try XCTUnwrap(sharedContractFixtureURL))
        )
    }

    private func decodes<T: Decodable>(_ type: T.Type, _ object: Any) -> Bool {
        guard let data = try? JSONSerialization.data(withJSONObject: object) else { return false }
        return (try? AidenRemoteJSONDecoder.decode(type, from: data)) != nil
    }

    func testRevision27FixturesDecodeMemoryProactivityAndSessionCards() throws {
        let fixture = try decodedSharedFixture()
        let raw = try sharedFixtureObject()

        XCTAssertGreaterThanOrEqual(fixture.contractRevision, 27)
        XCTAssertTrue(fixture.server.features.contains(AidenBotHostFeature.memory))
        XCTAssertTrue(fixture.server.features.contains(AidenBotHostFeature.proactive))

        // GET /bots/{id}/memory
        let memory = fixture.botMemory
        XCTAssertTrue(memory.readable)
        XCTAssertEqual(
            memory.user.entries.map(\.text), ["Prefers short answers.", "Has two kids, Mia (8) and Leo (5)."])
        XCTAssertEqual(memory.memory.entries.map(\.id), ["a1b2c3d4e5f60718"])
        XCTAssertEqual(memory.user.limitChars, 1_375)
        XCTAssertEqual(memory.memory.limitChars, 2_200)
        XCTAssertEqual(memory.updatedAt?.rawValue, "2026-08-19T15:00:00.000Z")
        XCTAssertEqual(AidenBotMemoryCopy.count(memory), "3 things")

        // POST /bots/{id}/memory/edits: the request this client sends is the
        // fixture's request byte-for-byte in meaning, and the view comes back.
        let edit = try AidenBotMemoryEdit.replacing(
            target: .user,
            entryId: "0f1e2d3c4b5a6978",
            text: "  Prefers short, friendly answers.  "
        )
        XCTAssertEqual(fixture.botMemoryEdit.request, AidenBotMemoryEditRequest(edit: edit))
        let editObject = try XCTUnwrap(raw["botMemoryEdit"] as? [String: Any])
        let encodedRequest = try JSONSerialization.jsonObject(
            with: JSONEncoder().encode(AidenBotMemoryEditRequest(edit: edit)))
        XCTAssertEqual(encodedRequest as? NSDictionary, editObject["request"] as? NSDictionary)
        XCTAssertTrue(
            fixture.botMemoryEdit.response.view.user.entries.contains { $0.text == "Prefers short, friendly answers." })
        XCTAssertEqual(
            fixture.botMemoryEdit.errors.map { "\($0.status) \($0.code)" },
            ["404 memory_entry_not_found", "422 memory_over_budget", "422 memory_blocked"]
        )

        // POST /bots/{id}/routine-proposals/{proposalId}/respond
        XCTAssertEqual(fixture.botRoutineProposalRespond.request.decision, .accept)
        XCTAssertEqual(fixture.botRoutineProposalRespond.response.status, .accepted)
        XCTAssertEqual(fixture.botRoutineProposalRespond.response.routineId, "task_fixture_routine_03")

        // GET /bots/{id}/routine-suggestions, prefilled into the editor.
        let suggestion = try XCTUnwrap(fixture.botRoutineSuggestions.suggestions.first)
        XCTAssertEqual(suggestion.id, "daily-check-in")
        XCTAssertEqual(suggestion.schedule, .daily(time: "09:00"))
        XCTAssertEqual(suggestion.label, "Every day at 9:00 AM")
        let draft = AidenBotRoutineDraft(suggestion: suggestion)
        XCTAssertEqual(draft.name, "Daily check-in")
        XCTAssertEqual(draft.message, suggestion.prompt)
        XCTAssertEqual(draft.frequency, .daily)
        XCTAssertEqual(try draft.createRequest(timezone: "UTC").schedule, .daily(time: "09:00"))

        // GET /bots/routine-notifications
        let notification = try XCTUnwrap(fixture.botRoutineNotifications.notifications.first)
        XCTAssertEqual(notification.id, "run_fixture_bot_01")
        XCTAssertEqual(notification.botName, "Scout")
        XCTAssertEqual(notification.routineName, "Morning brief")
        XCTAssertEqual(notification.status, .succeeded)
        XCTAssertEqual(fixture.botRoutineNotifications.now.rawValue, "2026-08-19T15:01:00.000Z")

        // A `bot:cards` session: a memory caption and two proposal cards.
        let cards = fixture.botSessionCards
        XCTAssertEqual(cards.entries.map(\.id), ["entry_20", "entry_21", "entry_22"])
        guard case .memoryUpdate("entry_20", _, _) = cards.entries[0],
            case .routineProposal(let pending) = cards.entries[1],
            case .routineProposal(let accepted) = cards.entries[2]
        else {
            return XCTFail("the cards fixture holds a memory update and two proposals")
        }
        XCTAssertEqual(pending.status, .pending)
        XCTAssertNil(pending.routineId)
        XCTAssertEqual(pending.proposalId, "7d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a11")
        XCTAssertEqual(accepted.status, .accepted)
        XCTAssertEqual(accepted.routineId, "task_fixture_routine_02")
        XCTAssertEqual(
            AidenBotTranscriptRow.rows(for: cards.entries).map(\.id),
            ["entry_20", "entry_21", "entry_22"]
        )
        let roundTripped = try AidenRemoteJSONDecoder.decode(AidenBotSession.self, from: JSONEncoder().encode(cards))
        XCTAssertEqual(roundTripped, cards)
    }

    func testBotCardsIsANegotiableDeviceCapability() throws {
        let response = try AidenRemoteJSONDecoder.decode(
            AidenRemoteDeviceCapabilitiesUpdateResponse.self,
            from: Data(#"{"capabilities":["server:read","bot:read","bot:cards"]}"#.utf8)
        )
        XCTAssertTrue(response.capabilities.contains(.botCards))

        // The phone asks for cards only when the Mac lists the opt-in in its
        // support inventory.
        let server = try XCTUnwrap(try sharedFixtureObject()["server"] as? [String: Any])
        XCTAssertFalse(
            try AidenRemoteJSONDecoder.decode(
                AidenServer.self,
                from: JSONSerialization.data(withJSONObject: server)
            ).supportsBotCards)
        var offering = server
        offering["serverCapabilities"] = (try XCTUnwrap(server["serverCapabilities"] as? [String])) + ["bot:cards"]
        XCTAssertTrue(
            try AidenRemoteJSONDecoder.decode(
                AidenServer.self,
                from: JSONSerialization.data(withJSONObject: offering)
            ).supportsBotCards)
    }

    /// Revision 30: `bot:activity` is negotiated like `bot:cards`, and the phone
    /// shows the activity UI only with both the Mac's token and this device's grant.
    func testBotActivityNeedsTheMacsFeatureAndThisDevicesGrant() throws {
        let response = try AidenRemoteJSONDecoder.decode(
            AidenRemoteDeviceCapabilitiesUpdateResponse.self,
            from: Data(#"{"capabilities":["server:read","bot:read","bot:activity"]}"#.utf8)
        )
        XCTAssertTrue(response.capabilities.contains(.botActivity))

        let server = try XCTUnwrap(try sharedFixtureObject()["server"] as? [String: Any])
        let features = try XCTUnwrap(server["features"] as? [String])
        let granted = try XCTUnwrap(server["capabilities"] as? [String])
        let supported = try XCTUnwrap(server["serverCapabilities"] as? [String])
        func decoded(feature: Bool, offered: Bool, grant: Bool) throws -> AidenServer {
            var object = server
            object["features"] = feature ? features + ["bot-activity-v1"] : features
            object["serverCapabilities"] = offered ? supported + ["bot:activity"] : supported
            object["capabilities"] = grant ? granted + ["bot:activity"] : granted
            return try AidenRemoteJSONDecoder.decode(
                AidenServer.self, from: JSONSerialization.data(withJSONObject: object))
        }

        let neither = try decoded(feature: false, offered: false, grant: false)
        XCTAssertFalse(neither.offersBotActivity, "an older Mac does not offer the opt-in")
        XCTAssertFalse(neither.supportsBotActivity)
        let featureOnly = try decoded(feature: true, offered: true, grant: false)
        XCTAssertTrue(featureOnly.offersBotActivity, "the phone may ask for it")
        XCTAssertFalse(featureOnly.supportsBotActivity, "but has not been granted it yet")
        XCTAssertFalse(
            try decoded(feature: false, offered: true, grant: true).supportsBotActivity, "a grant without the token")
        XCTAssertTrue(try decoded(feature: true, offered: true, grant: true).supportsBotActivity)
        XCTAssertFalse(
            try decoded(feature: true, offered: false, grant: false).offersBotActivity,
            "the token alone is no offer to ask for the grant"
        )
    }

    func testRevision27ShapesFailClosedLikeTheHostParsers() throws {
        let raw = try sharedFixtureObject()
        let memory = try XCTUnwrap(raw["botMemory"] as? [String: Any])
        XCTAssertTrue(decodes(AidenBotMemory.self, memory))
        XCTAssertTrue(decodes(AidenBotMemory.self, memory.merging(["updatedAt": NSNull()]) { $1 }), "nothing saved yet")
        var noUpdatedAt = memory
        noUpdatedAt["updatedAt"] = nil
        XCTAssertFalse(decodes(AidenBotMemory.self, noUpdatedAt), "updatedAt is required, even if null")
        XCTAssertFalse(decodes(AidenBotMemory.self, memory.merging(["revision": "not-hex-revision"]) { $1 }))
        XCTAssertFalse(decodes(AidenBotMemory.self, memory.merging(["future": true]) { $1 }))
        XCTAssertFalse(decodes(AidenBotMemory.self, memory.merging(["botId": "bot/1"]) { $1 }))
        var user = try XCTUnwrap(memory["user"] as? [String: Any])
        let entry: [String: Any] = ["id": "0f1e2d3c4b5a6978", "text": "Prefers short answers."]
        user["entries"] = [entry, entry]
        XCTAssertFalse(decodes(AidenBotMemory.self, memory.merging(["user": user]) { $1 }), "duplicate entry ids")
        user["entries"] = [entry.merging(["text": String(repeating: "a", count: 501)]) { $1 }]
        XCTAssertFalse(decodes(AidenBotMemory.self, memory.merging(["user": user]) { $1 }), "entry text bound")
        user["entries"] = [entry.merging(["id": "0F1E2D3C4B5A6978"]) { $1 }]
        XCTAssertFalse(decodes(AidenBotMemory.self, memory.merging(["user": user]) { $1 }), "entry id grammar")
        user["entries"] = [entry]
        user["limitChars"] = 0
        XCTAssertFalse(decodes(AidenBotMemory.self, memory.merging(["user": user]) { $1 }))

        XCTAssertTrue(decodes(AidenBotRoutineProposalRespondResult.self, ["status": "dismissed"]))
        XCTAssertFalse(decodes(AidenBotRoutineProposalRespondResult.self, ["status": "pending"]))
        XCTAssertFalse(
            decodes(AidenBotRoutineProposalRespondResult.self, ["status": "accepted"]),
            "an accepted proposal names its routine")
        XCTAssertFalse(
            decodes(AidenBotRoutineProposalRespondResult.self, ["status": "dismissed", "routineId": "task_1"]))
        XCTAssertFalse(decodes(AidenBotRoutineProposalRespondRequest.self, ["decision": "later"]))

        let suggestions = try XCTUnwrap(raw["botRoutineSuggestions"] as? [String: Any])
        let suggestion = try XCTUnwrap((suggestions["suggestions"] as? [[String: Any]])?.first)
        XCTAssertTrue(decodes(AidenBotRoutineSuggestionList.self, ["suggestions": [[String: Any]]()]))
        XCTAssertFalse(
            decodes(AidenBotRoutineSuggestionList.self, ["suggestions": [suggestion.merging(["enabled": true]) { $1 }]])
        )
        XCTAssertFalse(
            decodes(AidenBotRoutineSuggestionList.self, ["suggestions": [suggestion.merging(["prompt": ""]) { $1 }]]))

        let feed = try XCTUnwrap(raw["botRoutineNotifications"] as? [String: Any])
        let item = try XCTUnwrap((feed["notifications"] as? [[String: Any]])?.first)
        XCTAssertFalse(decodes(AidenBotRoutineNotificationFeed.self, feed.merging(["now": "yesterday"]) { $1 }))
        XCTAssertFalse(
            decodes(AidenBotRoutineNotificationFeed.self, ["notifications": [item, item], "now": feed["now"] as Any]))
        XCTAssertFalse(
            decodes(
                AidenBotRoutineNotificationFeed.self,
                ["notifications": [item.merging(["status": "skipped"]) { $1 }], "now": feed["now"] as Any]))
        XCTAssertFalse(
            decodes(
                AidenBotRoutineNotificationFeed.self,
                [
                    "notifications": [item.merging(["preview": String(repeating: "p", count: 161)]) { $1 }],
                    "now": feed["now"] as Any,
                ]))
    }

    /// Revision 27 hosts never send `openingGreeting`, but an older Mac still
    /// may; the Bot decodes with the key ignored, and a create body from an
    /// older client is accepted and re-sent without it.
    func testRetiredOpeningGreetingIsToleratedAndNeverSent() throws {
        let raw = try sharedFixtureObject()
        let detail = try XCTUnwrap(raw["botDetail"] as? [String: Any])
        XCTAssertNil(detail["openingGreeting"], "the revision-27 fixture no longer carries a greeting")
        let withGreeting = detail.merging(["openingGreeting": "Hi! What should we look at?"]) { $1 }
        let decoded = try AidenRemoteJSONDecoder.decode(
            AidenBotDetail.self,
            from: JSONSerialization.data(withJSONObject: withGreeting)
        )
        XCTAssertEqual(decoded.id, "bot_fixture_01")

        let create = try XCTUnwrap((raw["botCreate"] as? [String: Any])?["request"] as? [String: Any])
        let olderCreate = create.merging(["openingGreeting": "Hello"]) { $1 }
        let request = try AidenRemoteJSONDecoder.decode(
            AidenBotCreateRequest.self,
            from: JSONSerialization.data(withJSONObject: olderCreate)
        )
        let resent = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? [String: Any])
        XCTAssertNil(resent["openingGreeting"])
        XCTAssertEqual(resent["name"] as? String, "Scout")
        XCTAssertFalse(decodes(AidenBotCreateRequest.self, create.merging(["greeting": "Hello"]) { $1 }))
    }

    // MARK: Contract revision 37 (`bot:handoffs`)

    /// The shared fixture's hand-off, as a `bot:handoffs` phone reads it and as
    /// an older phone reads the same moments.
    func testRevision37FixtureDecodesHandoffsAndPauseForHoldersAndOlderPhones() throws {
        let fixture = try decodedSharedFixture()
        XCTAssertGreaterThanOrEqual(fixture.contractRevision, 37)
        let handoffs = try XCTUnwrap(fixture.botHandoffs)
        XCTAssertEqual(handoffs.capability, .botHandoffs)

        let card = try XCTUnwrap(handoffs.session.handoff)
        XCTAssertEqual(card.waitId, "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f")
        XCTAssertEqual(card.kind, .action)
        XCTAssertEqual(card.action, "Enter the 2FA code your bank sent you")
        XCTAssertEqual(card.why, "The bank asks for a code only you can see.")
        XCTAssertEqual(card.open?.url, "https://bank.example.com/verify")

        guard handoffs.events.count == 4,
            case .handoff(let opened?) = handoffs.events[0].kind,
            case .handoff(nil) = handoffs.events[1].kind,
            case .entry(.message(let result)) = handoffs.events[2].kind,
            case .state(let paused) = handoffs.events[3].kind
        else {
            return XCTFail("the holder sees the card open, settle, its result and the pause")
        }
        XCTAssertEqual(opened, card)
        XCTAssertEqual(handoffs.events.map(\.wireType), ["handoff", "handoff", "entry", "state"])
        // The person's answer is their own message, for every device.
        XCTAssertEqual(result.role, .user)
        XCTAssertEqual(result.text, "You did this: Enter the 2FA code your bank sent you\n\nThe code was from 9:01.")
        XCTAssertEqual(paused.state, .paused)
        XCTAssertFalse(paused.interrupted)

        XCTAssertEqual(handoffs.answer.request.outcome, .done)
        XCTAssertEqual(handoffs.answer.request.note, "The code was from 9:01.")
        XCTAssertEqual(handoffs.answer.response.waitId, card.waitId)
        XCTAssertEqual(handoffs.openOnMac.response.waitId, card.waitId)
        XCTAssertTrue(handoffs.openOnMac.response.opened)
        XCTAssertEqual(handoffs.pause.response.state, .paused)
        XCTAssertEqual(handoffs.unpause.response.state, .idle)

        XCTAssertEqual(handoffs.pausedSession.state, .paused)
        XCTAssertNil(handoffs.pausedSession.handoff)
        XCTAssertTrue(handoffs.pausedSummary.paused)
        XCTAssertEqual(handoffs.pausedSummary.sessionState, .paused)
        XCTAssertTrue(handoffs.pausedDetail.paused)
        XCTAssertEqual(handoffs.pausedError.error.code.rawValue, "bot_paused")

        // An older phone: an assistant notice instead of a card, and a paused
        // Bot that reads as unavailable.
        let legacy = handoffs.legacy
        XCTAssertNil(legacy.session.handoff)
        guard case .message(let notice) = try XCTUnwrap(legacy.session.entries.last) else {
            return XCTFail("the legacy session ends on the notice")
        }
        XCTAssertEqual(notice.role, .assistant)
        XCTAssertEqual(notice.text, "Scout needs you on your computer: Enter the 2FA code your bank sent you")
        XCTAssertNil(notice.createdAt)
        XCTAssertEqual(legacy.events.map(\.wireType), ["entry", "snapshot", "entry", "state"])
        // The settled hand-off is a snapshot, which replaces an older phone's
        // transcript, so the line goes; the frames end where a fresh read stands.
        guard case .snapshot(let settled) = legacy.events[1].kind,
            case .entry(let answer) = legacy.events[2].kind
        else {
            return XCTFail("the legacy view settles the hand-off with a snapshot, then the answer")
        }
        XCTAssertFalse(settled.entries.contains { $0.id.hasPrefix("handoff-notice:") })
        XCTAssertEqual(legacy.pausedSession.entries, settled.entries + [answer])
        XCTAssertEqual(legacy.pausedSession.state, .unavailable)
        XCTAssertFalse(legacy.pausedSummary.paused)
        XCTAssertEqual(legacy.pausedSummary.sessionState, .unavailable)
        XCTAssertEqual(legacy.pausedError.error.code.rawValue, "operation_stale")

        // A holder's session survives the cache round trip with its card.
        let roundTripped = try AidenRemoteJSONDecoder.decode(
            AidenBotSession.self, from: JSONEncoder().encode(handoffs.session))
        XCTAssertEqual(roundTripped, handoffs.session)
        // The Bot cache writes dates as ISO 8601 strings, as the Mac sends them.
        let cacheEncoder = JSONEncoder()
        cacheEncoder.dateEncodingStrategy = .iso8601
        let summary = try AidenRemoteJSONDecoder.decode(
            AidenBotSummary.self, from: cacheEncoder.encode(handoffs.pausedSummary))
        XCTAssertTrue(summary.paused)
        XCTAssertEqual(summary.sessionState, .paused)
    }

    /// Hand-offs fail closed like the Mac's own parser.
    func testRevision37HandoffShapesFailClosedLikeTheHostParsers() throws {
        let raw = try XCTUnwrap(try sharedFixtureObject()["botHandoffs"] as? [String: Any])
        let session = try XCTUnwrap(raw["session"] as? [String: Any])
        let card = try XCTUnwrap(session["handoff"] as? [String: Any])
        XCTAssertTrue(decodes(AidenRemoteBotHandoff.self, card))
        XCTAssertTrue(
            decodes(AidenRemoteBotHandoff.self, card.filter { $0.key != "why" && $0.key != "open" }),
            "why and open are optional")
        XCTAssertTrue(decodes(AidenRemoteBotHandoff.self, card.merging(["kind": "sign_in"]) { $1 }))
        // Revision 40: a password-or-code card says it takes no note, and only ever as false.
        let noNote = try XCTUnwrap(raw["noNoteHandoff"] as? [String: Any])
        let decodedNoNote = try AidenRemoteJSONDecoder.decode(
            AidenRemoteBotHandoff.self, from: JSONSerialization.data(withJSONObject: noNote))
        XCTAssertFalse(decodedNoNote.takesNote)
        XCTAssertTrue(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteBotHandoff.self, from: JSONSerialization.data(withJSONObject: card)
            ).takesNote)
        let reencoded = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(decodedNoNote)) as? [String: Any])
        XCTAssertEqual(reencoded["takesNote"] as? Bool, false)
        // Revision 43: a step on the Bot's own screen says so, only as true, on an action without a page.
        let onMac = try XCTUnwrap(raw["onMacHandoff"] as? [String: Any])
        let decodedOnMac = try AidenRemoteJSONDecoder.decode(
            AidenRemoteBotHandoff.self, from: JSONSerialization.data(withJSONObject: onMac))
        XCTAssertTrue(decodedOnMac.onMac)
        XCTAssertNil(decodedOnMac.open)
        XCTAssertFalse(
            try AidenRemoteJSONDecoder.decode(
                AidenRemoteBotHandoff.self, from: JSONSerialization.data(withJSONObject: card)
            ).onMac)
        let reencodedOnMac = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(decodedOnMac)) as? [String: Any])
        XCTAssertEqual(reencodedOnMac["onMac"] as? Bool, true)
        // The Mac stores a page as its WHATWG `href`, which keeps characters
        // such as `[`, `]` and `|` unescaped; the phone shows that card too.
        let jiraPage = "https://jira.example.com/browse?filter[status]=open&q=a|b"
        XCTAssertTrue(
            decodes(AidenRemoteBotHandoff.self, card.merging(["open": ["url": jiraPage]]) { $1 }),
            "a page as the Mac stores it")
        let refused: [(String, [String: Any])] = [
            ("an unknown key", card.merging(["origin": "https://bank.example.com"]) { $1 }),
            ("an unknown kind", card.merging(["kind": "approve"]) { $1 }),
            ("takesNote as true", card.merging(["takesNote": true]) { $1 }),
            ("takesNote as text", card.merging(["takesNote": "false"]) { $1 }),
            ("takesNote as null", card.merging(["takesNote": NSNull()]) { $1 }),
            ("onMac as false", onMac.merging(["onMac": false]) { $1 }),
            ("onMac on a sign-in", onMac.merging(["kind": "sign_in"]) { $1 }),
            ("onMac with a page", onMac.merging(["open": ["url": "https://shop.example.com"]]) { $1 }),
            ("a blank action", card.merging(["action": "   "]) { $1 }),
            ("a long action", card.merging(["action": String(repeating: "a", count: 161)]) { $1 }),
            ("a long why", card.merging(["why": String(repeating: "a", count: 401)]) { $1 }),
            ("a wait id outside the grammar", card.merging(["waitId": "wait/1"]) { $1 }),
            ("an http page", card.merging(["open": ["url": "http://bank.example.com/verify"]]) { $1 }),
            ("a page with a user name", card.merging(["open": ["url": "https://me@bank.example.com/verify"]]) { $1 }),
            ("a page with spaces around it", card.merging(["open": ["url": " https://bank.example.com"]]) { $1 }),
            (
                "an open with another key",
                card.merging(["open": ["url": "https://bank.example.com", "target": "browser"]]) { $1 }
            ),
        ]
        for (reason, object) in refused {
            XCTAssertFalse(decodes(AidenRemoteBotHandoff.self, object), reason)
        }

        // The answer: a note is non-blank and at most 4,000 characters.
        XCTAssertNoThrow(try AidenBotHandoffAnswerRequest(outcome: .skipped))
        XCTAssertNoThrow(try AidenBotHandoffAnswerRequest(outcome: .done, note: String(repeating: "n", count: 4_000)))
        XCTAssertThrowsError(try AidenBotHandoffAnswerRequest(outcome: .done, note: " \n "))
        XCTAssertThrowsError(
            try AidenBotHandoffAnswerRequest(outcome: .done, note: String(repeating: "n", count: 4_001)))
        let skip = try XCTUnwrap(
            JSONSerialization.jsonObject(
                with: JSONEncoder().encode(try AidenBotHandoffAnswerRequest(outcome: .skipped))) as? [String: Any])
        XCTAssertEqual(skip as NSDictionary, ["outcome": "skipped"] as NSDictionary, "no note key without a note")

        // A `handoff` frame always carries its key, and nothing else.
        let frame = try XCTUnwrap((raw["events"] as? [[String: Any]])?.first)
        XCTAssertTrue(decodes(AidenBotSessionEvent.self, frame))
        XCTAssertFalse(decodes(AidenBotSessionEvent.self, frame.merging(["payload": [String: Any]()]) { $1 }))
        XCTAssertFalse(
            decodes(
                AidenBotSessionEvent.self,
                frame.merging(["payload": ["handoff": NSNull(), "approval": NSNull()]]) { $1 }))

        // A `paused` flag and a `paused` state always travel together.
        let summary = try XCTUnwrap(raw["pausedSummary"] as? [String: Any])
        XCTAssertFalse(
            decodes(AidenBotSummary.self, summary.filter { $0.key != "paused" }), "a paused state without the flag")
        XCTAssertFalse(
            decodes(AidenBotSummary.self, summary.merging(["sessionState": "idle"]) { $1 }),
            "the flag without the state")
        let detail = try XCTUnwrap(raw["pausedDetail"] as? [String: Any])
        XCTAssertTrue(decodes(AidenBotDetail.self, detail.merging(["sessionState": "idle", "paused": false]) { $1 }))
        XCTAssertFalse(decodes(AidenBotDetail.self, detail.merging(["paused": false]) { $1 }))
    }

    /// Revision 37: `bot:handoffs` is negotiable, and the phone offers the
    /// hand-off UI only when the Mac lists it and this device holds it. There
    /// is no feature token.
    func testBotHandoffsNeedTheMacsOfferAndThisDevicesGrant() throws {
        let response = try AidenRemoteJSONDecoder.decode(
            AidenRemoteDeviceCapabilitiesUpdateResponse.self,
            from: Data(#"{"capabilities":["server:read","bot:read","bot:write","bot:handoffs"]}"#.utf8)
        )
        XCTAssertTrue(response.capabilities.contains(.botHandoffs))

        let server = try XCTUnwrap(try sharedFixtureObject()["server"] as? [String: Any])
        let granted = try XCTUnwrap(server["capabilities"] as? [String])
        let supported = try XCTUnwrap(server["serverCapabilities"] as? [String]).filter { $0 != "bot:handoffs" }
        func decoded(offered: Bool, grant: Bool) throws -> AidenServer {
            var object = server
            object["serverCapabilities"] = offered ? supported + ["bot:handoffs"] : supported
            object["capabilities"] =
                grant
                ? granted.filter { $0 != "bot:handoffs" } + ["bot:handoffs"] : granted.filter { $0 != "bot:handoffs" }
            return try AidenRemoteJSONDecoder.decode(
                AidenServer.self, from: JSONSerialization.data(withJSONObject: object))
        }
        XCTAssertFalse(try decoded(offered: false, grant: false).offersBotHandoffs, "an older Mac does not offer it")
        let offered = try decoded(offered: true, grant: false)
        XCTAssertTrue(offered.offersBotHandoffs, "the phone may ask for it")
        XCTAssertFalse(offered.supportsBotHandoffs, "but has not been granted it yet")
        XCTAssertTrue(try decoded(offered: true, grant: true).supportsBotHandoffs)
    }

    /// Revision 45 (`bot:images`): a shared image decodes as the Mac sends it
    /// to holders, every other device reads the same entry as an assistant
    /// line, and the bytes never ride the session.
    func testRevision41SharedImagesDecodeLikeTheHostParser() throws {
        let raw = try XCTUnwrap(try sharedFixtureObject()["botImages"] as? [String: Any])
        XCTAssertEqual(raw["capability"] as? String, AidenRemoteCapability.botImages.rawValue)
        XCTAssertTrue(AidenRemoteCapability.phoneNegotiable.contains(.botImages))
        let entry = try XCTUnwrap(raw["entry"] as? [String: Any])
        let decoded = try AidenRemoteJSONDecoder.decode(
            AidenBotSessionEntry.self, from: JSONSerialization.data(withJSONObject: entry))
        guard case .sharedImage(let image) = decoded else { return XCTFail("expected a shared image") }
        XCTAssertEqual(image.id, entry["id"] as? String)
        XCTAssertEqual(image.name, entry["name"] as? String)
        XCTAssertEqual(image.mimeType, entry["mimeType"] as? String)
        XCTAssertEqual(image.size, entry["size"] as? Int)
        XCTAssertEqual(image.attachment.kind, .image)
        let legacy = try XCTUnwrap(raw["legacyEntry"] as? [String: Any])
        let line = try AidenRemoteJSONDecoder.decode(
            AidenBotSessionEntry.self, from: JSONSerialization.data(withJSONObject: legacy))
        guard case .message(let message) = line else { return XCTFail("expected the line other devices read") }
        XCTAssertEqual(message.role, .assistant)
        XCTAssertEqual(message.id, image.id)
        // The phone's cache writes the entry back in the shape the Mac sent.
        let reencoded = try XCTUnwrap(
            JSONSerialization.jsonObject(with: JSONEncoder().encode(decoded)) as? [String: Any])
        XCTAssertEqual(NSDictionary(dictionary: reencoded), NSDictionary(dictionary: entry))
        let refused: [(String, [String: Any])] = [
            ("inline bytes", entry.merging(["data": "iVBORw0KGgo="]) { $1 }),
            ("a GIF", entry.merging(["mimeType": "image/gif"]) { $1 }),
            ("an empty image", entry.merging(["size": 0]) { $1 }),
            ("an image over the limit", entry.merging(["size": 8 * 1_048_576 + 1]) { $1 }),
            ("a blank name", entry.merging(["name": ""]) { $1 }),
            ("a long name", entry.merging(["name": String(repeating: "a", count: 256)]) { $1 }),
        ]
        for (label, sample) in refused {
            XCTAssertFalse(decodes(AidenBotSessionEntry.self, sample), label)
        }
    }
}
