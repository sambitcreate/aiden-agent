import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFile, readdir } from "node:fs/promises";
import test from "node:test";
import { fileURLToPath, URL } from "node:url";

const iosRoot = fileURLToPath(new URL("../ios/", import.meta.url));
const projectPath = fileURLToPath(
  new URL("../ios/AidenOnTheGo.xcodeproj/project.pbxproj", import.meta.url),
);
const infoPlistPath = fileURLToPath(
  new URL("../ios/AidenOnTheGo/Resources/Info.plist", import.meta.url),
);
const packageResolvedPath = fileURLToPath(
  new URL(
    "../ios/AidenOnTheGo.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved",
    import.meta.url,
  ),
);
const noticeDirectory = fileURLToPath(
  new URL("../ios/AidenOnTheGo/Resources/ThirdPartyNotices/", import.meta.url),
);
const iosLicensePath = fileURLToPath(new URL("../ios/LICENSE", import.meta.url));
const iconComposerPath = fileURLToPath(
  new URL("../ios/AidenOnTheGo/Resources/AppIcon.icon/", import.meta.url),
);
const assetCatalogIconPath = fileURLToPath(
  new URL("../ios/AidenOnTheGo/Resources/Assets.xcassets/AppIcon.appiconset/", import.meta.url),
);
const sidebarLogoPath = fileURLToPath(
  new URL(
    "../ios/AidenOnTheGo/Resources/Assets.xcassets/AidenSidebarLogo.imageset/",
    import.meta.url,
  ),
);
const desktopProviderLogoDirectory = fileURLToPath(
  new URL("../renderer/assets/provider-logos/", import.meta.url),
);
const iosAssetCatalogDirectory = fileURLToPath(
  new URL("../ios/AidenOnTheGo/Resources/Assets.xcassets/", import.meta.url),
);

const appSourcePaths = [
  "AidenOnTheGo/AidenOnTheGoApp.swift",
  "AidenOnTheGo/AppIntents/AidenAppIntents.swift",
  "AidenOnTheGo/AppIntents/AidenHomeActionIntent.swift",
  "AidenOnTheGo/AppIntents/AidenQuickActions.swift",
  "AidenOnTheGo/Auth/KeychainStore.swift",
  "AidenOnTheGo/Config/AidenAppearance.swift",
  "AidenOnTheGo/Config/AidenChromeGlass.swift",
  "AidenOnTheGo/Config/AidenDesignTokens.swift",
  "AidenOnTheGo/Config/AidenMotion.swift",
  "AidenOnTheGo/Config/AidenRowTime.swift",
  "AidenOnTheGo/Config/AidenSettingsKit.swift",
  "AidenOnTheGo/Config/AidenSettingsKitControls.swift",
  "AidenOnTheGo/Config/AidenVoiceInput.swift",
  "AidenOnTheGo/Config/AppConfig.swift",
  "AidenOnTheGo/ContentView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotAdvancedView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotEditView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotLookView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotAllowedView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotMessagingMachines.swift",
  "AidenOnTheGo/Features/Bots/AidenBotChatActivityMachine.swift",
  "AidenOnTheGo/Features/Bots/AidenBotAdvancedMachine.swift",
  "AidenOnTheGo/Features/Bots/AidenBotAllowedMachine.swift",
  "AidenOnTheGo/Features/Bots/AidenBotCharacter.swift",
  "AidenOnTheGo/Features/Bots/AidenBotCreateView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotCreateFlow.swift",
  "AidenOnTheGo/Features/Bots/AidenBotCreateCatalogMachine.swift",
  "AidenOnTheGo/Features/Bots/AidenBotDisableTool.swift",
  "AidenOnTheGo/Features/Bots/AidenBotGeneratedAvatarLifecycle.swift",
  "AidenOnTheGo/Features/Bots/AidenBotHandoffCard.swift",
  "AidenOnTheGo/Features/Bots/AidenBotImagePlaygroundView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotMemoryView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotOpenWorkEditorView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotOpenWorkModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotOpenWorkView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotPeersModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotPeersView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotPresetsView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotProfileView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotProfileMachines.swift",
  "AidenOnTheGo/Features/Bots/AidenBotResumeModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutineModelsModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutineModelsView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutineModelDirectoryView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotSuggestionCards.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutinesView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutinesModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutinesMachine.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutineEditorView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutineRunWords.swift",
  "AidenOnTheGo/Features/Bots/AidenBotControlParts.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutineSaveMachine.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutineEditorModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotRoutineDraft.swift",
  "AidenOnTheGo/Features/Bots/AidenBotSemanticAvatarView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotSessionChatView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotChatViewMachines.swift",
  "AidenOnTheGo/Features/Bots/AidenBotSessionModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotAttachmentBatchMachine.swift",
  "AidenOnTheGo/Features/Bots/AidenBotFeedMachine.swift",
  "AidenOnTheGo/Features/Bots/AidenBotOutboxMachines.swift",
  "AidenOnTheGo/Features/Bots/AidenBotAnswerMachines.swift",
  "AidenOnTheGo/Features/Bots/AidenBotSettingsDraft.swift",
  "AidenOnTheGo/Features/Bots/AidenBotSprite.swift",
  "AidenOnTheGo/Features/Bots/AidenBotSpriteView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotWatchEditorView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotWatchModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotWatchesView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotsHomeView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotsHomeMachines.swift",
  "AidenOnTheGo/Features/Bots/AidenDurablePendingMutation.swift",
  "AidenOnTheGo/Features/Chat/AidenAttachmentCamera.swift",
  "AidenOnTheGo/Features/Chat/AidenAttachmentPicker.swift",
  "AidenOnTheGo/Features/Chat/AidenQuickPhotoStrip.swift",
  "AidenOnTheGo/Features/Chat/AidenChatFork.swift",
  "AidenOnTheGo/Features/Chat/AidenChatScrollObserver.swift",
  "AidenOnTheGo/Features/Chat/AidenStreamingRevealGate.swift",
  "AidenOnTheGo/Features/Chat/AidenChatScrollPolicy.swift",
  "AidenOnTheGo/Features/Chat/AidenImageGenerationPlaceholder.swift",
  "AidenOnTheGo/Features/Chat/AidenTranscriptPolish.swift",
  "AidenOnTheGo/Features/Chat/AidenChatPolicies.swift",
  "AidenOnTheGo/Features/Chat/AidenReadAloud.swift",
  "AidenOnTheGo/Features/Chat/AidenChatImages.swift",
  "AidenOnTheGo/Features/Chat/AidenChatMarkdown.swift",
  "AidenOnTheGo/Features/Chat/AidenSVGPreview.swift",
  "AidenOnTheGo/Features/Chat/AidenLiveResponseView.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel.swift",
  "AidenOnTheGo/Features/Chat/AidenChatLaunchSend.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+Fork.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+Visuals.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+Recordings.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+ComposerPower.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+ForeignRuns.swift",
  "AidenOnTheGo/Features/Chat/AidenForeignRunObserver.swift",
  "AidenOnTheGo/Features/Chat/AidenPendingSendCoordinator.swift",
  "AidenOnTheGo/Features/Chat/AidenChatMutationSubMachines.swift",
  "AidenOnTheGo/Features/Chat/AidenChatCards.swift",
  "AidenOnTheGo/Features/Chat/AidenTypedApprovalCard.swift",
  "AidenOnTheGo/Features/Chat/AidenChronologicalTranscript.swift",
  "AidenOnTheGo/Features/Chat/AidenChatComposer.swift",
  "AidenOnTheGo/Features/Chat/AidenChatRows.swift",
  "AidenOnTheGo/Features/Chat/AidenActivityFeed.swift",
  "AidenOnTheGo/Features/Chat/AidenAgentSlider.swift",
  "AidenOnTheGo/Features/Chat/AidenAgentSliderDrag.swift",
  "AidenOnTheGo/Features/Chat/AidenAgentSliderSettingsModel.swift",
  "AidenOnTheGo/Features/Chat/AidenAgentSliderSettingsView.swift",
  "AidenOnTheGo/Features/Chat/AidenAgentSliderSheet.swift",
  "AidenOnTheGo/Features/Chat/AidenAgentSliderTrack.swift",
  "AidenOnTheGo/Features/Chat/AidenModelPickerSheet.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+AgentSlider.swift",
  "AidenOnTheGo/Features/Chat/AidenWorkspaceChatsModel.swift",
  "AidenOnTheGo/Features/Chat/AidenChatsView.swift",
  "AidenOnTheGo/Features/Chat/AidenChatDetailView.swift",
  "AidenOnTheGo/Features/Chat/AidenChatDetailMachines.swift",
  "AidenOnTheGo/Features/Chat/AidenChatCardMachines.swift",
  "AidenOnTheGo/Features/Chat/AidenAttachmentPickerMachines.swift",
  "AidenOnTheGo/Features/Chat/ComposerVoiceInputController.swift",
  "AidenOnTheGo/Features/Conversation/AidenChatDock.swift",
  "AidenOnTheGo/Features/Conversation/AidenChatTitleBar.swift",
  "AidenOnTheGo/Features/Conversation/AidenComposerSession.swift",
  "AidenOnTheGo/Features/Conversation/AidenComposerSurface.swift",
  "AidenOnTheGo/Features/Conversation/AidenDecisionDock.swift",
  "AidenOnTheGo/Features/Conversation/AidenTranscriptScaffold.swift",
  "AidenOnTheGo/Features/Shell/AidenMachinesView.swift",
  "AidenOnTheGo/Features/Shell/AidenMachineChrome.swift",
  "AidenOnTheGo/Features/Shell/AidenMachineDetailView.swift",
  "AidenOnTheGo/Features/Shell/AidenMachineForgetMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenNewWorkMachinePicker.swift",
  "AidenOnTheGo/Features/Shell/AidenNewWorkChatFlow.swift",
  "AidenOnTheGo/Features/Bots/AidenBotCreateOperations+Machine.swift",
  "AidenOnTheGo/Features/Workspace/AidenRelativeTimestamp.swift",
  "AidenOnTheGo/Features/Workspace/AidenNewAgentPopover.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceArchiveStore.swift",
  "AidenOnTheGo/Features/Workspace/AidenNotificationSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenHomeModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenUsageView.swift",
  "AidenOnTheGo/Features/Workspace/AidenAppSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenApprovalSettingsModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenApprovalModeMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenApprovalRulesMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenApprovalSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenMacTranscriptionSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenSpeechModelsMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenSpeechModelsModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenFolderBrowserView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceDetailView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceDirectoryView.swift",
  "AidenOnTheGo/Features/Remote/AidenBotChatToolsView.swift",
  "AidenOnTheGo/Features/Remote/AidenBotChatToolsMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenBotChatToolsModel.swift",
  "AidenOnTheGo/Features/Remote/AidenBotFileDocumentMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenBotConversationFilesModel.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoHosts.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoBotUX.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoBotWork.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoFoundationRoutes.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoAgentSlider.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenPreviewFixtureView.swift",
  "AidenOnTheGo/Features/Remote/Hosts/AidenHostConnectScheduler.swift",
  "AidenOnTheGo/Features/Shell/AidenAppNavigation.swift",
  "AidenOnTheGo/Features/Shell/AidenChatLaunchMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenChatRouteMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenChatRouteModel.swift",
  "AidenOnTheGo/Features/Shell/AidenAppShellView.swift",
  "AidenOnTheGo/Features/Shell/AidenBotsTabView.swift",
  "AidenOnTheGo/Features/Shell/AidenBotRouteMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenSearchResultsView.swift",
  "AidenOnTheGo/Features/Shell/AidenDrawerView.swift",
  "AidenOnTheGo/Features/Shell/AidenDrawerMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenShellDrawer.swift",
  "AidenOnTheGo/Features/Shell/AidenSheetHandoff.swift",
  "AidenOnTheGo/Features/Shell/AidenDock.swift",
  "AidenOnTheGo/Features/Shell/AidenWorkspacesTabView.swift",
  "AidenOnTheGo/Features/Remote/Hosts/AidenHostConnection.swift",
  "AidenOnTheGo/Features/Remote/Hosts/AidenHostConnectionLifecycle.swift",
  "AidenOnTheGo/Features/Remote/Hosts/AidenHostRegistry.swift",
  "AidenOnTheGo/Features/Remote/AidenInboxViews.swift",
  "AidenOnTheGo/Features/Remote/AidenMarkdownContentCache.swift",
  "AidenOnTheGo/Features/Remote/AidenPairingAttempt.swift",
  "AidenOnTheGo/Features/Remote/AidenPairingCameraView.swift",
  "AidenOnTheGo/Features/Remote/AidenPairingScan.swift",
  "AidenOnTheGo/Features/Remote/AidenScanScreen.swift",
  "AidenOnTheGo/Features/Remote/AidenPairingView.swift",
  "AidenOnTheGo/Features/Remote/AidenProvidersView.swift",
  "AidenOnTheGo/Features/Remote/AidenProviderCreationMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenProviderCreationForm.swift",
  "AidenOnTheGo/Features/Shell/AidenUnifiedInboxStore.swift",
  "AidenOnTheGo/Features/Shell/AidenAmbientActivity.swift",
  "AidenOnTheGo/Features/Shell/AidenHomeView.swift",
  "AidenOnTheGo/Features/Shell/AidenAllChatsView.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatComposerModel.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatPlaceSheet.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatPlacePills.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatPlace.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatFocusMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatFiles.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatAgent.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatComposer.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatDraftMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatSendMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenNewChatAimMachine.swift",
  "AidenOnTheGo/Features/Shell/AidenInboxTabView.swift",
  "AidenOnTheGo/Features/Shell/AidenRunningAccessory.swift",
  "AidenOnTheGo/Features/Remote/AidenRemoteCoordinator.swift",
  "AidenOnTheGo/Features/Remote/AidenSceneRefreshGate.swift",
  "AidenOnTheGo/Features/Remote/AidenScheduledRunNotifier.swift",
  "AidenOnTheGo/Features/Remote/AidenScheduledTasksView.swift",
  "AidenOnTheGo/Features/Remote/AidenScheduledListMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenScheduledSwitchMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenScheduledInventoryMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenScheduledPreviewMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenScheduledChatStartMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenSpendingNotice.swift",
  "AidenOnTheGo/Features/Remote/AidenBackgroundJobs.swift",
  "AidenOnTheGo/Features/Remote/AidenNewWorktree.swift",
  "AidenOnTheGo/Features/Remote/AidenVisualDocument.swift",
  "AidenOnTheGo/Features/Remote/AidenVisualViewer.swift",
  "AidenOnTheGo/Features/Remote/AidenVisualPageMachine.swift",
  "AidenOnTheGo/Features/Remote/AidenSandboxedHTMLView.swift",
  "AidenOnTheGo/Features/Remote/AidenHTMLPreviewTheme.swift",
  "AidenOnTheGo/Features/Remote/AidenWorkspaceEnvironmentView.swift",
  "AidenOnTheGo/Features/Remote/AidenAlertActionResponder.swift",
  "AidenOnTheGo/Features/Remote/AidenBackgroundGrace.swift",
  "AidenOnTheGo/Features/Remote/AidenNotificationPreferences.swift",
  "AidenOnTheGo/Features/Shared/ActivityMarks/AidenActivityMarkEvaluator.swift",
  "AidenOnTheGo/Features/Shared/ActivityMarks/AidenActivityMarkMapping.swift",
  "AidenOnTheGo/Features/Shared/ActivityMarks/AidenActivityMarkSpec.swift",
  "AidenOnTheGo/Features/Shared/ActivityMarks/AidenActivityMarkView.swift",
  "AidenOnTheGo/Features/Shared/AidenProviderIcon.swift",
  "AidenOnTheGo/Features/Simulators/AidenSimulatorViewer.swift",
  "AidenOnTheGo/Features/Simulators/AidenSimulatorViewerModel.swift",
  "AidenOnTheGo/LiveActivities/AgentRunActivityAttributes.swift",
  "AidenOnTheGo/LiveActivities/AidenDeepLink.swift",
  "AidenOnTheGo/LiveActivities/AidenLatestValueThrottle.swift",
  "AidenOnTheGo/LiveActivities/AidenRemoteLiveActivityManager.swift",
  "AidenOnTheGo/LiveActivities/AidenApprovalIntents.swift",
  "AidenOnTheGo/LiveActivities/AidenRunsSummaryActivityAttributes.swift",
  "AidenOnTheGo/Models/AidenBot.swift",
  "AidenOnTheGo/Models/AidenBotAllowed.swift",
  "AidenOnTheGo/Models/AidenBotMemory.swift",
  "AidenOnTheGo/Models/AidenBotOpenWork.swift",
  "AidenOnTheGo/Models/AidenBotOpenWorkAPI.swift",
  "AidenOnTheGo/Models/AidenBotPeers.swift",
  "AidenOnTheGo/Models/AidenBotRoutine.swift",
  "AidenOnTheGo/Models/AidenBotRoutineModels.swift",
  "AidenOnTheGo/Models/AidenBotSession.swift",
  "AidenOnTheGo/Models/AidenBotUX.swift",
  "AidenOnTheGo/Models/AidenBotWatch.swift",
  "AidenOnTheGo/Models/AidenChat.swift",
  "AidenOnTheGo/Models/AidenChatProgress.swift",
  "AidenOnTheGo/Models/AidenHostObjectID.swift",
  "AidenOnTheGo/Models/AidenInbox.swift",
  "AidenOnTheGo/Models/AidenInstallation.swift",
  "AidenOnTheGo/Models/AidenMachinePreferences.swift",
  "AidenOnTheGo/Models/AidenInboxPollPolicy.swift",
  "AidenOnTheGo/Models/AidenUnifiedInbox.swift",
  "AidenOnTheGo/Models/AidenAuroraState.swift",
  "AidenOnTheGo/Models/AidenHomeDigest.swift",
  "AidenOnTheGo/Models/AidenHomeStatusLine.swift",
  "AidenOnTheGo/Models/AidenHomeSections.swift",
  "AidenOnTheGo/Models/AidenAllChats.swift",
  "AidenOnTheGo/Models/AidenCatchUpQueue.swift",
  "AidenOnTheGo/Models/AidenSearchModel.swift",
  "AidenOnTheGo/Models/AidenStateMachineSupport.swift",
  "AidenOnTheGo/Models/AidenChatsList.swift",
  "AidenOnTheGo/Models/AidenDrawerModel.swift",
  "AidenOnTheGo/Models/AidenScheduledTask.swift",
  "AidenOnTheGo/Models/AidenWorkspaceEnvironment.swift",
  "AidenOnTheGo/Networking/AidenMJPEGMultipartParser.swift",
  "AidenOnTheGo/Networking/AidenNetworkPath.swift",
  "AidenOnTheGo/Networking/AidenRemoteClient.swift",
  "AidenOnTheGo/Networking/AidenRemoteContract.swift",
  "AidenOnTheGo/Networking/AidenRemoteFailureClassification.swift",
  "AidenOnTheGo/Networking/AidenSSEParser.swift",
  "AidenOnTheGo/Networking/AidenServerTrust.swift",
  "AidenOnTheGo/Networking/AidenSimulatorContract.swift",
  "AidenOnTheGo/Networking/AidenSimulatorStream.swift",
  "AidenOnTheGo/Persistence/AidenBotCache.swift",
  "AidenOnTheGo/Persistence/AidenBotOpenWorkDraftStore.swift",
  "AidenOnTheGo/Persistence/AidenBotPeerControlStore.swift",
  "AidenOnTheGo/Persistence/AidenBotRoutineControlStore.swift",
  "AidenOnTheGo/Persistence/AidenBotWatchDraftStore.swift",
  "AidenOnTheGo/Persistence/AidenChatCache.swift",
  "AidenOnTheGo/Persistence/AidenChatDraftStore.swift",
  "AidenOnTheGo/Persistence/AidenModelPreferenceStore.swift",
  "AidenOnTheGo/Persistence/AidenReadSnapshotCache.swift",
  "AidenOnTheGo/Features/Bots/AidenBotChatCards.swift",
  "AidenOnTheGo/Features/Bots/AidenBotDeleteQueue.swift",
  "AidenOnTheGo/Features/Bots/AidenBotHatchModel.swift",
  "AidenOnTheGo/Features/Bots/AidenBotHatchView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotIntroHeader.swift",
  "AidenOnTheGo/Features/Bots/AidenBotMemoryPageView.swift",
  "AidenOnTheGo/Features/Bots/AidenBotProfileGlance.swift",
  "AidenOnTheGo/Features/Bots/AidenBotProfileSections.swift",
  "AidenOnTheGo/Features/Bots/AidenBotTile.swift",
  "AidenOnTheGo/Features/Chat/AidenRunViews.swift",
  "AidenOnTheGo/Features/Chat/ComposerVoiceLevelMetering.swift",
  "AidenOnTheGo/Features/LiveVoice/AidenLiveVoiceAudioEngine.swift",
  "AidenOnTheGo/Features/LiveVoice/AidenLiveVoiceBars.swift",
  "AidenOnTheGo/Features/LiveVoice/AidenLiveVoiceCallModel.swift",
  "AidenOnTheGo/Features/LiveVoice/AidenLiveVoiceCallView.swift",
  "AidenOnTheGo/Features/LiveVoice/AidenLiveVoiceEntry.swift",
  "AidenOnTheGo/Features/LiveVoice/AidenLiveVoiceReplyLevels.swift",
  "AidenOnTheGo/Features/Remote/AidenScheduledTasksListView.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenComponentGalleryView.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoBotProfileRoutes.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoFleet.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoInboxPrompts.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoLiveVoice.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoPairingCamera.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoRevision71.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoWorkspaceFiles.swift",
  "AidenOnTheGo/Features/Remote/Demo/AidenDemoWorkspaceRun.swift",
  "AidenOnTheGo/Features/Shared/AidenAudioLevelMeter.swift",
  "AidenOnTheGo/Features/Shared/AidenBotLookPicker.swift",
  "AidenOnTheGo/Features/Shared/AidenBotProfileHeader.swift",
  "AidenOnTheGo/Features/Shared/AidenComposerPrimaryAction.swift",
  "AidenOnTheGo/Features/Shared/AidenConfirmCard.swift",
  "AidenOnTheGo/Features/Shared/AidenConfirmCover.swift",
  "AidenOnTheGo/Features/Shared/AidenGitDiffText.swift",
  "AidenOnTheGo/Features/Shared/AidenGitReviewScreen.swift",
  "AidenOnTheGo/Features/Shared/AidenPageOutcome.swift",
  "AidenOnTheGo/Features/Shared/AidenInlineActionRow.swift",
  "AidenOnTheGo/Features/Shared/AidenKitButtons.swift",
  "AidenOnTheGo/Features/Shared/AidenMachineEditSheet.swift",
  "AidenOnTheGo/Features/Shared/AidenMachinePixelArt.swift",
  "AidenOnTheGo/Features/Shared/AidenRadioListRow.swift",
  "AidenOnTheGo/Features/Shared/AidenRunChangesCard.swift",
  "AidenOnTheGo/Features/Shared/AidenScheduledTaskRow.swift",
  "AidenOnTheGo/Features/Shared/AidenSearchScope.swift",
  "AidenOnTheGo/Features/Shared/AidenTextRow.swift",
  "AidenOnTheGo/Features/Shared/AidenSteadyRows.swift",
  "AidenOnTheGo/Features/Shared/AidenPageHeader.swift",
  "AidenOnTheGo/Features/Shared/AidenDecisionCard.swift",
  "AidenOnTheGo/Features/Shared/AidenHorizontalPan.swift",
  "AidenOnTheGo/Features/Shared/AidenSkeletonRow.swift",
  "AidenOnTheGo/Features/Shared/AidenSuggestionCard.swift",
  "AidenOnTheGo/Features/Shell/AidenDockRecents.swift",
  "AidenOnTheGo/Features/Shell/AidenDockRecentsPopover.swift",
  "AidenOnTheGo/Features/Shell/AidenInboxPromptCard.swift",
  "AidenOnTheGo/Features/Shell/AidenKeepAwakeModel.swift",
  "AidenOnTheGo/Features/Shell/AidenPendingPromptLoader.swift",
  "AidenOnTheGo/Features/Shell/AidenRunOnSheet.swift",
  "AidenOnTheGo/Features/Shell/AidenRunOnChoice.swift",
  "AidenOnTheGo/Features/Shell/AidenSearchPage.swift",
  "AidenOnTheGo/Features/Shell/AidenTabDeck.swift",
  "AidenOnTheGo/Features/Shell/AidenTabSwitchProbe.swift",
  "AidenOnTheGo/Features/Workspace/AidenAppearancePage.swift",
  "AidenOnTheGo/Features/Workspace/AidenGitCommitScope.swift",
  "AidenOnTheGo/Features/Workspace/AidenMemorySettingsModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenComputerReading.swift",
  "AidenOnTheGo/Features/Workspace/AidenMemorySwitchMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenNewChatSheet.swift",
  "AidenOnTheGo/Features/Workspace/AidenSettingsRows.swift",
  "AidenOnTheGo/Features/Workspace/AidenSettingsSummary.swift",
  "AidenOnTheGo/Features/Workspace/AidenUsageByBot.swift",
  "AidenOnTheGo/Features/Workspace/AidenUsageByBotSection.swift",
  "AidenOnTheGo/Features/Workspace/AidenUsageMonth.swift",
  "AidenOnTheGo/Features/Workspace/AidenUsageOverview.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceChatRowStates.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceArtifactsModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceArtifactsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceGitView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceFilesView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceCompareSheet.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceBranchesSheet.swift",
  "AidenOnTheGo/Features/Workspace/AidenAddWorkspaceSheet.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspacePromptMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenFolderPageMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenFolderBrowserModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceGitModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenGitReviewMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenGitPushMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenGitMutationMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceTreeMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceFilesModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceDocumentMachine.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspacesListModel.swift",
  "AidenOnTheGo/Models/AidenInboxSegment.swift",
  "AidenOnTheGo/Models/AidenPendingPrompt.swift",
  "AidenOnTheGo/Models/AidenRunSummary.swift",
  "AidenOnTheGo/Networking/AidenLiveVoiceContract.swift",
];

// `AidenChatFeature.swift` was split into the files below. The source checks that
// used to read that one file read all of them, in the order the code used to appear.
const chatFeatureSourcePaths = [
  "AidenOnTheGo/Features/Chat/AidenChatPolicies.swift",
  "AidenOnTheGo/Features/Chat/AidenWorkspaceChatsModel.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+Fork.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+Visuals.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+Recordings.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+ComposerPower.swift",
  "AidenOnTheGo/Features/Chat/AidenChatsView.swift",
  "AidenOnTheGo/Features/Chat/AidenChatDetailView.swift",
  "AidenOnTheGo/Features/Chat/AidenChatDetailMachines.swift",
  "AidenOnTheGo/Features/Chat/AidenChatCardMachines.swift",
  "AidenOnTheGo/Features/Chat/AidenAttachmentPickerMachines.swift",
  "AidenOnTheGo/Features/Chat/AidenChatRows.swift",
  "AidenOnTheGo/Features/Chat/AidenActivityFeed.swift",
  "AidenOnTheGo/Features/Chat/AidenChatImages.swift",
  "AidenOnTheGo/Features/Chat/AidenChatMarkdown.swift",
  "AidenOnTheGo/Features/Chat/AidenLiveResponseView.swift",
  "AidenOnTheGo/Features/Chat/AidenChatCards.swift",
  "AidenOnTheGo/Features/Chat/AidenChronologicalTranscript.swift",
  "AidenOnTheGo/Features/Chat/AidenChatComposer.swift",
  "AidenOnTheGo/Features/Chat/AidenModelPickerSheet.swift",
  "AidenOnTheGo/Features/Conversation/AidenChatDock.swift",
  "AidenOnTheGo/Features/Conversation/AidenChatTitleBar.swift",
  "AidenOnTheGo/Features/Conversation/AidenComposerSession.swift",
  "AidenOnTheGo/Features/Conversation/AidenComposerSurface.swift",
  "AidenOnTheGo/Features/Conversation/AidenDecisionDock.swift",
  "AidenOnTheGo/Features/Conversation/AidenTranscriptScaffold.swift",
  "AidenOnTheGo/Features/Chat/AidenReadAloud.swift",
  "AidenOnTheGo/Features/Chat/AidenChatViewModel+ForeignRuns.swift",
  "AidenOnTheGo/Features/Chat/AidenForeignRunObserver.swift",
  "AidenOnTheGo/Features/Chat/AidenPendingSendCoordinator.swift",
  "AidenOnTheGo/Features/Chat/AidenChatMutationSubMachines.swift",
];

async function readChatFeatureSources() {
  const sources = await Promise.all(
    chatFeatureSourcePaths.map((path) => readFile(`${iosRoot}${path}`, "utf8")),
  );
  return sources.join("\n");
}

// The app shell: the tab shell and the workspace screens it pushes. The source
// checks below read them as one.
const workspaceShellSourcePaths = [
  "AidenOnTheGo/Features/Shell/AidenAppShellView.swift",
  "AidenOnTheGo/Features/Shell/AidenAppNavigation.swift",
  "AidenOnTheGo/Features/Shell/AidenInboxTabView.swift",
  "AidenOnTheGo/Features/Shell/AidenWorkspacesTabView.swift",
  "AidenOnTheGo/Features/Shell/AidenBotsTabView.swift",
  "AidenOnTheGo/Features/Shell/AidenSearchResultsView.swift",
  "AidenOnTheGo/Features/Shell/AidenNewWorkChatFlow.swift",
  "AidenOnTheGo/Features/Shell/AidenUnifiedInboxStore.swift",
  "AidenOnTheGo/Features/Workspace/AidenRelativeTimestamp.swift",
  "AidenOnTheGo/Features/Workspace/AidenHomeModel.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceArchiveStore.swift",
  "AidenOnTheGo/Features/Workspace/AidenNotificationSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenNewAgentPopover.swift",
  "AidenOnTheGo/Features/Workspace/AidenUsageView.swift",
  "AidenOnTheGo/Features/Workspace/AidenAppSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenMacTranscriptionSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenFolderBrowserView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceSettingsView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceDetailView.swift",
  "AidenOnTheGo/Features/Workspace/AidenWorkspaceDirectoryView.swift",
  "AidenOnTheGo/Features/Workspace/AidenAddWorkspaceSheet.swift",
];

async function readWorkspaceShellSources() {
  const sources = await Promise.all(
    workspaceShellSourcePaths.map((path) => readFile(`${iosRoot}${path}`, "utf8")),
  );
  return sources.join("\n");
}

const testSources = [
  "AidenBotCacheTests.swift",
  "AidenReadSnapshotCacheTests.swift",
  "AidenBotAllowedTests.swift",
  "AidenDemoHostsTests.swift",
  "AidenHostConnectionTests.swift",
  "AidenAppShellTests.swift",
  "AidenShellIATests.swift",
  "AidenSearchModelTests.swift",
  "AidenStateMachineSupportTests.swift",
  "AidenHostConnectSchedulerTests.swift",
  "AidenHostRegistryTests.swift",
  "AidenOwnerScopeTests.swift",
  "AidenDesignTokenTests.swift",
  "AidenMotionTests.swift",
  "AidenSharedViewsTests.swift",
  "AidenSettingsKitTests.swift",
  "AidenMachinePreferencesTests.swift",
  "AidenUnifiedInboxTests.swift",
  "AidenUnifiedInboxStoreTests.swift",
  "AidenAuroraStateTests.swift",
  "AidenHomeDigestTests.swift",
  "AidenHomeSectionsTests.swift",
  "AidenCatchUpQueueTests.swift",
  "AidenMachineDetailTests.swift",
  "AidenMachineChromeTests.swift",
  "AidenNewWorkTargetTests.swift",
  "AidenOwnerRoutingTests.swift",
  "AidenBotContractTests.swift",
  "AidenBotGeneratedAvatarTests.swift",
  "AidenBotHomeProfileTests.swift",
  "AidenBotImagePlaygroundTests.swift",
  "AidenBotMemoryTests.swift",
  "AidenBotOpenWorkTests.swift",
  "AidenBotPeersTests.swift",
  "AidenBotUXTests.swift",
  "AidenBotRoutineModelsTests.swift",
  "AidenBotResumeModelTests.swift",
  "AidenDurablePendingMutationTests.swift",
  "AidenBotPlanTests.swift",
  "AidenBotSessionTests.swift",
  "AidenBotSessionMachineTests.swift",
  "AidenBotPageMachineTests.swift",
  "AidenBotSpriteTests.swift",
  "AidenBotWatchTests.swift",
  "AidenActivityMarkTests.swift",
  "AidenChatDockTests.swift",
  "AidenChatMutationSubMachinesTests.swift",
  "AidenChatTitleBarTests.swift",
  "AidenChatViewMachinesTests.swift",
  "AidenChatTests.swift",
  "AidenComposerSurfaceTests.swift",
  "AidenForeignRunObserverTests.swift",
  "AidenPendingSendCoordinatorTests.swift",
  "ComposerVoiceInputControllerTests.swift",
  "AidenInboxTests.swift",
  "AidenNativeIntegrationTests.swift",
  "AidenHomeActionsTests.swift",
  "AidenNetworkPathTests.swift",
  "AidenAppShellTests+Bots.swift",
  "AidenRemoteClientTests.swift",
  "AidenRemoteContractFixture.swift",
  "AidenRemoteFailureClassificationTests.swift",
  "AidenRemotePhase0Tests.swift",
  "AidenScheduledTaskTests.swift",
  "AidenSimulatorViewerTests.swift",
  "AidenSpendingTests.swift",
  "AidenBackgroundJobsTests.swift",
  "AidenNewWorktreeTests.swift",
  "AidenStreamingPerformanceTests.swift",
  "AidenToolStepGroupingTests.swift",
  "AidenCardsToolsUpgradesTests.swift",
  "AidenChatMarkdownTests.swift",
  "AidenTranscriptUpgradeTests.swift",
  "AidenTranscriptPlaceTests.swift",
  "AidenVisualViewerTests.swift",
  "AidenSandboxedHTMLTests.swift",
  "AidenWorkspaceEnvironmentTests.swift",
  "AidenAgentSliderDragTests.swift",
  "AidenAgentSliderSettingsModelTests.swift",
  "AidenAgentSliderTests.swift",
  "AidenPairingAttemptTests.swift",
  "AidenPairingScanTests.swift",
  "AidenBotGalleryTests.swift",
  "AidenBotHatchTests.swift",
  "AidenBotWorkMachineTests.swift",
  "AidenBotToolsAndRoutinesTests.swift",
  "AidenBotProfileGlanceTests.swift",
  "AidenComposerHoldToTalkTests.swift",
  "AidenDemoRevision71Tests.swift",
  "AidenDockRecentsTests.swift",
  "AidenFoundationComponentsTests.swift",
  "AidenInboxSegmentTests.swift",
  "AidenKeepAwakeModelTests.swift",
  "AidenLiveVoiceCallModelTests.swift",
  "AidenLiveVoiceContractTests.swift",
  "AidenMemorySettingsModelTests.swift",
  "AidenModelPickerTests.swift",
  "AidenNewChatSheetTests.swift",
  "AidenNewChatMachineTests.swift",
  "AidenShellMachineTests.swift",
  "AidenShellDrawerTests.swift",
  "AidenNewChatComposerTests.swift",
  "AidenPendingPromptLoaderTests.swift",
  "AidenPendingPromptTests.swift",
  "AidenRunOnSheetTests.swift",
  "AidenRunSummaryTests.swift",
  "AidenScheduledListTests.swift",
  "AidenApprovalMachineTests.swift",
  "AidenSettingsMachineTests.swift",
  "AidenScheduledMachineTests.swift",
  "AidenSearchScopeModelTests.swift",
  "AidenSettingsAppearanceTests.swift",
  "AidenTabDeckTests.swift",
  "AidenUsageMonthLoadTests.swift",
  "AidenUsageMonthTests.swift",
  "AidenUsageOverviewTests.swift",
  "AidenWorkspaceArtifactsModelTests.swift",
  "AidenWorkspaceHomeTests.swift",
  "AidenWorkspacesListGitTests.swift",
  "AidenWorkspaceMachineTests.swift",
  "AidenWorkspaceGitModelTests.swift",
  "AidenWorkspaceFilesModelTests.swift",
];

// UI tests never ship. They launch the Debug app against demo machines.
const uiTestSources = [
  "AidenShellUITests.swift",
  "AidenBotUXUITests.swift",
  "AidenBotWorkUITests.swift",
  "AidenSandboxedHTMLUITests.swift",
  "AidenWorkspaceHTMLUITests.swift",
  "AidenAgentSliderUITests.swift",
  "AidenStateMatrix.swift",
  "AidenBotLifecycleUITests.swift",
  "AidenBotProfileUITests.swift",
  "AidenComputerDetailUITests.swift",
  "AidenDockRecentsUITests.swift",
  "AidenInboxPromptsUITests.swift",
  "AidenLiveVoiceUITests.swift",
  "AidenNewChatUITests.swift",
  "AidenTabSwitchUITests.swift",
  "AidenUsageUITests.swift",
  "AidenScheduledUITests.swift",
  "AidenWorkspaceDetailRunUITests.swift",
  "AidenWorkspacesGitUITests.swift",
];

const widgetSources = [
  "AgentRunActivityAttributes.swift",
  "AidenRunsSummaryActivityAttributes.swift",
  "AidenDeepLink.swift",
  "AidenApprovalIntents.swift",
  "AidenHomeActionIntent.swift",
  "AidenQuickActionsWidget.swift",
  "AgentRunLiveActivityWidget.swift",
  "AidenRunsSummaryLiveActivityWidget.swift",
];

function phaseSourceNames(project, phaseId) {
  const escaped = phaseId.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
  const match = project.match(
    new RegExp(`${escaped} /\\* Sources \\*/ = \\{[\\s\\S]*?files = \\(([\\s\\S]*?)\\);`, "u"),
  );
  assert.ok(match, `missing source build phase ${phaseId}`);
  return [...match[1].matchAll(/\/\* ([^*]+?) in Sources \*\//gu)].map((entry) => entry[1]).sort();
}

test("shipping, test, and widget source phases stay on the reviewed Aiden allowlists", async () => {
  const project = await readFile(projectPath, "utf8");

  assert.deepEqual(
    phaseSourceNames(project, "1A2B3C4D5E6F700000000050"),
    appSourcePaths.map((path) => path.split("/").at(-1)).sort(),
  );
  assert.deepEqual(
    phaseSourceNames(project, "1A2B3C4D5E6F700000000052"),
    testSources.slice().sort(),
  );
  assert.deepEqual(
    phaseSourceNames(project, "DE30000000000000000000C7"),
    uiTestSources.slice().sort(),
  );
  assert.deepEqual(
    phaseSourceNames(project, "A04500000000000000000050"),
    widgetSources.slice().sort(),
  );
});

test("the iOS tree contains no orphan imported Swift sources", async () => {
  const [appEntries, testEntries, uiTestEntries] = await Promise.all([
    readdir(`${iosRoot}AidenOnTheGo`, { recursive: true }),
    readdir(`${iosRoot}AidenOnTheGoTests`, { recursive: true }),
    readdir(`${iosRoot}AidenOnTheGoUITests`, { recursive: true }),
  ]);

  assert.deepEqual(
    appEntries.filter((path) => path.endsWith(".swift")).sort(),
    appSourcePaths.map((path) => path.replace("AidenOnTheGo/", "")).sort(),
  );
  assert.deepEqual(
    testEntries.filter((path) => path.endsWith(".swift")).sort(),
    testSources.slice().sort(),
  );
  assert.deepEqual(
    uiTestEntries.filter((path) => path.endsWith(".swift")).sort(),
    uiTestSources.slice().sort(),
  );
});

test("the demo machines stay out of Release builds", async () => {
  // The demo can run, pause and grant on its own pretend machines. A Release
  // build must never compile it, or a launch argument could reach it.
  const demoPaths = appSourcePaths.filter((path) => path.includes("/Features/Remote/Demo/"));
  assert.ok(demoPaths.length > 0, "The demo has moved; this check reads nothing");
  for (const demoPath of demoPaths) {
    const demo = await readFile(`${iosRoot}${demoPath}`, "utf8");
    assert.match(demo, /^#if DEBUG\n/u, `${demoPath} must be DEBUG-only`);
    assert.match(demo, /\n#endif\n?$/u, `${demoPath} must be DEBUG-only`);
  }

  const references = /\bAidenDemo(?:(?:Hosts|Scenario|Full|BotUX|PairingCamera)\.|PairingFeed\()/u;
  const sources = appSourcePaths.filter((path) => !path.includes("/Demo/"));
  const texts = await Promise.all(sources.map((path) => readFile(`${iosRoot}${path}`, "utf8")));
  let checked = 0;
  sources.forEach((path, index) => {
    // A stack of open #if blocks: true while the block's live branch is DEBUG.
    const branches = [];
    texts[index].split("\n").forEach((line, lineIndex) => {
      const directive = line.trim();
      if (directive.startsWith("#if ")) {
        branches.push(directive === "#if DEBUG");
      } else if (directive.startsWith("#elseif")) {
        branches[branches.length - 1] = false;
      } else if (directive === "#else") {
        branches[branches.length - 1] = false;
      } else if (directive === "#endif") {
        branches.pop();
      } else if (references.test(line) && !directive.startsWith("//")) {
        checked += 1;
        assert.ok(
          branches.includes(true),
          `${path}:${lineIndex + 1} reaches the demo outside #if DEBUG`,
        );
      }
    });
  });
  assert.ok(checked > 0, "The demo's entry points have moved; this check reads nothing");
});

test("the Bot-first mobile rollout flag fails closed across pairing and product routing", async () => {
  const [project, info, appConfig, remoteClient, appShell, botsTab, botsHome] = await Promise.all([
    readFile(projectPath, "utf8"),
    readFile(infoPlistPath, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Config/AppConfig.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Networking/AidenRemoteClient.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Features/Shell/AidenAppShellView.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Features/Shell/AidenBotsTabView.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Features/Bots/AidenBotsHomeView.swift`, "utf8"),
  ]);

  assert.equal([...project.matchAll(/AIDEN_BOT_FIRST_ENABLED = YES;/gu)].length, 2);
  assert.match(
    info,
    /<key>AidenBotFirstEnabled<\/key>\s*<string>\$\(AIDEN_BOT_FIRST_ENABLED\)<\/string>/u,
  );
  assert.match(
    appConfig,
    /botFirstMobileEnabled:[\s\S]*?guard let value = Bundle\.main\.object[\s\S]*?return false/u,
  );
  // The tab shell is the app: no flag chooses it any more.
  assert.doesNotMatch(project, /AIDEN_TAB_SHELL_ENABLED/u);
  assert.doesNotMatch(info, /AidenTabShellEnabled/u);
  assert.doesNotMatch(appConfig, /tabShellEnabled/u);
  assert.match(
    remoteClient,
    /acceptsBotCapabilities: Bool = AppConfig\.botFirstMobileEnabled[\s\S]*?acceptsBotCapabilities: acceptsBotCapabilities/u,
  );
  assert.match(
    appShell,
    /mobileEnabled: Bool = AppConfig\.botFirstMobileEnabled[\s\S]*?guard mobileEnabled else \{ return \.mobileDisabled \}/u,
  );
  assert.match(appShell, /Bots aren’t available in this version of Aiden On The Go\./u);
  assert.match(
    botsHome,
    /isBotSurfaceActive: availability\.canOpen[\s\S]*?guard availability\.canOpen, expectedLoadID\.isBotSurfaceActive else/u,
  );
  // A Bot chat is made only while this phone may write Bots, and only then
  // does it ask the machine.
  const createStart = botsTab.indexOf("private func createConversation(");
  assert.ok(createStart >= 0);
  const createConversation = botsTab.slice(createStart, botsTab.indexOf("\n}\n", createStart));
  const createAdmission = createConversation.indexOf("guard availability.canWrite");
  const start = createConversation.indexOf("chatStarter.start(");
  assert.ok(createAdmission >= 0);
  assert.ok(start > createAdmission);
});

test("Bot Image Playground stays Apple-owned, non-personalized, and availability isolated", async () => {
  const shippingSources = await Promise.all(
    appSourcePaths.map(async (path) => [path, await readFile(`${iosRoot}${path}`, "utf8")]),
  );
  const source = await readFile(
    `${iosRoot}AidenOnTheGo/Features/Bots/AidenBotImagePlaygroundView.swift`,
    "utf8",
  );

  assert.match(source, /@Environment\(\\\.supportsImagePlayground\)/u);
  // iOS 26 is the floor, so only the personalization API newer than that is gated.
  assert.doesNotMatch(source, /#available\(iOS 18/u);
  assert.match(
    source,
    /if #available\(iOS 26\.4, \*\) \{\s*content\.imagePlaygroundOptions\(Self\.nonPersonalizedOptions\)\s*\} else \{\s*content\.imagePlaygroundPersonalizationPolicy\(\.disabled\)\s*\}/u,
  );
  assert.equal([...source.matchAll(/\.imagePlaygroundOptions\(/gu)].length, 1);
  assert.match(
    source,
    /@available\(iOS 26\.4, \*\)\s*private static var nonPersonalizedOptions: ImagePlaygroundOptions \{\s*var options = ImagePlaygroundOptions\(\)\s*options\.personalization = \.disabled\s*return options/u,
  );
  assert.doesNotMatch(source, /\.personalization = \.(?:automatic|enabled)/u);
  assert.match(source, /in: \[\.animation, \.illustration, \.sketch\]/u);
  assert.match(source, /identity\.conceptTexts\.map\(ImagePlaygroundConcept\.text\)/u);
  assert.match(source, /copyImmediately\(fromSystemCompletionURL: temporaryURL\)/u);
  assert.match(source, /aidenBotImagePlaygroundCleanupAfterProcessLaunch/u);
  assert.match(source, /\.isSymbolicLinkKey/u);
  assert.match(source, /\.protectionKey: FileProtectionType\.complete/u);
  assert.doesNotMatch(
    source,
    /ImageCreator|\.externalProvider|\.all\b|URLSession|\bprint\s*\(|\bLogger\s*\(|\bos_log\b|\bNSLog\b/u,
  );
  assert.doesNotMatch(source, /imagePlaygroundPersonalizationPolicy\(\.(?:automatic|enabled)\)/u);
  assert.match(source, /may use Private Cloud Compute/u);
  const profile = shippingSources.find(([path]) =>
    path.endsWith("/AidenBotProfileView.swift"),
  )?.[1];
  assert.match(profile, /"Create with Apple Intelligence"/u);
  assert.match(profile, /Text\(AidenBotImagePlaygroundCopy\.privacyNote\)/u);
  for (const [path, shippingSource] of shippingSources) {
    assert.doesNotMatch(
      shippingSource,
      /ImageCreator|\.externalProvider|\bsourceImage\s*:|ImagePlaygroundConcept\.(?:sourceImage|image|extracted)/u,
      `${path} must not bypass the reviewed name/purpose-only Image Playground wrapper`,
    );
    if (shippingSource.includes("import ImagePlayground")) {
      assert.doesNotMatch(
        shippingSource,
        /\.all\b/u,
        `${path} must enumerate the approved Image Playground styles`,
      );
    }
  }
});

test("bot-first sources reuse the one reviewed chat implementation", async () => {
  const sources = await Promise.all(
    appSourcePaths.map(async (path) => [path, await readFile(`${iosRoot}${path}`, "utf8")]),
  );
  const sourceByPath = new Map(sources);
  const allSwift = sources.map(([, source]) => source).join("\n");
  const chat = await readChatFeatureSources();
  const botsTab = sourceByPath.get("AidenOnTheGo/Features/Shell/AidenBotsTabView.swift");
  const botSession = sourceByPath.get("AidenOnTheGo/Features/Bots/AidenBotSessionChatView.swift");
  const botHome = sourceByPath.get("AidenOnTheGo/Features/Bots/AidenBotsHomeView.swift");
  const botProfile = sourceByPath.get("AidenOnTheGo/Features/Bots/AidenBotProfileView.swift");
  const botContract = sourceByPath.get("AidenOnTheGo/Models/AidenBot.swift");
  const botAvatar = sourceByPath.get(
    "AidenOnTheGo/Features/Bots/AidenBotGeneratedAvatarLifecycle.swift",
  );
  const count = (pattern) => [...allSwift.matchAll(pattern)].length;

  assert.equal(count(/\bstruct\s+AidenChatDetailView\b/gu), 1);
  assert.equal(count(/\bfinal\s+class\s+AidenChatViewModel\b/gu), 1);
  assert.equal(count(/\bstruct\s+AidenComposerView\b/gu), 1);

  const botSources = sources.filter(([path]) => path.includes("/Features/Bots/"));
  assert.ok(botSources.length > 0, "expected reviewed Bot sources");
  for (const [path, source] of botSources) {
    assert.doesNotMatch(
      source,
      /\bstartTurn\b|\bAidenSSEParser\b|text\/event-stream|\b(?:struct|class)\s+\w*Composer\b/gu,
      `${path} must not implement chat transport or input`,
    );
  }
  // Bot sessions talk only to the bot-session transport; legacy Bot chats in the
  // Bots tab open the same AidenChatDetailView as every other conversation.
  assert.match(botSession, /AidenBotSessionModel\(\s*botID: botID,\s*transport: client\b/u);
  assert.match(botsTab, /AidenChatDetailView\(\s*coordinator: coordinator,\s*chat: chat/u);
  assert.match(
    chat,
    /init\(readOnlyFixture chat: AidenChat\) \{[\s\S]*?runtime = \.readOnlyFixture[\s\S]*?onChatUpdated = \{ _ in \}/u,
  );
  assert.match(
    chat,
    /init\(readOnlyFixture chat: AidenChat\) \{[\s\S]*?_coordinator = State\(initialValue: nil\)[\s\S]*?AidenChatViewModel\(readOnlyFixture: chat\)/u,
  );
  assert.match(
    chat,
    /func load\(observeProgress: Bool = true\) async \{\s*guard !isReadOnlyFixture else \{ return \}/u,
  );
  assert.match(
    chat,
    /var isReadOnlyPresentation: Bool \{ isReadOnlyFixture \|\| !allowsMutations \}/u,
  );
  assert.match(chat, /AidenComposerView\([\s\S]*?\.disabled\(model\.isReadOnlyPresentation\)/u);
  // Voice-launch admission is exercised by AidenChatTests with a read-only
  // fixture, rather than coupling this inventory check to the guard's location.
  assert.match(botHome, /AidenBotCanonicalAvatarView\(/u);
  assert.match(botProfile, /AidenBotCanonicalAvatarView\(/u);
  assert.match(botProfile, /\.aidenBotImagePlaygroundSheet\(/u);
  assert.match(botContract, /enum AidenBotContractError: Error, Equatable, LocalizedError/u);
  assert.match(botContract, /Settings → Providers/u);
  assert.match(botContract, /Update Aiden Agent and Aiden On The Go/u);
  assert.match(chat, /AidenBotCanonicalAvatarView\(/u);
  assert.match(chat, /enum AidenChatPresentationStyle[\s\S]*?case botMessages/u);
  assert.match(chat, /struct AidenBotMessageBubbleShape: Shape/u);
  assert.match(
    chat,
    /private func botAvatarHeader\([\s\S]*?AidenChatHeaderAvatar \{[\s\S]*?AidenBotCanonicalAvatarView\(/u,
  );
  assert.match(
    chat,
    /(?:Image\(systemName:|Label\("More", systemImage:) AidenChromeSymbols\.overflowMenu\)/u,
  );
  assert.match(chat, /buttonBorderShape\(\.circle\)/u);
  assert.ok(chat.includes('"Message Aiden"'));
  assert.match(
    chat,
    /padding\(\.horizontal, AidenSpacing\.l\)[\s\S]*?padding\(\.vertical, AidenSpacing\.s\)/u,
  );
  assert.match(chat, /\.padding\(\.horizontal, 12\)[\s\S]*?\.aidenComposerGlass\(\)/u);
  assert.doesNotMatch(chat, /private var botMessageControls|aidenBotComposerCapsule/u);
  assert.match(chat, /Path\(roundedRect: rect, cornerRadius: 18, style: \.continuous\)/u);
  assert.doesNotMatch(chat, /showsTail|Read aloud|AidenSpeechPlaybackController|AVSpeech/u);
  assert.match(
    botAvatar,
    /AidenBotCanonicalAvatarMemoryCache[\s\S]*?assetRevision[\s\S]*?loadedCacheKey == cacheKey[\s\S]*?canonicalImage != nil[\s\S]*?return/u,
  );
  assert.doesNotMatch(botAvatar, /\.onDisappear \{ canonicalImage = nil \}/u);
  assert.match(
    chat,
    /AidenApprovalCard\([\s\S]*?answersEnabled: !\(!model\.isConnected \|\| model\.isReadOnlyPresentation \|\| model\.isRespondingToApproval \|\| effectiveIsStopping\)/u,
  );
});

test("both conversation screens draw their rows through the one transcript row stack", async () => {
  // On iOS 26.5 with the keyboard up, the end-of-transcript row as the last child of the
  // lazy stack blanks the transcript. No hosted test can show it, so the source is held.
  const [scaffold, chatScreen, botScreen] = await Promise.all([
    readFile(`${iosRoot}AidenOnTheGo/Features/Conversation/AidenTranscriptScaffold.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Features/Chat/AidenChatDetailView.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Features/Bots/AidenBotSessionChatView.swift`, "utf8"),
  ]);
  const count = (source, pattern) => [...source.matchAll(pattern)].length;

  // The lazy stack closes after the rows, and the bottom anchor row follows it inside a VStack.
  assert.match(
    scaffold,
    /VStack\(alignment: \.leading, spacing: spacing\) \{\s*LazyVStack\(alignment: \.leading, spacing: spacing\) \{ rows \}\s*Color\.clear\.frame\(height: 1\)\.id\(bottomAnchorID\)\s*\}/u,
  );
  assert.equal(count(scaffold, /LazyVStack\(/gu), 1);
  assert.equal(count(scaffold, /\.id\(bottomAnchorID\)/gu), 1);

  for (const [name, source] of [
    ["chat", chatScreen],
    ["Bot", botScreen],
  ]) {
    assert.equal(
      count(source, /AidenTranscriptRowStack\(/gu),
      1,
      `${name} screen draws its rows through the stack`,
    );
    assert.equal(count(source, /LazyVStack\(/gu), 0, `${name} screen has its own lazy stack`);
    assert.doesNotMatch(
      source,
      /\.id\(\s*(?:AidenChatScrollPolicy\.transcriptBottomAnchorID|"bottom"|"chat-bottom")\s*\)/u,
      `${name} screen puts its own id on the bottom anchor`,
    );
  }
});

test("iOS bundles every reviewed Aiden provider logo", async () => {
  const desktopLogos = (await readdir(desktopProviderLogoDirectory))
    .filter((path) => path.endsWith(".svg"))
    .map((path) => path.replace(/\.svg$/u, ""))
    .sort();
  const iosLogos = (await readdir(iosAssetCatalogDirectory))
    .filter((path) => path.startsWith("ProviderLogo-") && path.endsWith(".imageset"))
    .map((path) => path.replace(/^ProviderLogo-/u, "").replace(/\.imageset$/u, ""))
    .sort();

  assert.deepEqual(iosLogos, desktopLogos);
  assert.equal(iosLogos.length, 43);
  await Promise.all(
    iosLogos.map(async (slug) => {
      const [desktopArtwork, iosArtwork] = await Promise.all([
        readFile(`${desktopProviderLogoDirectory}${slug}.svg`),
        readFile(`${iosAssetCatalogDirectory}ProviderLogo-${slug}.imageset/${slug}.svg`),
      ]);
      assert.deepEqual(iosArtwork, desktopArtwork, `${slug} artwork diverged from Aiden Agent`);
    }),
  );
});

test("the Aiden home, onboarding, composer, schedules, and activity retain the reviewed product shell", async () => {
  const [
    shell,
    pairing,
    chat,
    attachmentPicker,
    attachmentCamera,
    scheduledTasks,
    widget,
    chromeGlass,
    project,
    logoDefinition,
    logoArtwork,
    shippingSources,
  ] = await Promise.all([
    readWorkspaceShellSources(),
    readFile(`${iosRoot}AidenOnTheGo/Features/Remote/AidenPairingView.swift`, "utf8"),
    readChatFeatureSources(),
    readFile(`${iosRoot}AidenOnTheGo/Features/Chat/AidenAttachmentPicker.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Features/Chat/AidenAttachmentCamera.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Features/Remote/AidenScheduledTasksView.swift`, "utf8"),
    readFile(`${iosRoot}AidenLiveActivityWidget/AgentRunLiveActivityWidget.swift`, "utf8"),
    readFile(`${iosRoot}AidenOnTheGo/Config/AidenChromeGlass.swift`, "utf8"),
    readFile(projectPath, "utf8"),
    readFile(`${sidebarLogoPath}Contents.json`, "utf8"),
    readFile(`${sidebarLogoPath}aiden-sidebar-logo.png`),
    Promise.all(appSourcePaths.map((path) => readFile(`${iosRoot}${path}`, "utf8"))),
  ]);

  assert.match(shell, /enum ChatListLoadState: Equatable/u);
  assert.match(shell, /var chatListLoadState: ChatListLoadState = \.unresolved/u);
  assert.match(
    shell,
    /case \.failure\(let error\):[\s\S]{0,180}tellListLoad\(\.failed\(attempt, error\.localizedDescription\)\)/u,
  );
  // Every read has its own token, and one that another took over from changes nothing.
  assert.match(shell, /let attempt = nextReadToken\(\)/u);
  assert.match(shell, /tellListLoad\(\.loadBegan\(attempt, readsChats: plan\.loadsChats\)\)/u);
  assert.match(
    shell,
    /guard listLoad\.isCurrent\(attempt\), host\.holdsHomeContext\(context\) else \{ return \}/u,
  );
  assert.match(shell, /defer \{ tellListLoad\(\.ended\(attempt\)\) \}/u);
  assert.match(
    shell,
    /catch let error where aidenIsCancellation\(error\) \{\s*throw CancellationError\(\)/u,
  );
  assert.match(
    shell,
    /aidenLoadHomeSegment[\s\S]*?try Task\.checkCancellation\(\)[\s\S]*?let value = try await operation\(\)[\s\S]*?try Task\.checkCancellation\(\)/u,
  );
  assert.match(
    shell,
    /catch let error where aidenIsCancellation\(error\) \{\s*return\s*\}\s*catch/u,
  );
  assert.doesNotMatch(shell, /loadingContext/u);
  assert.match(shell, /Text\("Show \\\(inbox\.earlierOverflow\) more"\)/u);
  assert.doesNotMatch(shell, /Text\("Show \(inbox\.earlierOverflow\) more"\)/u);
  for (const source of shippingSources) {
    assert.doesNotMatch(source, /ellipsis\.circle/u);
  }
  assert.match(
    shell,
    /AidenWorkspacesDirectoryView[\s\S]*?"Add workspace"[\s\S]*?title: "New workspace"[\s\S]*?AidenFolderPageView\(/u,
  );
  // Compose's "Opening chat…" status floats on glass that never reacts to touch.
  assert.match(
    shell,
    /if flow\.isCreating \{[\s\S]{0,800}?\.glassEffect\(\.regular, in: \.capsule\)/u,
  );
  assert.match(
    shell,
    /case \.existingWorkspace: "Existing Workspace"[\s\S]*?case \.newWorkspace: "New Workspace"[\s\S]*?case \.scratchWorkspace: "Managed Scratch Workspace"/u,
  );
  assert.match(chromeGlass, /glassEffect\(\.regular\.interactive\(\), in: shape\)/u);
  assert.doesNotMatch(
    shell,
    /safeAreaInset\(edge: \.bottom, spacing: 0\)[\s\S]*?frame\(height: 92\)[\s\S]*?background\(palette\.canvas\)/u,
  );
  assert.doesNotMatch(shell, /Color\.clear\.frame\(height: 90\)\.listRowSeparator/u);
  assert.doesNotMatch(shell, /confirmationDialog\([\s\S]{0,120}"Where should this agent work\?"/u);
  assert.doesNotMatch(shell, /messageLabel|chat\.messages\.count/u);
  assert.doesNotMatch(
    shell,
    /count: homeModel\.scheduledTasks\.count|count: coordinator\.workspaces\.count/u,
  );
  assert.match(shell, /final class AidenWorkspaceArchiveStore[\s\S]*?workspaceIDsByInstance/u);
  assert.match(shell, /workspaces-archived[\s\S]*?Hidden only on this device/u);
  assert.match(shell, /swipeActions\(edge: \.leading, allowsFullSwipe: false\)/u);
  assert.match(shell, /swipeActions\(edge: \.trailing, allowsFullSwipe: false\)/u);
  assert.match(
    shell,
    /Archive on This Device\?[\s\S]*?stays available in Aiden Agent on your computer and on other devices/u,
  );
  assert.match(
    shell,
    /onRemove: workspace\.isManagedWorktree \|\| coordinator\.workspaces\.count <= 1/u,
  );
  assert.match(shell, /if isArchived \{[\s\S]*?Button\(action: onToggleArchive\)/u);
  assert.match(
    await readFile(`${iosRoot}AidenOnTheGo/Features/Shell/AidenChatRouteModel.swift`, "utf8"),
    /isArchived\(workspaceID: chat\.workspaceId[\s\S]*?Unarchive it from Workspaces/u,
  );
  assert.doesNotMatch(pairing, /AidenSidebarLogo/u);
  assert.doesNotMatch(pairing, /UIDevice\.current\.userInterfaceIdiom/u);
  assert.match(
    chat,
    /(?:AidenAttachmentPickerOverlay|aidenAttachmentOverlay)\([\s\S]*?onCaptureCameraPhoto: commitCapturedPhoto[\s\S]*?onCommitPhotos: commitSelectedPhotos/u,
  );
  assert.doesNotMatch(chat, /PhotosPicker|AidenUIKitMenuButton|UIImagePickerController/u);
  assert.match(attachmentPicker, /PHPhotoLibrary\.requestAuthorization\(for: \.readWrite\)/u);
  assert.match(attachmentPicker, /PHAsset\.fetchAssets\(with: \.image/u);
  assert.match(
    attachmentPicker,
    /guard isCurrentLibraryLoad\(generation\), !Task\.isCancelled else \{ return \}/u,
  );
  assert.match(attachmentPicker, /AidenWindowSizeReader \{ windowSize = \$0 \}/u);
  assert.match(attachmentPicker, /manager\.requestImage\(\s*for: asset,\s*targetSize:/u);
  assert.doesNotMatch(attachmentPicker, /requestImageDataAndOrientation/u);
  assert.match(attachmentPicker, /maximumVisiblePhotos = 180/u);
  assert.match(attachmentPicker, /case camera/u);
  assert.match(attachmentPicker, /photoColumnCount = 3/u);
  assert.match(attachmentPicker, /expandedMaximumWidth: CGFloat = 620/u);
  assert.match(attachmentPicker, /expandedMaximumHeight: CGFloat = 700/u);
  assert.match(attachmentPicker, /private func dismiss\(\) \{\s*picker\.dismiss\(\)\s*\}/u);
  assert.match(chat, /AidenAttachmentButtonCenterPreferenceKey/u);
  assert.match(chat, /canToggleAttachments: canToggleAttachmentPicker/u);
  assert.match(
    chat,
    /private var canToggleAttachmentPicker: Bool \{\s*AidenAttachmentPickerPolicy\.canPresent/u,
  );
  assert.match(attachmentPicker, /withTaskCancellationHandler[\s\S]*?cancelImageRequest\(id\)/u);
  assert.match(attachmentCamera, /AVCaptureSession\(\)/u);
  assert.match(attachmentCamera, /AVCapturePhotoOutput\(\)/u);
  assert.match(attachmentCamera, /AVCaptureDevice\.requestAccess\(for: \.video\)/u);
  assert.match(attachmentCamera, /session\.startRunning\(\)/u);
  assert.match(attachmentCamera, /session\.stopRunning\(\)/u);
  assert.match(attachmentCamera, /AVCaptureDevice\.RotationCoordinator/u);
  assert.match(attachmentCamera, /photo\.fileDataRepresentation\(\)/u);
  assert.match(
    attachmentCamera,
    /case \(\.stop, _\):[\s\S]{0,80}shot = nil[\s\S]*?capturesBySettingsID\.removeAll\(\)/u,
  );
  assert.match(attachmentCamera, /guard id == shot else \{ return \[\] \}\s*shot = nil/u);
  assert.doesNotMatch(attachmentCamera, /UIImagePickerController/u);
  assert.match(chat, /\.fileImporter\(/u);
  assert.match(
    chat,
    /AidenComposerModelChipLabel\(\s*provider: model\.selectedProvider,\s*modelID: model\.selectedModel\?\.id/u,
  );
  assert.match(
    chat,
    /struct AidenComposerModelChipLabel: View[\s\S]*?ViewThatFits\(in: \.horizontal\)[\s\S]*?face\(\.full\)/u,
  );
  assert.match(chat, /struct AidenModelPickerSection: Identifiable, Equatable/u);
  assert.match(chat, /contextMenu[\s\S]*?Label\("Copy", systemImage: "doc\.on\.doc"\)/u);
  assert.match(
    chat,
    /Image\(uiImage: image\)[\s\S]{0,240}?\.aspectRatio\(contentMode: contentMode\)[\s\S]{0,240}?\.clipShape\(RoundedRectangle\([\s\S]{0,240}?\.frame\(maxWidth: \.infinity, maxHeight: \.infinity, alignment: imageAlignment\)/u,
  );
  assert.match(
    chat,
    /AidenBotReplyProjection\.resolve\([\s\S]*?isActive: model\.isStreaming[\s\S]*?if (?:chronologicalRows == nil && )?!visibleText\.isEmpty[\s\S]*?contextMenu[\s\S]*?UIPasteboard\.general\.string = visibleText/u,
  );
  assert.match(
    chat,
    /AidenActivityFeed\([\s\S]*?progressText: botReply\?\.progressText[\s\S]*?showsRunningRowsWhenCollapsed: presentationStyle != \.botMessages/u,
  );
  assert.match(
    scheduledTasks,
    /Picker\("Provider"[\s\S]*?AidenProviderIcon\([\s\S]*?providerID: provider\.id/u,
  );
  assert.match(
    scheduledTasks,
    /Picker\("Model"[\s\S]*?ForEach\(models\)[\s\S]*?Text\(candidate\.label\)\.tag/u,
  );
  assert.match(
    chat,
    /AidenActivityMark\(\s*mark: presentation\.mark,\s*size: markSize,\s*active: presentation\.isMarkActive,\s*color: palette\.secondary\s*\)/u,
  );
  assert.match(
    chat,
    /Text\(AidenApprovalPresentation\.detail\(for: kind\)\)[\s\S]*?font\(\.caption\)/u,
  );
  assert.match(
    chat,
    /AidenApprovalPresentation\.denyTitle\(for: kind\)[\s\S]*?AidenApprovalPresentation\.allowTitle\(for: kind\)/u,
  );
  assert.match(
    chat,
    /String\(localized: "This request can only be approved on your paired computer\."\)/u,
  );
  assert.doesNotMatch(chat, /(?:request can only|task must) be approved on your Mac/iu);
  assert.match(chat, /AidenCapsuleButtonStyle\(kind: \.soft, fullWidth: true\)/u);
  assert.match(chat, /AidenCapsuleButtonStyle\(kind: \.primary, fullWidth: true\)/u);
  assert.doesNotMatch(chat, /Label\("Approval needed", systemImage: "hand\.raised"\)/u);
  assert.doesNotMatch(chat, /Button\("Deny", role: \.destructive\)/u);
  assert.match(chat, /safeAreaBar\(edge: \.bottom, spacing: 0\) \{ dock \}/u);
  assert.match(chat, /AidenTranscriptScaffold\(dock: dock[,)]/u);
  assert.match(
    chat,
    /private var dock: AidenChatDock \{[\s\S]*?composer: \{ config in[\s\S]*?AidenComposerView\(/u,
  );
  assert.match(chat, /glassEffect\(\.regular, in: shape\)/u);
  assert.match(
    chat,
    /scrollDismissesKeyboard\(\.interactively\)[\s\S]*?\.gesture\(AidenTranscriptTap \{\s*composerSession\.putAwayKeyboard\(\)/u,
  );
  // A message's footer shows on tap, through a UIKit tap that lets the touch through.
  assert.match(chat, /\.gesture\(AidenMessageTap \{ onTapMessage\?\(\) \}\)/u);
  assert.match(chat, /if showsFooter, footerRevealed \|\| readAloudActive \{/u);
  // The composer's own field carries out a keyboard ask, never the whole app.
  assert.match(
    chat,
    /\.background\(AidenComposerFieldReach\(\s*request: session\.keyboardRequest(?:,\s*onFocusChange: onFocusChange)?\s*\)\)[\s\S]*?struct AidenComposerFieldReach: UIViewRepresentable/u,
  );
  assert.doesNotMatch(chat, /sendAction\(#selector\(UIResponder\.resignFirstResponder\)/u);
  assert.match(
    chat,
    /AidenModelPickerRow\([\s\S]*?onSelectLevel: \{ level in[\s\S]*?ForEach\(levels, id: \\\.self\) \{ level in[\s\S]*?onSelectLevel\(level\)/u,
  );
  assert.match(chat, /providers: model\.visibleProviders,[\s\S]*?ForEach\(section\.models\)/u);
  assert.match(
    chat,
    /AidenReasoningCard[\s\S]*?Text\(label\)[\s\S]*?aidenActivityShimmer\(active\)/u,
  );
  assert.match(
    chat,
    /AidenReasoningCard\([\s\S]*?reasoningLabel\([\s\S]*?active: reasoningActive[\s\S]*?steps: visibleActivitySteps/u,
  );
  assert.match(chat, /AidenActivityPhaseCard\(label: visualizingLabel\)/u);
  assert.doesNotMatch(chat, /Thinking…|Thinking\.\.\./u);
  const reasoningCard = chat.match(
    /(?:private\s+)?struct AidenReasoningCard[\s\S]*?(?:private\s+)?struct AidenToolActivityCard/u,
  )?.[0];
  assert.ok(reasoningCard, "Expected the bounded reasoning-card source section");
  assert.doesNotMatch(reasoningCard, /AidenSidebarLogo/u);
  assert.doesNotMatch(
    chat,
    /Menu \{[\s\S]{0,500}?ForEach\(levels[\s\S]{0,500}?label: \{[\s\S]{0,120}?AidenSidebarLogo/u,
  );
  assert.doesNotMatch(chat, /Listening on this device/u);
  assert.match(
    chat,
    /AidenListeningWaveform[\s\S]*?TimelineView\(\.animation[\s\S]*?paused: !isAnimated/u,
  );
  assert.match(scheduledTasks, /visibleProviders[\s\S]*?selectedProvider\?\.visibleModels/u);
  assert.doesNotMatch(chat, /if let levels = model\.selectedModel\?\.thinkingLevels/u);
  assert.doesNotMatch(chat, /\.background\(\.bar\)/u);
  assert.match(project, /aiden-sidebar-logo\.png in Resources/u);
  assert.doesNotMatch(`${shell}\n${pairing}\n${chat}\n${widget}`, /brain|sparkle/iu);

  assert.equal(JSON.parse(logoDefinition).properties["template-rendering-intent"], "template");
  assert.equal(
    createHash("sha256").update(logoArtwork).digest("hex"),
    "e266e0c5421c6544bcb053ac6ada5740ffcea856211f6ba686ca0492913a1568",
  );
});

test("shipping Swift literals contain only the Aiden API and no imported product identity", async () => {
  const sources = await Promise.all(
    appSourcePaths.map(async (path) => [path, await readFile(`${iosRoot}${path}`, "utf8")]),
  );
  const forbiddenIdentity = /"[^"\n]*(?:hermes|hermex|kanban|cloudflare|cloudflared)[^"\n]*"/giu;
  const nonAidenAPI = /"\/api\/(?!aiden\/v1)[^"\n]*"/gu;

  for (const [path, source] of sources) {
    const identityPattern = path.endsWith("AidenProviderIcon.swift")
      ? /"[^"\n]*(?:hermes|hermex|kanban|cloudflared)[^"\n]*"/giu
      : forbiddenIdentity;
    assert.doesNotMatch(source, identityPattern, `${path} contains imported product copy`);
    assert.doesNotMatch(source, nonAidenAPI, `${path} contains a non-Aiden API endpoint`);
  }
});

test("the Aiden MIT license, package graph, and bundled notices retain required attribution", async () => {
  const [project, packageResolved, noticeFiles, notice, license] = await Promise.all([
    readFile(projectPath, "utf8"),
    readFile(packageResolvedPath, "utf8"),
    readdir(noticeDirectory),
    readFile(`${noticeDirectory}NOTICE.txt`, "utf8"),
    readFile(iosLicensePath, "utf8"),
  ]);
  const packages = JSON.parse(packageResolved);

  assert.deepEqual(
    packages.pins.map((pin) => pin.identity),
    ["keychainaccess", "networkimage", "swift-cmark", "swift-markdown-ui"],
  );
  assert.deepEqual(
    packages.pins.map((pin) => [pin.identity, pin.state.version]),
    [
      ["keychainaccess", "4.2.2"],
      ["networkimage", "6.0.1"],
      ["swift-cmark", "0.8.0"],
      ["swift-markdown-ui", "2.4.1"],
    ],
  );
  assert.match(
    project,
    /packageProductDependencies = \(\s*1A2B3C4D5E6F700000000098 \/\* KeychainAccess \*\/,\s*BADA00000000000000000003 \/\* MarkdownUI \*\/,[\s\S]*?\);/u,
  );
  assert.match(
    project,
    /repositoryURL = "https:\/\/github\.com\/gonzalezreal\/swift-markdown-ui\.git";/u,
  );
  assert.doesNotMatch(project, /swift-eventsource|Splash|Highlightr|SwiftMath/u);
  assert.deepEqual(noticeFiles.sort(), [
    "Hermex-LICENSE.txt",
    "KeychainAccess-LICENSE.txt",
    "MarkdownUI-LICENSE.txt",
    "NOTICE.txt",
    "NetworkImage-LICENSE.txt",
    "ProviderLogos-NOTICE.md",
    "T3Code-LICENSE.txt",
    "swift-cmark-COPYING.txt",
  ]);
  assert.match(license, /MIT License/u);
  assert.match(license, /Copyright \(c\) 2026 Sambit Biswas/u);
  assert.doesNotMatch(license, /Uzair Ansar|Hermex/u);
  assert.match(notice, /Hermex \(adapted SwiftUI interaction and implementation foundation\)/u);
  assert.match(notice, /KeychainAccess 4\.2\.2/u);
  assert.match(notice, /MarkdownUI 2\.4\.1/u);
  assert.match(notice, /NetworkImage 6\.0\.1/u);
  assert.match(notice, /swift-cmark 0\.8\.0/u);
  assert.match(notice, /Provider logos/u);
  assert.match(notice, /T3 Code \(adapted simulator device viewer logic\)/u);
  assert.doesNotMatch(
    notice,
    /swift-eventsource|Splash|Highlightr|SwiftMath|Lucide|Thinking Orbs/u,
  );
});

test("the shipping app icon is the reviewed opaque RayChat artwork", async () => {
  const [project, iconDefinition, composerArtwork, catalogDefinition, catalogArtwork] =
    await Promise.all([
      readFile(projectPath, "utf8"),
      readFile(`${iconComposerPath}icon.json`, "utf8"),
      readFile(`${iconComposerPath}Assets/aiden-icon-june15.png`),
      readFile(`${assetCatalogIconPath}Contents.json`, "utf8"),
      readFile(`${assetCatalogIconPath}aiden-icon-june15.png`),
    ]);

  assert.match(project, /lastKnownFileType = wrapper\.icon; path = AppIcon\.icon;/u);
  assert.match(project, /AppIcon\.icon in Resources/u);
  assert.equal(
    JSON.parse(iconDefinition).groups[0].layers[0]["image-name"],
    "aiden-icon-june15.png",
  );
  assert.equal(JSON.parse(catalogDefinition).images[0].filename, "aiden-icon-june15.png");
  assert.deepEqual(composerArtwork, catalogArtwork);
  assert.equal(composerArtwork.readUInt32BE(16), 1024, "app icon width must be 1024 pixels");
  assert.equal(composerArtwork.readUInt32BE(20), 1024, "app icon height must be 1024 pixels");
  assert.equal(composerArtwork[25], 2, "PNG must use opaque RGB color rather than RGBA");
  assert.equal(
    createHash("sha256").update(composerArtwork).digest("hex"),
    "bb4c7fdd6f5597e415348823902e606bba75098a12289c15a3e434df7619fb6c",
  );
});

test("Bot catalog requests stay scoped through create, advanced settings, chat, and offline cache", async () => {
  const read = (path) => readFile(new URL(`../ios/${path}`, import.meta.url), "utf8");
  const [client, create, advanced, chat, cache, clientTests, cacheTests] = await Promise.all([
    read("AidenOnTheGo/Networking/AidenRemoteClient.swift"),
    Promise.all([
      read("AidenOnTheGo/Features/Bots/AidenBotCreateFlow.swift"),
      read("AidenOnTheGo/Features/Bots/AidenBotCreateView.swift"),
    ]).then((files) => files.join("\n")),
    read("AidenOnTheGo/Features/Bots/AidenBotAdvancedView.swift"),
    Promise.all([
      read("AidenOnTheGo/Features/Remote/AidenBotChatToolsModel.swift"),
      read("AidenOnTheGo/Features/Remote/AidenBotConversationFilesModel.swift"),
    ]).then((files) => files.join("\n")),
    read("AidenOnTheGo/Persistence/AidenBotCache.swift"),
    read("AidenOnTheGoTests/AidenRemoteClientTests.swift"),
    read("AidenOnTheGoTests/AidenBotCacheTests.swift"),
  ]);
  assert.match(
    client,
    /func botCapabilityCatalog\(botId: String\? = nil\)[\s\S]*?validateBotIdentifier\(botId\)[\s\S]*?URLQueryItem\(name: "botId", value: \$0\)/u,
  );
  assert.equal(
    (create.match(/botCapabilityCatalog\(\)/gu) ?? []).length,
    1,
    "only new-Bot creation uses generic inventory",
  );
  assert.doesNotMatch(advanced, /botCapabilityCatalog\(\)/u);
  assert.doesNotMatch(chat, /botCapabilityCatalog\(\)/u);
  assert.match(advanced, /botCapabilityCatalog\(botId: botID\)/u);
  // Both the load and the Save path read the catalog scoped to this Bot.
  assert.ok(
    (advanced.match(/botCapabilityCatalog\(botId: botID\)/gu) ?? []).length >= 2,
    "Advanced load and Save both scope the catalog to the Bot",
  );
  assert.match(advanced, /cached\.catalog\(forBotID: botID\)/u);
  assert.match(chat, /botCapabilityCatalog\(botId: botID\)/u);
  assert.equal(
    (chat.match(/botCapabilityCatalog\(botId: grant\.botID\)/gu) ?? []).length,
    2,
    "file load and pre-effect revalidation use the grant owner",
  );
  assert.match(chat, /cached\.catalog\(forBotID: botID\)/u);
  assert.match(cache, /if let botID \{ return catalogsByBotID\?\[botID\] \}/u);
  assert.match(cache, /maximumEnvelopeBytes = 4 \* 1_024 \* 1_024/u);
  assert.match(clientTests, /testBotCatalogRequestsUseExactTargetAndKeepLegacyCreateGeneric/u);
  assert.match(clientTests, /testBotCatalogRejectsInvalidTargetsBeforeIssuingAnyRequest/u);
  assert.match(cacheTests, /testTargetedCatalogsNeverOverwriteOrFallbackToGlobalOrAnotherBot/u);
  assert.match(
    cacheTests,
    /testLegacyCacheDecodesWithoutScopedCatalogsAndListRefreshPrunesDeletedBotScopes/u,
  );
});

test("workspace revision conflicts retain a visible reload action", async () => {
  const model = await readFile(
    `${iosRoot}AidenOnTheGo/Features/Workspace/AidenWorkspaceFilesModel.swift`,
    "utf8",
  );
  const page = await readFile(
    `${iosRoot}AidenOnTheGo/Features/Workspace/AidenWorkspaceFilesView.swift`,
    "utf8",
  );
  assert.match(model, /body\.code\.rawValue == "revision_conflict"/u);
  assert.match(
    model,
    /failure == \.conflict\s*\? "[^"]*Reload it before saving again\."/u,
    "revision conflicts must publish a recovery message",
  );
  assert.match(
    page,
    /reloadDocument\(/u,
    "file editor must call reloadDocument for revision conflicts",
  );
  assert.match(
    page,
    /if model\.isConflicted \{[\s\S]{0,400}?reload\(\)[\s\S]{0,200}?Text\("Reload from computer"/u,
    "revision conflicts must offer a reload action",
  );
});

test("generated iOS Custom SF Symbols and Android VectorDrawables stay in sync with assets/mobile-nav-icons/", async () => {
  const canonicalDir = fileURLToPath(new URL("../assets/mobile-nav-icons/", import.meta.url));
  const androidDrawableDir = fileURLToPath(
    new URL("../android/app/src/main/res/drawable/", import.meta.url),
  );
  const specs = [
    { slug: "inbox-outlined", ios: "AidenTabInbox", android: "ic_nav_inbox_outlined" },
    { slug: "inbox-filled", ios: "AidenTabInbox.fill", android: "ic_nav_inbox_filled" },
    { slug: "bots-outlined", ios: "AidenTabBots", android: "ic_nav_bots_outlined" },
    { slug: "bots-filled", ios: "AidenTabBots.fill", android: "ic_nav_bots_filled" },
    { slug: "bots-slash-outlined", ios: "AidenTabBots.slash", android: null },
    {
      slug: "workspaces-outlined",
      ios: "AidenTabWorkspaces",
      android: "ic_nav_workspaces_outlined",
    },
    {
      slug: "workspaces-filled",
      ios: "AidenTabWorkspaces.fill",
      android: "ic_nav_workspaces_filled",
    },
  ];

  const extractAttrValues = (xml, attrName) =>
    Array.from(xml.matchAll(new RegExp(`${attrName}="([^"]+)"`, "gu")), (m) => m[1].trim());

  const canonicalSlugs = (await readdir(canonicalDir))
    .filter((name) => name.endsWith(".svg"))
    .map((name) => name.replace(/\.svg$/u, ""))
    .sort();
  assert.deepEqual(canonicalSlugs, specs.map((s) => s.slug).sort());

  const actualSymbolSets = (await readdir(iosAssetCatalogDirectory))
    .filter((name) => name.startsWith("AidenTab") && name.endsWith(".symbolset"))
    .map((name) => name.replace(/\.symbolset$/u, ""))
    .sort();
  assert.deepEqual(actualSymbolSets, specs.map((s) => s.ios).sort());

  const actualAndroidDrawables = (await readdir(androidDrawableDir))
    .filter((name) => name.startsWith("ic_nav_") && name.endsWith(".xml"))
    .map((name) => name.replace(/\.xml$/u, ""))
    .sort();
  assert.deepEqual(
    actualAndroidDrawables,
    specs
      .map((s) => s.android)
      .filter(Boolean)
      .sort(),
  );

  await Promise.all(
    specs.map(async ({ slug, ios, android }) => {
      const canonicalSvg = await readFile(`${canonicalDir}${slug}.svg`, "utf8");
      const canonicalPathElements = Array.from(
        canonicalSvg.matchAll(/<path\b[^>]*>/gu),
        (m) => m[0],
      );
      const canonicalPaths = extractAttrValues(canonicalSvg, "\\bd");
      assert.ok(canonicalPaths.length > 0, `${slug}.svg must define at least one path`);

      const symbolDir = `${iosAssetCatalogDirectory}${ios}.symbolset/`;
      const [contentsRaw, iosSvg] = await Promise.all([
        readFile(`${symbolDir}Contents.json`, "utf8"),
        readFile(`${symbolDir}${ios}.svg`, "utf8"),
      ]);
      const contents = JSON.parse(contentsRaw);
      assert.equal(contents.symbols?.[0]?.filename, `${ios}.svg`);
      for (const layer of ["Ultralight-S", "Regular-M", "Black-L"]) {
        const layerMatch = iosSvg.match(new RegExp(`<g id="${layer}"[^>]*>([\\s\\S]*?)</g>`, "u"));
        assert.ok(layerMatch, `${ios}.svg missing ${layer} layer`);
        assert.doesNotMatch(
          layerMatch[1],
          /\bstroke="/u,
          `${ios}.svg (${layer}) must expand strokes to filled outlines because CoreSVG ignores stroke in custom SF Symbols`,
        );
        const layerPaths = extractAttrValues(layerMatch[1], "\\bd");
        assert.equal(
          layerPaths.length,
          canonicalPaths.length,
          `${ios}.svg (${layer}) path count diverged from ${slug}.svg`,
        );
        canonicalPathElements.forEach((el, index) => {
          if (!/\bstroke="/u.test(el)) {
            assert.equal(
              layerPaths[index],
              canonicalPaths[index],
              `${ios}.svg (${layer}) filled path #${index} diverged from ${slug}.svg`,
            );
          }
        });
      }

      if (android) {
        const androidXml = await readFile(`${androidDrawableDir}${android}.xml`, "utf8");
        assert.deepEqual(
          extractAttrValues(androidXml, "android:pathData"),
          canonicalPaths,
          `${android}.xml path geometry diverged from ${slug}.svg`,
        );
      }
    }),
  );
});
