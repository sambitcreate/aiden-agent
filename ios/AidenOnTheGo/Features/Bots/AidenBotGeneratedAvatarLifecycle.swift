import CryptoKit
import Foundation
import ImageIO
import Observation
import SwiftUI
import UIKit
import UniformTypeIdentifiers

enum AidenBotGeneratedAvatarError: Error, LocalizedError, Equatable {
    case sourceTooLarge
    case unsupportedImage
    case invalidImage
    case unavailable

    var errorDescription: String? {
        switch self {
        case .sourceTooLarge:
            "That image is too large. Choose another image."
        case .unsupportedImage:
            "That image format can’t be used for a Bot photo."
        case .invalidImage:
            "Aiden couldn’t prepare that image. Choose another image."
        case .unavailable:
            "Reconnect to your paired computer before saving this Bot photo."
        }
    }
}

enum AidenBotGeneratedAvatarPhase: Equatable {
    case idle
    case loading
    case normalizing
    case ready
    case uploading
    case reverting
    case failed
}

func aidenBotAvatarExpectedRevision(_ detail: AidenBotDetail) -> String {
    detail.avatar.asset?.assetRevision ?? detail.revision
}

func aidenBotAvatarMutationFailureIsAmbiguous(_ error: Error) -> Bool {
    AidenRemoteFailureClassification.isAmbiguous(
        error,
        policy: .durableBotLedgerBeforeEffectRefusal
    )
}

/// Bounded, metadata-free normalization shared by candidate admission and
/// ambiguous-upload reconciliation. Image Playground's accepted temporary
/// file is untrusted input at this boundary even though the system created it.
enum AidenBotGeneratedAvatarNormalizer {
    static let edge = 512
    static let maximumSourceBytes = 32 * 1_048_576
    static let maximumOutputBytes = 4 * 1_048_576
    static let maximumSourceDimension = 16_384
    static let maximumSourcePixels = 40_000_000
    private static let decodeEdge = 2_048

    static func normalize(_ data: Data) throws -> Data {
        guard !data.isEmpty, data.count <= maximumSourceBytes else {
            throw AidenBotGeneratedAvatarError.sourceTooLarge
        }
        guard let source = CGImageSourceCreateWithData(
            data as CFData,
            [kCGImageSourceShouldCache: false] as CFDictionary
        ), CGImageSourceGetCount(source) == 1,
           CGImageSourceGetStatus(source) == .statusComplete,
           CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete,
           let typeIdentifier = CGImageSourceGetType(source) as String?,
           let type = UTType(typeIdentifier), type.conforms(to: .image) else {
            throw AidenBotGeneratedAvatarError.unsupportedImage
        }
        guard let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil)
            as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? Int,
              let height = properties[kCGImagePropertyPixelHeight] as? Int,
              width > 0, height > 0,
              width <= maximumSourceDimension, height <= maximumSourceDimension,
              width <= maximumSourcePixels / height else {
            throw AidenBotGeneratedAvatarError.invalidImage
        }
        if let png = properties[kCGImagePropertyPNGDictionary] as? [CFString: Any],
           png[kCGImagePropertyAPNGLoopCount] != nil
            || png[kCGImagePropertyAPNGDelayTime] != nil
            || png[kCGImagePropertyAPNGUnclampedDelayTime] != nil {
            throw AidenBotGeneratedAvatarError.invalidImage
        }
        guard let decoded = CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: decodeEdge,
            kCGImageSourceShouldCacheImmediately: true,
        ] as CFDictionary) else {
            throw AidenBotGeneratedAvatarError.invalidImage
        }

        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)
        guard let context = CGContext(
            data: nil,
            width: edge,
            height: edge,
            bitsPerComponent: 8,
            bytesPerRow: edge * 4,
            space: colorSpace ?? CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            throw AidenBotGeneratedAvatarError.invalidImage
        }
        context.interpolationQuality = .high
        context.setFillColor(UIColor.clear.cgColor)
        context.fill(CGRect(x: 0, y: 0, width: edge, height: edge))
        let scale = max(
            CGFloat(edge) / CGFloat(decoded.width),
            CGFloat(edge) / CGFloat(decoded.height)
        )
        let drawWidth = CGFloat(decoded.width) * scale
        let drawHeight = CGFloat(decoded.height) * scale
        let drawRect = CGRect(
            x: (CGFloat(edge) - drawWidth) / 2,
            y: (CGFloat(edge) - drawHeight) / 2,
            width: drawWidth,
            height: drawHeight
        )
        context.draw(decoded, in: drawRect)
        guard let rendered = context.makeImage() else {
            throw AidenBotGeneratedAvatarError.invalidImage
        }

        let output = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            output,
            UTType.png.identifier as CFString,
            1,
            nil
        ) else {
            throw AidenBotGeneratedAvatarError.invalidImage
        }
        CGImageDestinationAddImage(destination, rendered, nil)
        guard CGImageDestinationFinalize(destination) else {
            throw AidenBotGeneratedAvatarError.invalidImage
        }
        let normalized = output as Data
        guard !normalized.isEmpty, normalized.count <= maximumOutputBytes else {
            throw AidenBotGeneratedAvatarError.invalidImage
        }
        return normalized
    }

    static func representsSameImage(_ lhs: Data, _ rhs: Data) -> Bool {
        guard let normalizedLHS = try? normalize(lhs),
              let normalizedRHS = try? normalize(rhs) else { return false }
        return SHA256.hash(data: normalizedLHS) == SHA256.hash(data: normalizedRHS)
    }
}

struct AidenBotGeneratedAvatarUploadAttempt: Equatable, Sendable {
    let context: AidenRemoteRequestContext
    let botID: String
    let expectedRevision: String
    let candidateDigest: SHA256Digest
    let idempotencyKey: UUID
}

struct AidenBotGeneratedAvatarDeleteAttempt: Equatable, Sendable {
    let context: AidenRemoteRequestContext
    let botID: String
    let expectedRevision: String
}

/// A Bot's photo on its page: reading the saved one, a picked candidate, and
/// the one change that may be out. They are three values because they overlap:
/// a candidate stays through a reload, and through a change that failed. A sent
/// change the Mac never answered is kept beside them, so it can be checked and
/// sent again as itself.
struct AidenBotGeneratedAvatarMachine: Equatable, Sendable {
    typealias Token = Int

    struct Candidate: Equatable, Sendable {
        let id: Token
        let bytes: Data
        let image: UIImage

        /// Never by its bytes, which can be megabytes.
        static func == (lhs: Self, rhs: Self) -> Bool { lhs.id == rhs.id }
    }

    enum Load: Equatable, Sendable {
        enum Standing: Equatable, Sendable {
            case shown
            /// Its answer still counts, but the page no longer waits for it.
            case behind
        }

        case idle
        case reading(Token, Standing)
        case failed
    }

    enum Pick: Equatable, Sendable {
        case none
        case preparing(Token)
        case ready(Candidate)
        case unusable
    }

    enum Change: Equatable, Sendable {
        case none
        /// Cancelled before it is sent, an upload isn't. After that the Mac may
        /// have the photo, so its outcome is still taken, and only the
        /// candidate that went meanwhile is left out of it.
        case uploading(Token, isCancelled: Bool)
        /// A removal isn't the candidate's, so cancelling that leaves it alone.
        case removing(Token, isCancelled: Bool)
    }

    enum Event: Equatable, Sendable {
        /// The page closed, or the Mac or what this phone may do there changed.
        case reset

        case loadBegan
        case connectionLost
        case loadFailed(Token, String)
        case loadEnded(Token)

        case picked
        case prepared(Token, Data, UIImage)
        case prepareFailed(Token, String)
        case prepareCancelled(Token)
        case cancelled

        /// Asked for while it can't be done.
        case unavailable(String)
        case uploadBegan
        case removalBegan
        /// Stopped before anything was sent.
        case notSent(Token, String)
        case changeEnded(Token)

        /// The saved photo changed since the candidate was picked.
        case candidateOutdated(Token, String)
        case uploadSent(Token, AidenBotGeneratedAvatarUploadAttempt)
        case uploadLanded(AidenBotGeneratedAvatarUploadAttempt)
        case uploadUnconfirmed(AidenBotGeneratedAvatarUploadAttempt, String)
        case uploadSuperseded(AidenBotGeneratedAvatarUploadAttempt, String)
        case uploadRefused(AidenBotGeneratedAvatarUploadAttempt)

        case removalSent(Token, AidenBotGeneratedAvatarDeleteAttempt)
        case removed(Token, AidenBotGeneratedAvatarDeleteAttempt)
        case removalUnconfirmed(Token, AidenBotGeneratedAvatarDeleteAttempt, String)
        case removalSuperseded(Token, AidenBotGeneratedAvatarDeleteAttempt, String)
        case removalRefused(AidenBotGeneratedAvatarDeleteAttempt)
    }

    private(set) var load: Load = .idle
    private(set) var pick: Pick = .none
    private(set) var change: Change = .none
    private(set) var unansweredUpload: AidenBotGeneratedAvatarUploadAttempt?
    private(set) var unansweredRemoval: AidenBotGeneratedAvatarDeleteAttempt?
    private(set) var notice: String?
    private var lastToken: Token = 0

    var candidate: Candidate? {
        if case .ready(let candidate) = pick { return candidate }
        return nil
    }

    /// What the page waits for, or last learned.
    var phase: AidenBotGeneratedAvatarPhase {
        switch (change, load, pick) {
        case (.uploading, _, _): .uploading
        case (.removing, _, _): .reverting
        case (.none, .reading(_, .shown), _): .loading
        case (.none, _, .preparing): .normalizing
        case (.none, .failed, _), (.none, _, .unusable): .failed
        case (.none, _, .ready): .ready
        case (.none, _, .none): .idle
        }
    }

    var isBusy: Bool {
        switch phase {
        case .loading, .normalizing, .uploading, .reverting: true
        case .idle, .ready, .failed: false
        }
    }

    var readToken: Token? {
        if case .reading(let token, _) = load { return token }
        return nil
    }

    var preparingToken: Token? {
        if case .preparing(let token) = pick { return token }
        return nil
    }

    var changeToken: Token? {
        switch change {
        case .none: nil
        case .uploading(let token, _), .removing(let token, _): token
        }
    }

    /// Whether a change may still be sent.
    func takesChange(_ token: Token) -> Bool {
        switch change {
        case .uploading(token, isCancelled: false), .removing(token, _): true
        case .none, .uploading, .removing: false
        }
    }

    private var isCancelled: Bool {
        switch change {
        case .none: false
        case .uploading(_, let isCancelled), .removing(_, let isCancelled): isCancelled
        }
    }

    mutating func handle(_ event: Event) {
        switch event {
        case .reset:
            let token = lastToken
            self = Self()
            lastToken = token

        case .loadBegan:
            guard change == .none else { return refuse(event) }
            if load == .failed { notice = nil }
            load = .reading(next(), .shown)
            if pick == .unusable { pick = .none }
        case .connectionLost:
            stopWaitingForRead()
        case .loadFailed(let token, let message):
            guard readToken == token else { return }
            load = .failed
            notice = message
        case .loadEnded(let token):
            if readToken == token { load = .idle }

        case .picked:
            drop()
            pick = .preparing(next())
        case .prepared(let token, let bytes, let image):
            settle(token, as: .ready(Candidate(id: token, bytes: bytes, image: image)))
        case .prepareFailed(let token, let message):
            if settle(token, as: .unusable) { notice = message }
        case .prepareCancelled(let token):
            settle(token, as: .none)
        case .cancelled:
            drop()
            pick = .none

        case .unavailable(let message):
            notice = message
        case .uploadBegan:
            guard change == .none, candidate != nil else { return refuse(event) }
            dropRead()
            change = .uploading(next(), isCancelled: false)
        case .removalBegan:
            guard change == .none else { return refuse(event) }
            dropRead()
            change = .removing(next(), isCancelled: false)
        case .notSent(let token, let message):
            if takesChange(token) { notice = message }
        case .changeEnded(let token):
            guard changeToken == token else { return }
            if case .uploading(_, isCancelled: true) = change { unansweredUpload = nil }
            change = .none

        case .candidateOutdated(let token, let message):
            guard takesChange(token) else { return }
            pick = .none
            notice = message
        case .uploadSent(let token, let attempt):
            guard takesChange(token) else { return }
            guard case .uploading = change else { return refuse(event) }
            unansweredUpload = attempt
            notice = nil
        case .uploadLanded(let attempt):
            guard unansweredUpload == attempt else { return }
            unansweredUpload = nil
            unansweredRemoval = nil
            dropPick(saying: nil)
        case .uploadUnconfirmed(let attempt, let message):
            if unansweredUpload == attempt, !isCancelled { notice = message }
        case .uploadSuperseded(let attempt, let message):
            guard unansweredUpload == attempt else { return }
            unansweredUpload = nil
            dropPick(saying: message)
        case .uploadRefused(let attempt):
            if unansweredUpload == attempt { unansweredUpload = nil }

        case .removalSent(let token, let attempt):
            guard takesChange(token) else { return }
            guard case .removing = change else { return refuse(event) }
            unansweredRemoval = attempt
            notice = nil
        case .removed(let token, let attempt):
            guard takesChange(token), unansweredRemoval == attempt else { return }
            unansweredRemoval = nil
            unansweredUpload = nil
            dropPick(saying: nil)
        case .removalUnconfirmed(let token, let attempt, let message):
            if takesChange(token), unansweredRemoval == attempt { notice = message }
        case .removalSuperseded(let token, let attempt, let message):
            guard takesChange(token), unansweredRemoval == attempt else { return }
            unansweredRemoval = nil
            notice = message
        case .removalRefused(let attempt):
            if unansweredRemoval == attempt { unansweredRemoval = nil }
        }
    }

    /// A change reads the Bot itself, and an older read's answer could undo it.
    private mutating func dropRead() {
        if case .reading = load { load = .idle }
    }

    /// Another pick, or none, takes over from the last one and its upload. The
    /// saved photo is still read.
    private mutating func drop() {
        stopWaitingForRead()
        if load == .failed { load = .idle }
        switch change {
        case .uploading(let token, _):
            change = .uploading(token, isCancelled: true)
        case .removing(let token, _):
            change = .removing(token, isCancelled: true)
            unansweredUpload = nil
        case .none:
            unansweredUpload = nil
        }
        notice = nil
    }

    /// Ends the candidate a change was for, unless the person already has.
    private mutating func dropPick(saying message: String?) {
        guard !isCancelled else { return }
        pick = .none
        notice = message
    }

    @discardableResult
    private mutating func settle(_ token: Token, as settled: Pick) -> Bool {
        guard pick == .preparing(token) else { return false }
        pick = settled
        stopWaitingForRead()
        return true
    }

    private mutating func stopWaitingForRead() {
        if case .reading(let token, .shown) = load { load = .reading(token, .behind) }
    }

    private mutating func next() -> Token {
        lastToken += 1
        return lastToken
    }

    private func refuse(_ event: Event) {
        AidenMachineTrace.refused(event, in: phase, by: Self.self)
    }
}

@MainActor
@Observable
final class AidenBotGeneratedAvatarModel {
    let coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String
    private let cache: AidenBotCache
    private let onChanged: (AidenBotDetail) -> Void

    private(set) var phase: AidenBotGeneratedAvatarPhase = .idle
    private(set) var isBusy = false
    private(set) var authoritativeBot: AidenBotDetail?
    private(set) var currentImage: UIImage?
    private(set) var candidateImage: UIImage?
    private(set) var errorMessage: String?

    private var currentBytes: Data?
    private var capturedContext: AidenRemoteRequestContext?
    private var lastSessionIdentity: AidenBotGeneratedAvatarSessionIdentity?
    @ObservationIgnored private var photo = AidenBotGeneratedAvatarMachine()

    init(
        coordinator: AidenRemoteCoordinator,
        machine: String?,
        botID: String,
        cache: AidenBotCache = .shared,
        onChanged: @escaping (AidenBotDetail) -> Void = { _ in }
    ) {
        self.coordinator = coordinator
        self.machine = machine
        self.botID = botID
        self.cache = cache
        self.onChanged = onChanged
    }

    var sessionIdentity: AidenBotGeneratedAvatarSessionIdentity {
        AidenBotGeneratedAvatarSessionIdentity(coordinator: coordinator, machine: machine)
    }

    var hasCandidate: Bool { candidateImage != nil }
    var hasGeneratedAvatar: Bool { authoritativeBot?.avatar.asset != nil }

    var canUseCandidate: Bool {
        hasCandidate && canMutate && !isBusy
    }

    var canRevert: Bool {
        authoritativeBot?.avatar.asset != nil && canMutate && !isBusy
    }

    private var canMutate: Bool {
        guard coordinator.botConnectionState(on: machine) == .connected,
              coordinator.botInstallation(on: machine)?.canWriteBots == true,
              let context = capturedContext, coordinator.holds(context),
              authoritativeBot?.health == .ready else { return false }
        return true
    }

    private func send(_ event: AidenBotGeneratedAvatarMachine.Event) {
        photo.handle(event)
        if phase != photo.phase { phase = photo.phase }
        if isBusy != photo.isBusy { isBusy = photo.isBusy }
        if candidateImage !== photo.candidate?.image { candidateImage = photo.candidate?.image }
        if errorMessage != photo.notice { errorMessage = photo.notice }
    }

    /// Clears every in-memory raster before changing installation/pairing
    /// authority, then reloads only authenticated canonical bytes.
    func sessionDidChangeAndRefresh() async {
        let nextIdentity = sessionIdentity
        let authorityChanged = lastSessionIdentity.map {
            $0.instanceID != nextIdentity.instanceID
                || $0.deviceID != nextIdentity.deviceID
                || $0.capabilityRevision != nextIdentity.capabilityRevision
        } ?? true
        lastSessionIdentity = nextIdentity
        if authorityChanged {
            clearAllRasterState()
        }
        guard photo.changeToken == nil else { return }
        guard nextIdentity.connection == "connected" else {
            send(.connectionLost)
            return
        }
        if let attempt = photo.unansweredUpload, let candidate = photo.candidate {
            await reconcileUpload(attempt: attempt, candidate: candidate.bytes)
            return
        }
        send(.loadBegan)
        guard let read = photo.readToken else { return }
        let loadFailure = "Aiden couldn’t load this Bot photo. Reconnect and try again."
        guard let context = try? coordinator.botContext(on: machine), coordinator.holds(context) else {
            send(.loadFailed(read, loadFailure))
            return
        }
        capturedContext = context
        defer { send(.loadEnded(read)) }
        let isWanted = { @MainActor in self.photo.readToken == read && self.isCurrent(context) }
        do {
            let client = try coordinator.remoteClient(for: context)
            let detail = try await client.bot(id: botID)
            guard isWanted() else { return }
            authoritativeBot = detail
            try await loadCanonicalPhoto(
                detail: detail,
                client: client,
                context: context,
                isWanted: isWanted
            )
        } catch is CancellationError {
            return
        } catch {
            if coordinator.holds(context),
               await coordinator.handleCredentialRevocation(error, context: context) {
                clearAllRasterState()
                return
            }
            guard photo.readToken == read else { return }
            capturedContext = nil
            send(.loadFailed(read, loadFailure))
        }
    }

    /// The URL must be an app-owned copy of Image Playground's temporary
    /// result. It is removed on every exit path before the system session ends.
    func ingestCopiedCandidate(
        at url: URL,
        candidateStore: AidenBotImagePlaygroundCandidateStore = .init()
    ) async {
        defer { candidateStore.removeOwnedCandidate(at: url) }
        send(.picked)
        guard let pick = photo.preparingToken else { return }
        do {
            let resourceKeys: Set<URLResourceKey> = [
                .fileSizeKey, .isRegularFileKey, .isSymbolicLinkKey,
            ]
            let values = try url.resourceValues(forKeys: resourceKeys)
            guard values.isRegularFile == true,
                  values.isSymbolicLink != true,
                  let size = values.fileSize,
                  size > 0,
                  size <= AidenBotGeneratedAvatarNormalizer.maximumSourceBytes else {
                throw AidenBotGeneratedAvatarError.sourceTooLarge
            }
            let data = try Data(contentsOf: url, options: [.mappedIfSafe])
            let revalidated = try url.resourceValues(forKeys: resourceKeys)
            guard revalidated.isRegularFile == true,
                  revalidated.isSymbolicLink != true,
                  revalidated.fileSize == size,
                  data.count == size else {
                throw AidenBotGeneratedAvatarError.invalidImage
            }
            try await prepare(data, for: pick)
        } catch is CancellationError {
            send(.prepareCancelled(pick))
        } catch let error as AidenBotGeneratedAvatarError {
            send(.prepareFailed(pick, error.localizedDescription))
        } catch {
            send(.prepareFailed(pick, AidenBotGeneratedAvatarError.invalidImage.localizedDescription))
        }
    }

    func ingestCopiedCandidate(data: Data) async {
        send(.picked)
        guard let pick = photo.preparingToken else { return }
        do {
            try await prepare(data, for: pick)
        } catch is CancellationError {
            send(.prepareCancelled(pick))
        } catch let error as AidenBotGeneratedAvatarError {
            send(.prepareFailed(pick, error.localizedDescription))
        } catch {
            send(.prepareFailed(pick, AidenBotGeneratedAvatarError.invalidImage.localizedDescription))
        }
    }

    func cancelCandidate() {
        send(.cancelled)
    }

    func useCandidate() async {
        guard canUseCandidate, let context = capturedContext,
              let candidate = photo.candidate?.bytes else {
            send(.unavailable(AidenBotGeneratedAvatarError.unavailable.localizedDescription))
            return
        }
        let observedAssetRevision = authoritativeBot?.avatar.asset?.assetRevision
        send(.uploadBegan)
        guard let upload = photo.changeToken else { return }
        defer { send(.changeEnded(upload)) }
        let isWanted = { @MainActor in self.photo.takesChange(upload) && self.isCurrent(context) }
        let digest = SHA256.hash(data: candidate)
        var sentAttempt: AidenBotGeneratedAvatarUploadAttempt?
        do {
            let client = try coordinator.remoteClient(for: context)
            let attempt: AidenBotGeneratedAvatarUploadAttempt
            if let retained = photo.unansweredUpload,
               retained.context == context,
               retained.botID == botID,
               retained.candidateDigest == digest {
                // Reconcile before replaying an ambiguous request. If no
                // authoritative change is visible, the same exact key and
                // revision are safe to retry; a fresh key is never substituted.
                await reconcileUpload(attempt: retained, candidate: candidate)
                guard isUnanswered(retained), isWanted(),
                      authoritativeBot.map(aidenBotAvatarExpectedRevision)
                        == retained.expectedRevision else { return }
                attempt = retained
            } else {
                let fresh = try await refreshAuthoritativeBeforeMutation(
                    client: client,
                    context: context,
                    isWanted: isWanted
                )
                guard fresh.health == .ready, isWanted() else {
                    throw AidenBotGeneratedAvatarError.unavailable
                }
                guard fresh.avatar.asset?.assetRevision == observedAssetRevision else {
                    send(.candidateOutdated(upload, "The Bot photo changed on your paired computer. Review it before choosing a new image."))
                    return
                }
                attempt = .init(
                    context: context,
                    botID: botID,
                    expectedRevision: aidenBotAvatarExpectedRevision(fresh),
                    candidateDigest: digest,
                    idempotencyKey: UUID()
                )
            }
            send(.uploadSent(upload, attempt))
            sentAttempt = attempt
            let body = try AidenBotAvatarUpload(
                mimeType: .png,
                data: candidate.base64EncodedString()
            )
            let asset = try await client.putBotAvatar(
                botId: botID,
                revision: attempt.expectedRevision,
                upload: body,
                idempotencyKey: attempt.idempotencyKey
            )
            try await finishUpload(
                attempt: attempt,
                expectedAsset: asset,
                candidate: candidate,
                client: client
            )
        } catch is CancellationError {
            if let sentAttempt {
                await reconcileUpload(attempt: sentAttempt, candidate: candidate)
            }
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: context) {
                clearAllRasterState()
                return
            }
            if let sentAttempt {
                await reconcileUpload(attempt: sentAttempt, candidate: candidate)
                if !aidenBotAvatarMutationFailureIsAmbiguous(error) {
                    send(.uploadRefused(sentAttempt))
                }
            } else if isCurrent(context) {
                send(.notSent(upload, "Aiden refreshed this Bot before saving. Review the current photo, then try again."))
            }
        }
    }

    func revertToSemanticAvatar() async {
        guard canRevert, let context = capturedContext else {
            send(.unavailable(AidenBotGeneratedAvatarError.unavailable.localizedDescription))
            return
        }
        let observedAssetRevision = authoritativeBot?.avatar.asset?.assetRevision
        send(.removalBegan)
        guard let removal = photo.changeToken else { return }
        defer { send(.changeEnded(removal)) }
        let isWanted = { @MainActor in self.photo.takesChange(removal) && self.isCurrent(context) }
        var sentAttempt: AidenBotGeneratedAvatarDeleteAttempt?
        do {
            let client = try coordinator.remoteClient(for: context)
            let attempt: AidenBotGeneratedAvatarDeleteAttempt
            if let retained = photo.unansweredRemoval, retained.context == context {
                await reconcileRevert(attempt: retained, removal: removal)
                guard photo.unansweredRemoval == retained, isWanted(),
                      authoritativeBot.map(aidenBotAvatarExpectedRevision)
                        == retained.expectedRevision else { return }
                attempt = retained
            } else {
                let fresh = try await refreshAuthoritativeBeforeMutation(
                    client: client,
                    context: context,
                    isWanted: isWanted
                )
                guard fresh.health == .ready, fresh.avatar.asset != nil, isWanted() else {
                    throw AidenBotGeneratedAvatarError.unavailable
                }
                guard fresh.avatar.asset?.assetRevision == observedAssetRevision else {
                    send(.notSent(removal, "The Bot photo changed on your paired computer. Review it before removing it."))
                    return
                }
                attempt = .init(
                    context: context,
                    botID: botID,
                    expectedRevision: aidenBotAvatarExpectedRevision(fresh)
                )
            }
            send(.removalSent(removal, attempt))
            sentAttempt = attempt
            let canonical = try await client.deleteBotAvatar(
                botId: botID,
                revision: attempt.expectedRevision
            )
            guard canonical.avatar.asset == nil else {
                throw AidenRemoteClientError.invalidResponse
            }
            await finishRevert(canonical, attempt: attempt, removal: removal)
        } catch is CancellationError {
            if let sentAttempt {
                await reconcileRevert(attempt: sentAttempt, removal: removal)
            }
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: context) {
                clearAllRasterState()
                return
            }
            if let sentAttempt {
                await reconcileRevert(attempt: sentAttempt, removal: removal)
                if !aidenBotAvatarMutationFailureIsAmbiguous(error) {
                    send(.removalRefused(sentAttempt))
                }
            } else if isCurrent(context) {
                send(.notSent(removal, "Aiden refreshed this Bot before changing its photo. Review it, then try again."))
            }
        }
    }

    func clearForDismissal() {
        clearAllRasterState()
    }

    private func prepare(_ data: Data, for pick: AidenBotGeneratedAvatarMachine.Token) async throws {
        let normalized = try await Task.detached(priority: .userInitiated) {
            try AidenBotGeneratedAvatarNormalizer.normalize(data)
        }.value
        try Task.checkCancellation()
        guard let image = UIImage(data: normalized) else { throw AidenBotGeneratedAvatarError.invalidImage }
        send(.prepared(pick, normalized, image))
    }

    private func finishUpload(
        attempt: AidenBotGeneratedAvatarUploadAttempt,
        expectedAsset: AidenBotAvatarAsset,
        candidate: Data,
        client: AidenRemoteClient
    ) async throws {
        let detail = try await client.bot(id: botID)
        guard detail.avatar.asset == expectedAsset else {
            throw AidenRemoteClientError.invalidResponse
        }
        let content = try await client.botAvatar(
            botId: botID,
            assetRevision: expectedAsset.assetRevision
        )
        guard expectedAsset.byteSize == content.data.count,
              AidenBotGeneratedAvatarNormalizer.representsSameImage(candidate, content.data),
              isUnanswered(attempt) else {
            throw AidenRemoteClientError.invalidResponse
        }
        await publishCanonical(detail: detail, content: content, context: attempt.context)
        guard isUnanswered(attempt) else { return }
        send(.uploadLanded(attempt))
        onChanged(detail)
    }

    private func reconcileUpload(
        attempt: AidenBotGeneratedAvatarUploadAttempt,
        candidate: Data
    ) async {
        guard isUnanswered(attempt) else { return }
        do {
            let client = try coordinator.remoteClient(for: attempt.context)
            let detail = try await client.bot(id: botID)
            guard isUnanswered(attempt) else { return }
            if let asset = detail.avatar.asset {
                let content = try await client.botAvatar(
                    botId: botID,
                    assetRevision: asset.assetRevision
                )
                guard isUnanswered(attempt) else { return }
                if AidenBotGeneratedAvatarNormalizer.representsSameImage(candidate, content.data) {
                    await publishCanonical(detail: detail, content: content, context: attempt.context)
                    guard isUnanswered(attempt) else { return }
                    send(.uploadLanded(attempt))
                    onChanged(detail)
                    return
                }
                await publishCanonical(detail: detail, content: content, context: attempt.context)
            } else {
                authoritativeBot = detail
                currentBytes = nil
                currentImage = nil
            }
            if aidenBotAvatarExpectedRevision(detail) == attempt.expectedRevision {
                // No authoritative change is visible. Keep the exact request
                // identity so a deliberate retry reuses the same key.
                send(.uploadUnconfirmed(attempt, "Aiden couldn’t confirm whether the photo was saved. Try again to safely check the same upload."))
            } else {
                send(.uploadSuperseded(attempt, "The Bot photo changed on your paired computer. Review the current photo before replacing it."))
            }
        } catch is CancellationError {
            if isUnanswered(attempt) {
                send(.uploadUnconfirmed(attempt, "Aiden couldn’t finish checking the Bot photo. Try again safely."))
            }
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: attempt.context) {
                clearAllRasterState()
                return
            }
            guard isUnanswered(attempt) else { return }
            send(.uploadUnconfirmed(attempt, "Aiden couldn’t verify which photo reached your paired computer. Reconnect, then retry this same upload."))
        }
    }

    private func finishRevert(
        _ detail: AidenBotDetail,
        attempt: AidenBotGeneratedAvatarDeleteAttempt,
        removal: AidenBotGeneratedAvatarMachine.Token
    ) async {
        guard isUnanswered(attempt, by: removal) else { return }
        await removeCachedPhoto(context: attempt.context)
        guard isUnanswered(attempt, by: removal) else { return }
        authoritativeBot = detail
        currentBytes = nil
        currentImage = nil
        send(.removed(removal, attempt))
        onChanged(detail)
    }

    private func reconcileRevert(
        attempt: AidenBotGeneratedAvatarDeleteAttempt,
        removal: AidenBotGeneratedAvatarMachine.Token
    ) async {
        guard isUnanswered(attempt, by: removal) else { return }
        do {
            let client = try coordinator.remoteClient(for: attempt.context)
            let detail = try await client.bot(id: botID)
            guard isUnanswered(attempt, by: removal) else { return }
            if detail.avatar.asset == nil {
                await finishRevert(detail, attempt: attempt, removal: removal)
                return
            }
            authoritativeBot = detail
            if let asset = detail.avatar.asset {
                let content = try await client.botAvatar(
                    botId: botID,
                    assetRevision: asset.assetRevision
                )
                guard isUnanswered(attempt, by: removal) else { return }
                await publishCanonical(detail: detail, content: content, context: attempt.context)
            }
            if aidenBotAvatarExpectedRevision(detail) == attempt.expectedRevision {
                send(.removalUnconfirmed(removal, attempt, "Aiden couldn’t confirm the change. Try again to safely return to the semantic avatar."))
            } else {
                send(.removalSuperseded(removal, attempt, "The Bot photo changed on your paired computer. Review it before trying again."))
            }
        } catch is CancellationError {
            if isUnanswered(attempt, by: removal) {
                send(.removalUnconfirmed(removal, attempt, "Aiden couldn’t finish checking the Bot photo. Try again safely."))
            }
        } catch {
            if await coordinator.handleCredentialRevocation(error, context: attempt.context) {
                clearAllRasterState()
                return
            }
            guard isUnanswered(attempt, by: removal) else { return }
            send(.removalUnconfirmed(removal, attempt, "Aiden couldn’t verify the Bot photo. Reconnect before trying again."))
        }
    }

    private func loadCanonicalPhoto(
        detail: AidenBotDetail,
        client: AidenRemoteClient,
        context: AidenRemoteRequestContext,
        isWanted: @escaping @MainActor () -> Bool
    ) async throws {
        guard let asset = detail.avatar.asset else {
            currentBytes = nil
            currentImage = nil
            return
        }
        if let cached = await cache.avatar(
            instanceId: context.instanceId,
            deviceId: context.deviceId,
            botId: botID,
            assetRevision: asset.assetRevision
        ), isWanted(),
           let image = UIImage(data: cached) {
            currentBytes = cached
            currentImage = image
            return
        }
        let content = try await client.botAvatar(botId: botID, assetRevision: asset.assetRevision)
        guard content.assetRevision == asset.assetRevision,
              isWanted() else {
            throw AidenRemoteClientError.invalidResponse
        }
        await publishCanonical(
            detail: detail,
            content: content,
            context: context,
            isWanted: isWanted
        )
    }

    private func refreshAuthoritativeBeforeMutation(
        client: AidenRemoteClient,
        context: AidenRemoteRequestContext,
        isWanted: @escaping @MainActor () -> Bool
    ) async throws -> AidenBotDetail {
        let detail = try await client.bot(id: botID)
        guard isWanted() else {
            throw AidenRemoteClientError.installationChanged
        }
        let previousAssetRevision = authoritativeBot?.avatar.asset?.assetRevision
        authoritativeBot = detail
        if detail.avatar.asset?.assetRevision != previousAssetRevision {
            if detail.avatar.asset == nil {
                await removeCachedPhoto(context: context)
                guard isWanted() else {
                    throw AidenRemoteClientError.installationChanged
                }
                currentBytes = nil
                currentImage = nil
            } else {
                try await loadCanonicalPhoto(
                    detail: detail,
                    client: client,
                    context: context,
                    isWanted: isWanted
                )
            }
        }
        guard isWanted() else {
            throw AidenRemoteClientError.installationChanged
        }
        return detail
    }

    private func publishCanonical(
        detail: AidenBotDetail,
        content: AidenBotAvatarContent,
        context: AidenRemoteRequestContext,
        isWanted: @MainActor () -> Bool = { true }
    ) async {
        guard coordinator.holds(context), detail.id == botID,
              detail.avatar.asset?.assetRevision == content.assetRevision,
              detail.avatar.asset?.byteSize == content.data.count,
              isWanted(),
              let image = UIImage(data: content.data) else { return }
        authoritativeBot = detail
        currentBytes = content.data
        currentImage = image
        _ = await coordinator.withRetainedInstallationData(for: context) {
            _ = try? await cache.storeAvatar(
                content,
                botId: botID,
                instanceId: context.instanceId,
                deviceId: context.deviceId
            )
        }
    }

    private func removeCachedPhoto(context: AidenRemoteRequestContext) async {
        _ = await coordinator.withRetainedInstallationData(for: context) {
            await cache.removeAvatars(
                instanceId: context.instanceId,
                deviceId: context.deviceId,
                botId: botID
            )
        }
    }

    private func isCurrent(_ context: AidenRemoteRequestContext) -> Bool {
        capturedContext == context && coordinator.holds(context)
    }

    private func isUnanswered(_ attempt: AidenBotGeneratedAvatarUploadAttempt) -> Bool {
        photo.unansweredUpload == attempt && isCurrent(attempt.context)
    }

    private func isUnanswered(
        _ attempt: AidenBotGeneratedAvatarDeleteAttempt,
        by removal: AidenBotGeneratedAvatarMachine.Token
    ) -> Bool {
        photo.takesChange(removal) && photo.unansweredRemoval == attempt && isCurrent(attempt.context)
    }

    private func clearAllRasterState() {
        authoritativeBot = nil
        currentBytes = nil
        currentImage = nil
        capturedContext = nil
        send(.reset)
    }
}

private struct AidenBotCanonicalAvatarLoadIdentity: Equatable {
    let instanceID: String?
    let deviceID: String?
    let botID: String
    let assetRevision: String?
    let connection: String

    @MainActor
    init(coordinator: AidenRemoteCoordinator, machine: String?, botID: String, assetRevision: String?) {
        let session = AidenBotGeneratedAvatarSessionIdentity(coordinator: coordinator, machine: machine)
        instanceID = session.instanceID
        deviceID = session.deviceID
        self.botID = botID
        self.assetRevision = assetRevision
        connection = session.connection
    }
}

struct AidenBotCanonicalAvatarCacheKey: Hashable {
    let instanceID: String
    let deviceID: String
    let botID: String
    let assetRevision: String
}

/// Keeps already-decoded canonical photos stable across SwiftUI view
/// reconstruction. The immutable asset revision is part of the key, so an
/// avatar changes only when the Mac publishes a new canonical revision.
@MainActor
private final class AidenBotCanonicalAvatarMemoryCache {
    static let shared = AidenBotCanonicalAvatarMemoryCache()

    private let maximumCount = 64
    private var images: [AidenBotCanonicalAvatarCacheKey: UIImage] = [:]
    private var recency: [AidenBotCanonicalAvatarCacheKey] = []

    func image(for key: AidenBotCanonicalAvatarCacheKey) -> UIImage? {
        guard let image = images[key] else { return nil }
        touch(key)
        return image
    }

    func insert(_ image: UIImage, for key: AidenBotCanonicalAvatarCacheKey) {
        images[key] = image
        touch(key)
        while recency.count > maximumCount, let oldest = recency.first {
            recency.removeFirst()
            images.removeValue(forKey: oldest)
        }
    }

    private func touch(_ key: AidenBotCanonicalAvatarCacheKey) {
        recency.removeAll { $0 == key }
        recency.append(key)
    }
}

/// Drop-in avatar renderer for Bot home/profile/chat rows. It paints the
/// semantic identity immediately, then overlays only canonical bytes scoped to
/// the exact installation, pairing device, Bot, and immutable asset revision.
struct AidenBotCanonicalAvatarView: View {
    @Bindable var coordinator: AidenRemoteCoordinator
    /// The Bot's own machine; nil follows the selected one.
    let machine: String?
    let botID: String
    let avatar: AidenBotAvatarView
    let name: String
    let size: CGFloat
    var isDecorative = true
    /// The Bot is in a running turn. A photo can't play it, so it wears a
    /// glance mark; a sprite shows the turn through `state` instead.
    var working = false
    /// The sprite's live state, where the caller knows it (the Bot's chat
    /// header, a Bots list row). Nil leaves a resting avatar still.
    var state: AidenBotAvatarState?

    @Environment(\.aidenPalette) private var palette
    @State private var canonicalImage: UIImage?
    @State private var loadedCacheKey: AidenBotCanonicalAvatarCacheKey?

    private var loadIdentity: AidenBotCanonicalAvatarLoadIdentity {
        AidenBotCanonicalAvatarLoadIdentity(
            coordinator: coordinator,
            machine: machine,
            botID: botID,
            assetRevision: avatar.asset?.assetRevision
        )
    }

    var body: some View {
        ZStack {
            AidenBotSemanticAvatarView(
                avatar: avatar.semantic,
                name: name,
                size: size,
                isDecorative: isDecorative,
                // Under a photo the sprite stays still: nothing would see it move.
                state: canonicalImage == nil ? state : nil
            )
            if let canonicalImage {
                Image(uiImage: canonicalImage)
                    .resizable()
                    .scaledToFill()
                    .frame(width: size, height: size)
                    .clipShape(Circle())
                    .accessibilityHidden(isDecorative)
                    .accessibilityLabel(isDecorative ? "" : "\(name) Bot photo")
            }
            // A photo can't move: a small glance mark in its still pose says the
            // Bot is working (R19). A sprite needs none: even under Reduce Motion
            // or Low Power its still pose shows the state.
            if Self.photoShowsActivityMark(working: working, state: state), canonicalImage != nil {
                AidenActivityMark(mark: .glance, size: size * 0.32, color: palette.foreground)
                    .padding(size * 0.04)
                    .background(palette.canvas, in: Circle())
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
            }
        }
        .frame(width: size, height: size)
        .task(id: loadIdentity) {
            await loadCanonicalImage(expected: loadIdentity)
        }
    }

    /// Whether a loaded photo wears the glance mark: in a running turn, as the
    /// caller says through `working` or a settled active `state` (the chat
    /// header passes only the state). Idle, done and error stay unmarked.
    static func photoShowsActivityMark(working: Bool, state: AidenBotAvatarState?) -> Bool {
        working || state?.isWorking == true
    }

    @MainActor
    private func loadCanonicalImage(expected: AidenBotCanonicalAvatarLoadIdentity) async {
        guard let asset = avatar.asset,
              let instanceID = expected.instanceID,
              let deviceID = expected.deviceID else {
            canonicalImage = nil
            loadedCacheKey = nil
            return
        }
        let cacheKey = AidenBotCanonicalAvatarCacheKey(
            instanceID: instanceID,
            deviceID: deviceID,
            botID: botID,
            assetRevision: asset.assetRevision
        )
        if loadedCacheKey == cacheKey, canonicalImage != nil { return }
        if let cachedImage = AidenBotCanonicalAvatarMemoryCache.shared.image(for: cacheKey) {
            canonicalImage = cachedImage
            loadedCacheKey = cacheKey
            return
        }
        if loadedCacheKey != cacheKey {
            canonicalImage = nil
            loadedCacheKey = nil
        }
        if let cached = await AidenBotCache.shared.avatar(
            instanceId: instanceID,
            deviceId: deviceID,
            botId: botID,
            assetRevision: asset.assetRevision
        ), loadIdentity == expected, !Task.isCancelled,
           let image = UIImage(data: cached) {
            AidenBotCanonicalAvatarMemoryCache.shared.insert(image, for: cacheKey)
            canonicalImage = image
            loadedCacheKey = cacheKey
            return
        }
        guard expected.connection == "connected" else { return }
        var context: AidenRemoteRequestContext?
        do {
            let captured = try machine == nil
                ? coordinator.requestContext(for: instanceID)
                : coordinator.ownerContext(for: instanceID)
            context = captured
            guard captured.deviceId == deviceID, coordinator.holds(captured) else { return }
            let content = try await coordinator.remoteClient(for: captured).botAvatar(
                botId: botID,
                assetRevision: asset.assetRevision
            )
            guard content.assetRevision == asset.assetRevision,
                  content.data.count == asset.byteSize,
                  coordinator.holds(captured), loadIdentity == expected,
                  !Task.isCancelled, let image = UIImage(data: content.data) else { return }
            AidenBotCanonicalAvatarMemoryCache.shared.insert(image, for: cacheKey)
            canonicalImage = image
            loadedCacheKey = cacheKey
            _ = await coordinator.withRetainedInstallationData(for: captured) {
                _ = try? await AidenBotCache.shared.storeAvatar(
                    content,
                    botId: botID,
                    instanceId: instanceID,
                    deviceId: deviceID
                )
            }
            guard coordinator.holds(captured), loadIdentity == expected else {
                canonicalImage = nil
                loadedCacheKey = nil
                return
            }
        } catch is CancellationError {
            return
        } catch {
            if let context, coordinator.holds(context) {
                _ = await coordinator.handleCredentialRevocation(error, context: context)
            }
            guard loadIdentity == expected else { return }
            canonicalImage = nil
            loadedCacheKey = nil
        }
    }
}
