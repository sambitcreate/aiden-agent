#if DEBUG
    import Foundation
    import Synchronization

    // Fake machines for the real shell. Nothing here is compiled into Release.
    //
    // Every request goes to `https://<instanceId>.demo.invalid/api/aiden/v1/...`.
    // One `URLProtocol` serves all of them and reads the machine from the host, so a
    // test can ask "who was called" and make one machine slow, broken or offline.
    // Responder paths are relative to the API root (`/server`, `/chat-summaries`).
    //
    // The coordinator built here never touches the person's Keychain, paired
    // installations, or on-disk caches. It uses an in-memory Keychain and caches
    // rooted in a fresh temporary directory.

    /// A launch scenario, chosen with `-AidenDemoScenario <rawValue>`.
    enum AidenDemoScenario: String, CaseIterable {
        case one, four, empty, busy
        case offlineMix = "offline-mix"
        case oldHost = "old-host"
        /// Two machines that answer for every screen: two Bots (one running), an
        /// archived workspace, usage, scheduled tasks, Bot memory and git.
        case full
        /// `full`'s two Macs plus an asleep server, a Bot computer that is off,
        /// and four more Bots (`AidenDemoFleet`).
        case fleet

        static let launchArgument = "-AidenDemoScenario"

        /// The scenario named in launch arguments, or nil when the flag is absent.
        /// A flag with a missing or unknown name stops the launch: a typo must not
        /// quietly open the app against the person's real machines.
        static func requested(in arguments: [String]) -> AidenDemoScenario? {
            guard let flag = arguments.firstIndex(of: launchArgument) else { return nil }
            guard arguments.indices.contains(flag + 1),
                let scenario = AidenDemoScenario(rawValue: arguments[flag + 1])
            else {
                preconditionFailure(
                    "\(launchArgument) needs one of: \(allCases.map(\.rawValue).joined(separator: ", "))"
                )
            }
            return scenario
        }
    }

    /// Answers every request the demo clients make. Register answers with `reply`,
    /// `stream`, `fail` and `hold`; an unregistered path is a 404, so no endpoint is invented.
    /// The last registration for a machine, method and path wins.
    final class AidenDemoResponder: @unchecked Sendable {
        /// Host-name suffix that marks a request as one of ours.
        static let hostSuffix = ".demo.invalid"
        static let apiRoot = "/api/aiden/v1"
        fileprivate static let routeHeader = "X-Aiden-Demo-Responder"
        /// Marks a request from `probeSession`.
        private static let probeHeader = "X-Aiden-Demo-Probe"

        /// One answer: the response, its body, and whether the body is complete.
        /// An unfinished answer leaves the connection open, the way an event
        /// stream stays open after its first frame.
        fileprivate struct Answer: Sendable {
            let response: HTTPURLResponse
            let data: Data
            var finishes = true
        }

        private enum Outcome {
            case reply(status: Int, json: Data)
            /// A body sent at once, then a connection left open until the client ends it.
            case stream(status: Int, body: @Sendable () -> Data)
            /// An answer that depends on the request, such as a search.
            case computed(status: Int, json: @Sendable (URL) -> Data)
            /// An answer that reads the request's body, such as a turn.
            case answered(status: Int, json: @Sendable (URL, Data) -> Data)
            /// An answer whose status depends on the request too: its URL, its
            /// body (nil when it has none) and its `Idempotency-Key` (a retried edit).
            case keyed(@Sendable (_ url: URL, _ body: Data?, _ idempotencyKey: String?) -> (status: Int, json: Data))
            /// A `text/html` document built from the request's URL, such as a
            /// page drawn for the phone's scheme and theme.
            case html(status: Int, body: @Sendable (URL) -> Data)
            case failure(URLError.Code)
        }

        private struct Route: Hashable {
            let instanceId: String
            /// `*` matches every method.
            let method: String
            /// `*` matches every path.
            let path: String
            /// Nil matches every query string.
            var query: String? = nil
        }

        private struct HoldKey: Hashable {
            let instanceId: String
            let path: String
            var query: String?
        }

        private final class Hold {
            var isReleased = false
            /// Keys into `parked`, oldest first.
            var tickets: [UUID] = []
        }

        private let lock = NSLock()
        private var outcomes: [Route: Outcome] = [:]
        private var delays: [HoldKey: @Sendable () -> TimeInterval] = [:]
        private var holds: [HoldKey: Hold] = [:]
        /// Requests waiting on a hold. A request the client cancels leaves at once,
        /// so a stream the app opens again and again never piles up here.
        private var parked: [UUID: () -> Void] = [:]
        /// Parks only the interactive client's requests, the way a session that
        /// waits for connectivity does with no network.
        private var interactiveHolds: [HoldKey: Hold] = [:]
        /// Fails only the probe client's requests, the way one that doesn't wait does.
        private var probeFailures: [String: URLError.Code] = [:]
        private var log: [String: [String]] = [:]
        private var keyLog: [String: [String]] = [:]
        /// `"METHOD /path If-Match"` for every request that carried a revision.
        private var ifMatchLog: [String: [String]] = [:]
        /// Every `If-Match` revision, by machine and path, oldest first.
        private var revisionLog: [String: [String: [String]]] = [:]
        /// Every POST body, by machine and path, oldest first.
        private var bodyLog: [String: [String: [Data]]] = [:]
        private var patchLog: [String: [String: [Data]]] = [:]
        private let token = UUID().uuidString

        /// Pass this to clients. Its requests never leave the process.
        let session: URLSession
        /// Pass this to probe clients (connect checks and Inbox polling). Its
        /// requests get the same answers as `session`'s, except where
        /// `failProbes` or `holdInteractive` tells the two apart.
        let probeSession: URLSession

        init() {
            session = URLSession(configuration: Self.configuration(token: token, probe: false))
            probeSession = URLSession(configuration: Self.configuration(token: token, probe: true))
            AidenDemoURLProtocol.register(self, token: token)
        }

        private static func configuration(token: String, probe: Bool) -> URLSessionConfiguration {
            let configuration = URLSessionConfiguration.ephemeral
            configuration.protocolClasses = [AidenDemoURLProtocol.self]
            // The protocol finds its responder through this header, so every test
            // can own a responder even though machine ids repeat between them.
            var headers = [routeHeader: token]
            if probe { headers[probeHeader] = "1" }
            configuration.httpAdditionalHeaders = headers
            return configuration
        }

        deinit {
            session.invalidateAndCancel()
            probeSession.invalidateAndCancel()
            AidenDemoURLProtocol.unregister(token: token)
        }

        /// `query` answers one exact query string, such as one page of a list, ahead
        /// of the path's other answers.
        func reply(
            instanceId: String, method: String = "GET", path: String, query: String? = nil, status: Int, json: Data
        ) {
            lock.lock()
            defer { lock.unlock() }
            // Only this method's answer is replaced; other methods on the path stay.
            outcomes[Route(instanceId: instanceId, method: method, path: path, query: query)] = .reply(
                status: status, json: json)
        }

        /// Answers `path` from the request's URL, for a route that reads a query.
        func reply(
            instanceId: String,
            method: String = "GET",
            path: String,
            status: Int,
            json: @escaping @Sendable (URL) -> Data
        ) {
            lock.lock()
            defer { lock.unlock() }
            outcomes[Route(instanceId: instanceId, method: method, path: path)] = .computed(status: status, json: json)
        }

        /// Answers `path` from the whole request, for a route whose answer, status
        /// included, depends on what was sent.
        func reply(
            instanceId: String,
            method: String = "GET",
            path: String,
            answering answer: @escaping @Sendable (_ url: URL, _ body: Data?) -> (status: Int, json: Data)
        ) {
            reply(instanceId: instanceId, method: method, path: path) { url, body, _ in answer(url, body) }
        }

        /// Answers `path` from the whole request and its `Idempotency-Key`, for a
        /// route that replays a retried request's first answer.
        func reply(
            instanceId: String,
            method: String = "GET",
            path: String,
            answeringKeyed answer:
                @escaping @Sendable (_ url: URL, _ body: Data?, _ idempotencyKey: String?) -> (status: Int, json: Data)
        ) {
            lock.lock()
            defer { lock.unlock() }
            outcomes[Route(instanceId: instanceId, method: method, path: path)] = .keyed(answer)
        }

        /// Answers `path` with a `text/html` document built from the request's URL.
        func replyHTML(instanceId: String, path: String, status: Int = 200, html: @escaping @Sendable (URL) -> String) {
            lock.lock()
            defer { lock.unlock() }
            outcomes[Route(instanceId: instanceId, method: "GET", path: path)] = .html(status: status) {
                Data(html($0).utf8)
            }
        }

        /// Answers `path` with `body`, then keeps the connection open until the
        /// client cancels it, like the Mac's event streams after their first frame.
        func stream(instanceId: String, path: String, status: Int = 200, body: @escaping @Sendable () -> Data) {
            lock.lock()
            defer { lock.unlock() }
            outcomes[Route(instanceId: instanceId, method: "GET", path: path)] = .stream(status: status, body: body)
        }

        /// Answers `path` from the request's URL and body.
        func reply(
            instanceId: String,
            method: String,
            path: String,
            status: Int,
            answer: @escaping @Sendable (URL, Data) -> Data
        ) {
            lock.lock()
            defer { lock.unlock() }
            outcomes[Route(instanceId: instanceId, method: method, path: path)] = .answered(
                status: status, json: answer)
        }

        /// Fails every method on `path` with a transport error. `path: "*"` takes the
        /// whole machine offline and replaces its earlier answers.
        func fail(instanceId: String, path: String, code: URLError.Code) {
            lock.lock()
            defer { lock.unlock() }
            clearLocked(instanceId: instanceId, path: path)
            outcomes[Route(instanceId: instanceId, method: "*", path: path)] = .failure(code)
        }

        /// Parks requests to `path` until the returned closure is called. Requests
        /// that arrive after the release are answered at once. `query` parks only
        /// one exact query string, such as one page of a list.
        func hold(instanceId: String, path: String, query: String? = nil) -> @Sendable () -> Void {
            let hold = Hold()
            lock.lock()
            holds[HoldKey(instanceId: instanceId, path: path, query: query)] = hold
            lock.unlock()
            return { [weak self] in self?.release(hold) }
        }

        /// A machine with no network as each client meets it: the probe client's
        /// requests fail at once with `code`, and the interactive client's to the
        /// paths in `parking` wait until the returned closure is called.
        func dropNetwork(instanceId: String, code: URLError.Code, parking paths: [String]) -> @Sendable () -> Void {
            let hold = Hold()
            lock.lock()
            probeFailures[instanceId] = code
            for path in paths { interactiveHolds[HoldKey(instanceId: instanceId, path: path)] = hold }
            lock.unlock()
            return { [weak self] in self?.release(hold) }
        }

        private func release(_ hold: Hold) {
            lock.lock()
            hold.isReleased = true
            let waiting = hold.tickets.compactMap { parked.removeValue(forKey: $0) }
            hold.tickets = []
            lock.unlock()
            waiting.forEach { $0() }
        }

        private func unpark(_ ticket: UUID) {
            lock.lock()
            parked[ticket] = nil
            lock.unlock()
        }

        /// Answers each request to `path` once `wait` has passed, which it works
        /// out when the request arrives.
        func delay(instanceId: String, path: String, by wait: @escaping @Sendable () -> TimeInterval) {
            lock.lock()
            defer { lock.unlock() }
            delays[HoldKey(instanceId: instanceId, path: path)] = wait
        }

        /// `"METHOD /path"` for every request the machine received, oldest first.
        /// Query strings are left out so assertions do not depend on page size.
        func requests(instanceId: String) -> [String] {
            lock.lock()
            defer { lock.unlock() }
            return log[instanceId] ?? []
        }

        /// Every body POSTed to `path` on the machine, oldest first.
        func postBodies(instanceId: String, path: String) -> [Data] {
            lock.lock()
            defer { lock.unlock() }
            return bodyLog[instanceId]?[path] ?? []
        }

        /// Every body PATCHed to `path` on the machine, oldest first.
        func patchBodies(instanceId: String, path: String) -> [Data] {
            lock.lock()
            defer { lock.unlock() }
            return patchLog[instanceId]?[path] ?? []
        }

        /// Every `Idempotency-Key` the machine was sent, oldest first.
        func idempotencyKeys(instanceId: String) -> [String] {
            lock.lock()
            defer { lock.unlock() }
            return keyLog[instanceId] ?? []
        }

        /// `"METHOD /path If-Match"` for every request that carried a revision,
        /// oldest first.
        func revisionsSent(instanceId: String) -> [String] {
            lock.lock()
            defer { lock.unlock() }
            return ifMatchLog[instanceId] ?? []
        }

        /// Every `If-Match` revision sent to `path` on the machine, oldest first.
        func revisions(instanceId: String, path: String) -> [String] {
            lock.lock()
            defer { lock.unlock() }
            return revisionLog[instanceId]?[path] ?? []
        }

        /// Answers `request` through `deliver`. Returns a closure that forgets the
        /// request if it is still waiting on a hold, for when the client cancels it.
        @discardableResult
        fileprivate func handle(
            _ request: URLRequest,
            deliver: @escaping @Sendable (Result<Answer, URLError>) -> Void
        ) -> @Sendable () -> Void {
            guard let url = request.url, let host = url.host, host.hasSuffix(Self.hostSuffix) else {
                deliver(.failure(URLError(.badURL)))
                return {}
            }
            let instanceId = String(host.dropLast(Self.hostSuffix.count))
            let method = request.httpMethod ?? "GET"
            let path = url.path.hasPrefix(Self.apiRoot) ? String(url.path.dropFirst(Self.apiRoot.count)) : url.path
            // Read once: a `URLProtocol` may only see the body as a stream.
            let body = Self.body(of: request)

            lock.lock()
            log[instanceId, default: []].append("\(method) \(path)")
            if method == "POST" {
                bodyLog[instanceId, default: [:]][path, default: []].append(body)
            } else if method == "PATCH" {
                patchLog[instanceId, default: [:]][path, default: []].append(body)
            }
            let idempotencyKey = request.value(forHTTPHeaderField: "Idempotency-Key")
            if let idempotencyKey {
                keyLog[instanceId, default: []].append(idempotencyKey)
            }
            if let revision = request.value(forHTTPHeaderField: "If-Match") {
                revisionLog[instanceId, default: [:]][path, default: []].append(revision)
                ifMatchLog[instanceId, default: []].append("\(method) \(path) \(revision)")
            }
            let isProbe = request.value(forHTTPHeaderField: Self.probeHeader) != nil
            if isProbe, let code = probeFailures[instanceId] {
                lock.unlock()
                deliver(.failure(URLError(code)))
                return {}
            }
            // The new chat takes a turn: the words sent come back as its first
            // message, and the run they start stays open (its events are held).
            // The Agent Slider scenario answers turns itself.
            if !isProbe, !AidenDemoAgentSlider.isRequested, method == "POST",
                path == "/chats/\(AidenDemoContent.newChatId)/turns",
                let turn = Self.turnText(of: body)
            {
                lock.unlock()
                deliver(
                    .success(
                        Answer(
                            response: Self.response(url: url, status: 202),
                            data: AidenDemoContent.newChatTurnJSON(text: turn))))
                return {}
            }
            let holdsQuery = holds[HoldKey(instanceId: instanceId, path: path, query: url.query)]
            let interactiveHold = isProbe ? nil : interactiveHolds[HoldKey(instanceId: instanceId, path: path)]
            if let hold = holdsQuery ?? holds[HoldKey(instanceId: instanceId, path: path)] ?? interactiveHold,
                !hold.isReleased
            {
                let ticket = UUID()
                hold.tickets.append(ticket)
                // Weak, so a parked request never keeps the responder alive.
                parked[ticket] = { [weak self] in
                    guard let self else { return deliver(.failure(URLError(.cancelled))) }
                    deliver(
                        self.resolve(
                            instanceId: instanceId, method: method, path: path, url: url, body: body,
                            idempotencyKey: idempotencyKey))
                }
                lock.unlock()
                return { [weak self] in self?.unpark(ticket) }
            }
            let delay = delays[HoldKey(instanceId: instanceId, path: path)]
            lock.unlock()
            if let wait = delay?(), wait > 0 {
                DispatchQueue.global().asyncAfter(deadline: .now() + wait) { [self] in
                    deliver(
                        resolve(
                            instanceId: instanceId, method: method, path: path, url: url, body: body,
                            idempotencyKey: idempotencyKey))
                }
                return {}
            }
            deliver(
                resolve(
                    instanceId: instanceId, method: method, path: path, url: url, body: body,
                    idempotencyKey: idempotencyKey))
            return {}
        }

        private func resolve(
            instanceId: String,
            method: String,
            path: String,
            url: URL,
            body: Data,
            idempotencyKey: String?
        ) -> Result<Answer, URLError> {
            if AidenDemoLongChat.isRequested, method == "GET", instanceId == "studio",
                path == "/chats/\(AidenDemoLongChat.chatId)/messages",
                let page = AidenDemoLongChat.window(for: url)
            {
                return .success(Answer(response: Self.response(url: url, status: 200), data: page))
            }
            lock.lock()
            let outcome = [
                Route(instanceId: instanceId, method: method, path: path, query: url.query),
                Route(instanceId: instanceId, method: method, path: path),
                Route(instanceId: instanceId, method: "*", path: path),
                Route(instanceId: instanceId, method: "*", path: "*"),
            ].lazy.compactMap { self.outcomes[$0] }.first
            lock.unlock()

            switch outcome {
            case .failure(let code):
                return .failure(URLError(code))
            case .reply(let status, let json):
                return .success(Answer(response: Self.response(url: url, status: status), data: json))
            case .stream(let status, let body):
                return .success(
                    Answer(response: Self.response(url: url, status: status), data: body(), finishes: false))
            case .computed(let status, let json):
                return .success(Answer(response: Self.response(url: url, status: status), data: json(url)))
            case .answered(let status, let json):
                return .success(Answer(response: Self.response(url: url, status: status), data: json(url, body)))
            case .keyed(let answer):
                let (status, json) = answer(url, body.isEmpty ? nil : body, idempotencyKey)
                return .success(Answer(response: Self.response(url: url, status: status), data: json))
            case .html(let status, let body):
                return .success(
                    Answer(
                        response: Self.response(url: url, status: status, contentType: "text/html; charset=utf-8"),
                        data: body(url)
                    ))
            case nil:
                return .success(
                    Answer(response: Self.response(url: url, status: 404), data: AidenDemoContent.notFound()))
            }
        }

        /// A request's body. `URLProtocol` usually sees it as a stream.
        private static func body(of request: URLRequest) -> Data {
            if let body = request.httpBody { return body }
            guard let stream = request.httpBodyStream else { return Data() }
            stream.open()
            defer { stream.close() }
            var body = Data()
            var buffer = [UInt8](repeating: 0, count: 16_384)
            while true {
                let count = stream.read(&buffer, maxLength: buffer.count)
                guard count > 0 else { break }
                body.append(buffer, count: count)
            }
            return body
        }

        /// The text of a `POST /chats/{id}/turns` body.
        private static func turnText(of body: Data) -> String? {
            guard let turn = try? JSONDecoder().decode(AidenTurnStart.self, from: body) else { return nil }
            return turn.text
        }

        private static func response(url: URL, status: Int, contentType: String = "application/json") -> HTTPURLResponse
        {
            HTTPURLResponse(
                url: url,
                statusCode: status,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": contentType]
            )!
        }

        private func clearLocked(instanceId: String, path: String) {
            outcomes = outcomes.filter { key, _ in
                guard key.instanceId == instanceId else { return true }
                return path != "*" && key.path != path
            }
        }
    }

    private final class AidenDemoURLProtocol: URLProtocol, @unchecked Sendable {
        private struct WeakResponder {
            weak var value: AidenDemoResponder?
        }

        private static let lock = NSLock()
        private static var responders: [String: WeakResponder] = [:]

        static func register(_ responder: AidenDemoResponder, token: String) {
            lock.lock()
            responders[token] = WeakResponder(value: responder)
            lock.unlock()
        }

        static func unregister(token: String) {
            lock.lock()
            responders[token] = nil
            lock.unlock()
        }

        private static func responder(for request: URLRequest) -> AidenDemoResponder? {
            guard let token = request.value(forHTTPHeaderField: AidenDemoResponder.routeHeader) else { return nil }
            lock.lock()
            defer { lock.unlock() }
            return responders[token]?.value
        }

        private let stateLock = NSLock()
        private var isStopped = false
        private var forget: (@Sendable () -> Void)?

        override class func canInit(with request: URLRequest) -> Bool {
            request.url?.host?.hasSuffix(AidenDemoResponder.hostSuffix) == true
        }

        override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

        override func startLoading() {
            guard let responder = Self.responder(for: request) else {
                client?.urlProtocol(self, didFailWithError: URLError(.cannotConnectToHost))
                return
            }
            let forget = responder.handle(request) { [weak self] result in
                guard let self, !self.stopped else { return }
                switch result {
                case .success(let answer):
                    self.client?.urlProtocol(self, didReceive: answer.response, cacheStoragePolicy: .notAllowed)
                    self.client?.urlProtocol(self, didLoad: answer.data)
                    if answer.finishes { self.client?.urlProtocolDidFinishLoading(self) }
                case .failure(let error):
                    self.client?.urlProtocol(self, didFailWithError: error)
                }
            }
            stateLock.lock()
            let alreadyStopped = isStopped
            if !alreadyStopped { self.forget = forget }
            stateLock.unlock()
            if alreadyStopped { forget() }
        }

        override func stopLoading() {
            stateLock.lock()
            isStopped = true
            let forget = self.forget
            self.forget = nil
            stateLock.unlock()
            forget?()
        }

        private var stopped: Bool {
            stateLock.lock()
            defer { stateLock.unlock() }
            return isStopped
        }
    }

    /// An in-memory Keychain so the demo never reads or writes the real one.
    private final class AidenDemoMemoryKeychain: KeychainStoring {
        private var values: [String: String] = [:]

        func save(_ value: String, forKey key: KeychainStore.Key) throws { values[key.rawValue] = value }
        func load(_ key: KeychainStore.Key) throws -> String? { values[key.rawValue] }
        func delete(_ key: KeychainStore.Key) throws { values[key.rawValue] = nil }

        func save(_ value: String, forKey key: KeychainStore.Key, scope: String) throws {
            values[KeychainStore.scopedKey(key, scope: scope)] = value
        }

        func load(_ key: KeychainStore.Key, scope: String) throws -> String? {
            values[KeychainStore.scopedKey(key, scope: scope)]
        }

        func delete(_ key: KeychainStore.Key, scope: String) throws {
            values[KeychainStore.scopedKey(key, scope: scope)] = nil
        }
    }

    enum AidenDemoHosts {
        private struct Machine {
            let installation: AidenInstallation
            var rowCount: Int
            var isOnline = true
            /// Where in the row-state pattern this machine starts. Zero opens on the
            /// busiest rows, and a higher start on quieter ones.
            var patternStart = 0
            /// Where in the title list this machine starts, so two machines on the
            /// same rows don't read as one chat listed twice.
            var titleStart = 0
            /// Whether the machine has one Bot. The empty scenario has none, so the
            /// Bots empty state stays reachable.
            var hasBot = true
            /// Whether the machine fails when asked for Bot conversations. Online
            /// otherwise, so the Search tab has a machine that errors.
            var botSearchFails = false
            /// What a machine that answers for every screen (`AidenDemoFull`)
            /// serves: its own Bot, routine, usage and tasks. Nil for the
            /// standard answers only.
            var full: AidenDemoFull.Host?
            /// Whether `AidenDemoFleet`'s extra Bots are here too.
            var hasFleetBots = false
        }

        /// A paired machine as the app stores it after pairing and a first `/server`:
        /// every v1 capability granted, every contract feature offered.
        static func installation(instanceId: String, name: String) -> AidenInstallation {
            let exchange = AidenRemotePairing.PairingExchange(
                protocolVersion: AidenRemoteProtocol.version,
                instanceId: instanceId,
                deviceId: "demo-device",
                credential: credential(for: instanceId),
                capabilities: AidenRemoteCapability.v1Known,
                endpoint: URL(
                    string: "https://\(instanceId)\(AidenDemoResponder.hostSuffix)\(AidenDemoResponder.apiRoot)")!,
                serverSpkiSha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                displayName: name
            )
            var installation = AidenInstallation(
                exchange: exchange,
                pairingTrust: .init(mode: .system),
                name: name
            )
            installation.serverCapabilities = AidenRemoteCapability.v1Known
            installation.serverFeatures = AidenDemoContent.features
            if AidenDemoRunOptions.readsAloud {
                installation.serverFeatures.append("tts-v1")
            }
            if AidenDemoRunOptions.raisesALateChatApproval {
                // A chat can only watch a run the phone didn't start on a Mac that
                // offers it, and with the grant to.
                installation.deviceCapabilities += [.runsObserve, .runsControl]
                installation.serverCapabilities? += [.runsObserve, .runsControl]
                installation.serverFeatures.append(AidenServer.phoneRunControlFeature)
            }
            if AidenDemoBotProfile.pauses {
                // Revision 37: the Mac takes Pause and Resume, for the Bot profile.
                installation.deviceCapabilities.append(.botHandoffs)
                installation.serverCapabilities?.append(.botHandoffs)
            }
            if AidenDemoInboxPrompts.isRequested {
                AidenDemoInboxPrompts.grant(&installation)
            }
            if AidenDemoAgentSlider.isRequested {
                // Revision 70: the Mac offers the Agent Slider and this phone holds it.
                installation.deviceCapabilities.append(.chatAgentSlider)
                installation.serverCapabilities?.append(.chatAgentSlider)
            }
            if AidenDemoLiveVoice.isRequested {
                // Revision 72: the Mac holds Live calls for this phone.
                installation.deviceCapabilities.append(.liveVoice)
                installation.serverCapabilities?.append(.liveVoice)
            }
            if AidenDemoBotUX.isRequested {
                // Revision 61: the Mac offers the five opt-ins and this phone holds them.
                // Revision 69: and the command's plain words on the card.
                installation.deviceCapabilities +=
                    AidenRemoteCapability.botUX + [.botMessaging, .botAllowed, .approvalPlainWords]
                installation.serverCapabilities? +=
                    AidenRemoteCapability.botUX + [.botMessaging, .botAllowed, .approvalPlainWords]
            }
            return installation
        }

        @MainActor
        static func coordinator(
            _ scenario: AidenDemoScenario,
            responder: AidenDemoResponder,
            haptics: (any AidenHapticEmitting)? = nil,
            machinePreferences: AidenMachinePreferencesStore? = nil
        ) -> AidenRemoteCoordinator {
            let machinePreferences = machinePreferences ?? .shared
            func machine(
                _ id: String,
                _ name: String,
                rows: Int,
                online: Bool = true,
                start: Int = 0,
                titleStart: Int = 0,
                hasBot: Bool = true,
                botSearchFails: Bool = false
            ) -> Machine {
                Machine(
                    installation: installation(instanceId: id, name: name),
                    rowCount: rows,
                    isOnline: online,
                    patternStart: start,
                    titleStart: titleStart,
                    hasBot: hasBot,
                    botSearchFails: botSearchFails
                )
            }
            let studio = machine("studio", "Studio Mac", rows: 6)
            let laptop = machine("laptop", "Laptop", rows: 3, start: 4)

            var machines: [Machine]
            switch scenario {
            case .one:
                machines = [machine("studio", "Studio Mac", rows: 4)]
            case .four:
                // The mini waits on the person and runs a chat too, so Catch Up and the
                // accessory each have more than one machine to cross.
                machines = [
                    studio,
                    laptop,
                    machine("mini", "Home Mini", rows: 2, titleStart: 7),
                    machine("build", "Build Box", rows: 0, online: false),
                ]
            case .empty:
                machines = [machine("studio", "Studio Mac", rows: 0, hasBot: false)]
            case .busy:
                machines = [machine("studio", "Studio Mac", rows: 14)]
            case .offlineMix:
                machines = [
                    studio,
                    machine("laptop", "Laptop", rows: 3, online: false, start: 4),
                    machine("mini", "Home Mini", rows: 2, start: 4, botSearchFails: true),
                    machine("build", "Build Box", rows: 0, online: false),
                ]
            case .oldHost:
                machines = [
                    Machine(
                        installation: legacyInstallation(installation(instanceId: "studio", name: "Studio Mac")),
                        rowCount: 4
                    )
                ]
            case .full:
                var fullStudio = studio
                fullStudio.full = .studio
                var fullLaptop = laptop
                fullLaptop.full = .laptop
                machines = [fullStudio, fullLaptop]
            case .fleet:
                var fullStudio = studio
                fullStudio.full = .studio
                fullStudio.hasFleetBots = true
                var fullLaptop = laptop
                fullLaptop.full = .laptop
                machines =
                    [fullStudio, fullLaptop]
                    + AidenDemoFleet.computers
                    .filter { $0.power != .online }
                    .map { machine($0.id, $0.name, rows: 0, online: false) }
            }
            if AidenDemoRunOptions.defaultMachineIsOffline, !machines.isEmpty { machines[0].isOnline = false }
            return makeCoordinator(
                machines, responder: responder, haptics: haptics, machinePreferences: machinePreferences)
        }

        /// For tests that need machines of their own. Each gets the standard answers
        /// (`/server`, `/workspaces`, `/chat-summaries`, and `/bots`, or `/chats` when
        /// the installation has no server inventory). The first is the selected machine.
        /// `keychain` and `workspaceEnvironmentCache` let a test reach those two stores.
        @MainActor
        static func coordinator(
            installations: [AidenInstallation],
            responder: AidenDemoResponder,
            haptics: (any AidenHapticEmitting)? = nil,
            keychain: (any KeychainStoring)? = nil,
            workspaceEnvironmentCache: AidenWorkspaceEnvironmentCache? = nil,
            machinePreferences: AidenMachinePreferencesStore? = nil
        ) -> AidenRemoteCoordinator {
            let machinePreferences = machinePreferences ?? .shared
            return makeCoordinator(
                installations.map { Machine(installation: $0, rowCount: 4) },
                responder: responder,
                haptics: haptics,
                keychain: keychain,
                workspaceEnvironmentCache: workspaceEnvironmentCache,
                machinePreferences: machinePreferences
            )
        }

        // MARK: Assembly

        @MainActor
        private static func makeCoordinator(
            _ machines: [Machine],
            responder: AidenDemoResponder,
            haptics: (any AidenHapticEmitting)?,
            keychain: (any KeychainStoring)? = nil,
            workspaceEnvironmentCache: AidenWorkspaceEnvironmentCache? = nil,
            machinePreferences: AidenMachinePreferencesStore? = nil
        ) -> AidenRemoteCoordinator {
            let machinePreferences = machinePreferences ?? .shared
            let store = AidenInstallationStore(keychain: keychain ?? AidenDemoMemoryKeychain())
            let cacheRoot = FileManager.default.temporaryDirectory
                .appending(path: "AidenDemoHosts-\(UUID().uuidString)", directoryHint: .isDirectory)
            let defaults = isolatedDefaults()

            for machine in machines {
                register(machine, with: responder)
                let installation = machine.installation
                do {
                    // A legacy installation has no `/server` inventory to validate against.
                    let validatedServer =
                        installation.serverCapabilities == nil
                        ? nil
                        : try AidenRemoteJSONDecoder.decode(
                            AidenServer.self,
                            from: AidenDemoContent.serverJSON(for: installation)
                        )
                    _ = try store.savePairing(
                        AidenRemotePairing.PairingExchange(
                            protocolVersion: AidenRemoteProtocol.version,
                            instanceId: installation.instanceId,
                            deviceId: installation.deviceId,
                            credential: credential(for: installation.instanceId),
                            capabilities: installation.deviceCapabilities,
                            endpoint: installation.endpoint,
                            serverSpkiSha256: installation.serverSpkiSha256,
                            displayName: installation.name
                        ),
                        trust: .init(mode: .system),
                        name: installation.name,
                        validatedServer: validatedServer
                    )
                } catch {
                    preconditionFailure("Demo machine \(installation.instanceId) could not be saved: \(error)")
                }
            }
            if let first = machines.first {
                try? store.setActive(first.installation.instanceId)
            }

            func directory(_ name: String) -> URL {
                cacheRoot.appending(path: name, directoryHint: .isDirectory)
            }
            let archiveStore = AidenWorkspaceArchiveStore(defaults: defaults)
            for machine in machines where machine.full != nil {
                archiveStore.archive(
                    workspaceID: AidenDemoFull.archivedWorkspaceId, instanceID: machine.installation.instanceId)
            }
            return AidenRemoteCoordinator(
                installationStore: store,
                workspaceArchiveStore: archiveStore,
                chatCache: AidenChatCache(root: directory("chats")),
                readSnapshotCache: AidenReadSnapshotCache(root: directory("read-snapshots")),
                chatDraftStore: AidenChatDraftStore(root: directory("drafts")),
                scheduledTaskCache: AidenScheduledTaskCache(root: directory("schedules")),
                workspaceEnvironmentCache: workspaceEnvironmentCache
                    ?? AidenWorkspaceEnvironmentCache(directory: directory("environment")),
                haptics: haptics,
                machinePreferences: machinePreferences,
                clientFactory: { installation, credential in
                    AidenRemoteClient(
                        endpoint: installation.endpoint,
                        credential: credential,
                        session: responder.session
                    )
                },
                probeClientFactory: { installation, credential in
                    AidenRemoteClient(
                        endpoint: installation.endpoint,
                        credential: credential,
                        session: responder.probeSession
                    )
                }
            )
        }

        /// A defaults domain of its own, so "archived on this device" state stays out
        /// of the real one and two coordinators cannot clobber each other.
        static func isolatedDefaults() -> UserDefaults {
            let suiteName = "AidenDemoHosts-\(UUID().uuidString)"
            // A new name is always empty, but clear it anyway in case of a reused name.
            UserDefaults(suiteName: suiteName)?.removePersistentDomain(forName: suiteName)
            return UserDefaults(suiteName: suiteName) ?? UserDefaults()
        }

        private static func register(_ machine: Machine, with responder: AidenDemoResponder) {
            let installation = machine.installation
            let id = installation.instanceId
            guard machine.isOnline else {
                responder.fail(instanceId: id, path: "*", code: .notConnectedToInternet)
                return
            }
            var rows = AidenDemoContent.rows(
                instanceId: id,
                count: machine.rowCount,
                patternStart: machine.patternStart,
                titleStart: machine.titleStart
            )
            if AidenDemoInboxPrompts.isRequested {
                rows = AidenDemoInboxPrompts.markingDone(rows)
            }
            if AidenDemoRunOptions.connectsSlowly {
                _ = responder.hold(instanceId: id, path: "/workspaces")
            }
            if AidenDemoRunOptions.hasNoWorkspaceChat, let chatId = rows.first?["id"] as? String {
                responder.reply(instanceId: id, method: "DELETE", path: "/chats/\(chatId)", status: 204, json: Data())
            }
            responder.reply(
                instanceId: id, path: "/server", status: 200, json: AidenDemoContent.serverJSON(for: installation))
            responder.reply(instanceId: id, path: "/workspaces", status: 200, json: AidenDemoContent.workspacesJSON())
            // Served for old hosts too, but only reached when a host advertises it.
            // Remembers Mark read like a Mac, so a read chat stays read on the next refresh.
            let readChats = AidenDemoReadChats(summaries: AidenDemoContent.summariesJSON(rows))
            responder.reply(instanceId: id, path: "/chat-summaries", status: 200) { _ in readChats.summaries() }
            // The Settings screen reads memory settings.
            responder.reply(
                instanceId: id, path: "/memory/settings", status: 200, json: AidenDemoContent.memorySettingsJSON())
            // The chat composer's model chip reads the catalog.
            responder.reply(
                instanceId: id,
                path: "/models",
                status: 200,
                json: AidenDemoAgentSlider.isRequested
                    ? AidenDemoAgentSlider.modelsJSON() : AidenDemoContent.modelsJSON()
            )
            // Opening a row reads the whole chat.
            for (index, row) in rows.enumerated() {
                guard let chatId = row["id"] as? String else { continue }
                responder.reply(
                    instanceId: id,
                    path: "/chats/\(chatId)",
                    status: 200,
                    json: AidenDemoContent.chatJSON(row: row, index: index)
                )
                // The host advertises `chat-read-state-v1`, so Mark read lands.
                responder.reply(instanceId: id, method: "POST", path: "/chats/\(chatId)/read", status: 204) { _ in
                    readChats.markRead(chatId)
                    return Data()
                }
            }
            if AidenDemoRunOptions.readsAloud {
                for (index, row) in rows.enumerated() {
                    guard let chatId = row["id"] as? String else { continue }
                    let status = AidenDemoContent.readAloudStatusJSON(chatId: chatId, index: index)
                    responder.reply(instanceId: id, path: "/chats/\(chatId)/read-aloud", status: 200, json: status)
                    responder.reply(
                        instanceId: id,
                        method: "POST",
                        path: "/chats/\(chatId)/read-aloud",
                        status: 200,
                        json: AidenDemoContent.readAloudJobJSON(chatId: chatId)
                    )
                    responder.reply(
                        instanceId: id,
                        method: "POST",
                        path: "/chats/\(chatId)/read-aloud/stop",
                        status: 200,
                        json: AidenDemoContent.readAloudStopJSON()
                    )
                }
            }
            if AidenDemoRunOptions.raisesALateChatApproval,
                let row = rows.first(where: { $0["title"] as? String == AidenDemoContent.lateApprovalChatTitle }),
                let chatId = row["id"] as? String
            {
                // The run behind the chat asks for approval a while after the chat
                // first looks for it, then stays waiting.
                let current = "/chats/\(chatId)/runs/current/events"
                responder.delay(instanceId: id, path: current) { AidenDemoRunOptions.secondsUntilTheLateChatApproval() }
                responder.reply(
                    instanceId: id, path: current, status: 200,
                    json: AidenDemoContent.lateApprovalRunBody(chatId: chatId))
                _ = responder.hold(instanceId: id, path: "/runs/\(AidenDemoContent.lateApprovalRunId)/events")
            }
            if AidenDemoInboxPrompts.isRequested {
                // Figma 07: each waiting chat's run asks its prompt, answered from the Inbox.
                AidenDemoInboxPrompts.register(instanceId: id, rows: rows, responder: responder)
            }
            // Compose, and a fork of each chat.
            responder.reply(
                instanceId: id, method: "POST", path: "/chats", status: 201, json: AidenDemoContent.newChatJSON())
            responder.reply(
                instanceId: id, path: "/chats/\(AidenDemoContent.newChatId)", status: 200,
                json: AidenDemoContent.newChatJSON())
            _ = responder.hold(instanceId: id, path: "/streams/\(AidenDemoContent.newChatStreamId)/events")
            // A phone probes a run whose event stream dropped; the demo's run is
            // still going, so the probe finds it running instead of a missing path.
            responder.reply(
                instanceId: id, path: "/streams/\(AidenDemoContent.newChatStreamId)", status: 200,
                json: AidenDemoContent.newChatStreamStatusJSON())
            if AidenDemoAgentSlider.isRequested {
                // After the plain answers above, so these chats run turns. The new
                // chat starts with no model, as one the Mac just made does.
                var chats = rows.enumerated().compactMap { index, row -> AidenDemoAgentSlider.Chat? in
                    guard let chatId = row["id"] as? String else { return nil }
                    return AidenDemoAgentSlider.Chat(
                        id: chatId, base: AidenDemoContent.chatJSON(row: row, index: index), isNew: false)
                }
                chats.append(
                    AidenDemoAgentSlider.Chat(
                        id: AidenDemoContent.newChatId, base: AidenDemoContent.newChatJSON(), isNew: true))
                AidenDemoAgentSlider.register(instanceId: id, chats: chats, responder: responder)
            }
            for (index, row) in rows.enumerated() {
                guard let chatId = row["id"] as? String else { continue }
                let forkId = "\(chatId)_fork"
                responder.reply(
                    instanceId: id,
                    method: "POST",
                    path: "/chats/\(chatId)/fork",
                    status: 201,
                    json: AidenDemoContent.forkResultJSON(row: row, index: index, forkId: forkId)
                )
                responder.reply(
                    instanceId: id,
                    path: "/chats/\(forkId)",
                    status: 200,
                    json: AidenDemoContent.forkChatJSON(row: row, index: index, forkId: forkId)
                )
            }
            // An older Mac's chat list, and a workspace page's on every machine.
            responder.reply(instanceId: id, path: "/chats", status: 200, json: AidenDemoContent.legacyChatsJSON(rows))
            if installation.serverCapabilities == nil {
                // Nothing else: an older Mac has no Bots.
            } else if machine.hasBot {
                let botPath = "/bots/\(AidenDemoContent.botId)"
                responder.reply(instanceId: id, path: "/bots", status: 200, json: AidenDemoContent.botListJSON())
                responder.reply(instanceId: id, path: botPath, status: 200, json: AidenDemoContent.botDetailJSON())
                // Delete takes the Bot off the Mac; the demo just agrees.
                responder.reply(instanceId: id, method: "DELETE", path: botPath, status: 204, json: Data())
                responder.reply(
                    instanceId: id, path: "\(botPath)/session", status: 200, json: AidenDemoContent.botSessionJSON())
                // `bot-memory-v1` is advertised, so the Memory page has something to
                // read, and each edit changes only what it names.
                let memory = AidenDemoBotMemory()
                responder.reply(instanceId: id, path: "\(botPath)/memory", status: 200) { _ in memory.viewJSON() }
                responder.reply(instanceId: id, method: "POST", path: "\(botPath)/memory/edits") { _, body, key in
                    memory.apply(body, idempotencyKey: key)
                }
                if AidenDemoBotUX.isRequested {
                    AidenDemoBotUX.register(instanceId: id, botId: AidenDemoContent.botId, responder: responder)
                }
                if AidenDemoRunOptions.raisesALateBotApproval {
                    responder.reply(instanceId: id, path: "\(botPath)/session/events", status: 200) { _ in
                        AidenDemoContent.botSessionEventsBody(withApproval: AidenDemoRunOptions.lateApprovalIsDue())
                    }
                }
                let fails = machine.botSearchFails
                responder.reply(instanceId: id, path: "/bot-conversations", status: fails ? 503 : 200) { url in
                    fails ? AidenDemoContent.notFound() : AidenDemoContent.botConversationsJSON(for: url)
                }
            } else {
                responder.reply(instanceId: id, path: "/bots", status: 200, json: AidenDemoContent.emptyBotsJSON())
                responder.reply(
                    instanceId: id, path: "/bot-conversations", status: 200, json: Data(#"{"conversations":[]}"#.utf8))
            }
            if let host = machine.full, machine.hasBot, installation.serverCapabilities != nil {
                AidenDemoFull.register(
                    instanceId: id,
                    host: host,
                    responder: responder,
                    baseBotList: AidenDemoContent.botListJSON(),
                    baseBotDetail: AidenDemoContent.botDetailJSON(),
                    baseWorkspaces: AidenDemoContent.workspacesJSON(),
                    baseConversations: { AidenDemoContent.botConversationsJSON(for: $0) }
                )
                if machine.hasFleetBots {
                    AidenDemoFleet.register(
                        instanceId: id,
                        host: host,
                        responder: responder,
                        baseBotList: AidenDemoContent.botListJSON(),
                        baseBotDetail: AidenDemoContent.botDetailJSON()
                    )
                }
                if let row = rows.first(where: { $0["id"] as? String == AidenDemoWorkspaceRun.chatId }) {
                    AidenDemoWorkspaceRun.register(instanceId: id, row: row, responder: responder)
                }
            }
        }

        /// The same machine as an older Mac: no server inventory, no features, no Bot grants.
        private static func legacyInstallation(_ installation: AidenInstallation) -> AidenInstallation {
            var legacy = installation
            legacy.serverCapabilities = nil
            legacy.serverFeatures = []
            legacy.deviceCapabilities.removeAll { $0 == .botRead || $0 == .botWrite || $0 == .chatAgentSlider }
            return legacy
        }

        private static func credential(for instanceId: String) -> String {
            "demo-credential-\(instanceId)"
        }
    }

    /// JSON in the shapes of `protocol/aiden-remote/v1/fixtures/contract.json`.
    private enum AidenDemoContent {
        /// The feature tokens of the contract fixture's `/server`.
        static let features =
            [
                "chat-summaries-v1", "chat-visuals-v1", "chat-tasks-v1", "chat-agents-v1",
                "chat-run-input-v1", "chat-question-prompts-v1", "chat-skills-v1",
                "chat-agent-interrupt-v1", "chat-read-state-v1", "bot-delete-v1",
                "bot-durable-session-v1", "bot-routines-v1", "bot-connection-requests-v1",
                "bot-presets-v1", "bot-memory-v1", "bot-proactive-v1", "speech-request-gzip-v1",
                "chat-triage-v1", "chat-fork-v1",
            ] + (AidenDemoLongChat.isRequested ? ["chat-messages-window-v1", "chat-messages-window-metadata-v1"] : [])
            + (AidenDemoLiveVisual.isRequested ? [AidenDemoLiveVisual.feature] : [])

        private static let titles = [
            "Fix the flaky upload test", "Plan the Q3 roadmap", "Summarise the design review",
            "Refactor the settings screen", "Draft release notes", "Triage new crash reports",
            "Compare two caching strategies", "Rename the onboarding assets", "Review the auth change",
            "Tidy up the CI config", "Write migration notes", "Check the invoice export",
            "Sketch the empty state", "Audit unused dependencies",
        ]

        static func serverJSON(for installation: AidenInstallation) -> Data {
            var object: [String: Any] = [
                "protocolVersion": AidenRemoteProtocol.version,
                "instanceId": installation.instanceId,
                "name": installation.name,
                "appVersion": installation.serverCapabilities == nil ? "0.12.0" : "0.30.0",
                "capabilities": installation.deviceCapabilities.map(\.rawValue),
                "connectionMode": "both",
                "minimumClientVersion": "1.0.0",
                "serverTime": timestamp(Date()),
            ]
            if installation.serverCapabilities != nil {
                // Revision 71: the demo machines are the Aiden app on a Mac,
                // unless a test asks for the Laptop as `aiden serve` on Linux.
                object["host"] =
                    AidenDemoRunOptions.laptopIsLinuxServer && installation.instanceId == "laptop"
                    ? ["platform": "linux", "kind": "server"]
                    : ["platform": "darwin", "kind": "desktop"]
            }
            if let serverCapabilities = installation.serverCapabilities {
                object["serverCapabilities"] = serverCapabilities.map(\.rawValue)
            }
            if !installation.serverFeatures.isEmpty {
                object["features"] = installation.serverFeatures
            }
            return data(object)
        }

        static func workspacesJSON() -> Data {
            let created = timestamp(Date().addingTimeInterval(-86_400))
            func workspace(_ id: String, _ name: String, revision: Int, extra: [String: Any] = [:]) -> [String: Any] {
                var object: [String: Any] = [
                    "id": id, "name": name, "permission": "ask", "memoryEnabled": true,
                    "hasFolder": true, "isManagedWorktree": false,
                    "createdAt": created, "updatedAt": created, "revision": "workspace_revision_\(revision)",
                ]
                object.merge(extra) { $1 }
                return object
            }
            return data([
                "workspaces": [
                    workspace(
                        "workspace_app", "Aiden Agent", revision: 7,
                        extra: [
                            "git": ["isRepo": true, "branch": "feature/mobile", "uncommitted": 2]
                        ]),
                    workspace("workspace_notes", "Notes", revision: 1),
                    workspace("default", "No workspace", revision: 2, extra: ["noWorkspace": true]),
                ]
            ])
        }

        static func emptyBotsJSON() -> Data {
            data(["bots": [Any](), "maxBots": 256])
        }

        static func modelsJSON() -> Data {
            data([
                "providers": [
                    [
                        "id": "anthropic",
                        "label": "Anthropic",
                        "models": [
                            [
                                "id": "claude-sonnet-4-5",
                                "label": "Claude Sonnet 4.5",
                                "thinkingLevels": ["low", "medium", "high"],
                                "defaultThinkingLevel": "medium",
                            ]
                        ],
                    ]
                ],
                "defaults": ["providerId": "anthropic", "modelId": "claude-sonnet-4-5"],
            ])
        }

        static func memorySettingsJSON() -> Data {
            data(["enabled": true, "revision": "memory_settings_revision_1"])
        }

        // MARK: Chat

        private static let answers = [
            "I found the cause. The upload test waits on a timer that the fixture never advances.\n\n- Advance the clock in the fixture\n- Drop the fixed sleep\n\n```swift\nawait clock.advance(by: .seconds(5))\n```",
            "Here is a first pass.\n\n1. Ship the inbox rework\n2. Cut the old shell\n3. Fold Bots into the same list\n\nThe risky item is step two.",
            "The review had three themes: spacing, empty states, and the composer. Spacing is mostly done: see the [spacing notes](https://example.com/spacing).",
        ]

        /// `GET /chats/{id}/read-aloud` for the chat's reply, mid-generation.
        static func readAloudStatusJSON(chatId: String, index: Int) -> Data {
            data([
                "enabled": true,
                "ready": true,
                "settingsRevision": "read_aloud_settings_1",
                "source": [
                    "chatId": chatId,
                    "messageId": "message_\(index + 1)_assistant",
                    "sourceRevision": "read_aloud_source_1",
                ],
                "job": readAloudJob(chatId: chatId),
            ])
        }

        /// `POST /chats/{id}/read-aloud`: a job that is still generating, and stays so.
        static func readAloudJobJSON(chatId: String) -> Data {
            data(readAloudJob(chatId: chatId))
        }

        /// `POST /chats/{id}/read-aloud/stop`.
        static func readAloudStopJSON() -> Data {
            data(["ok": true])
        }

        private static func readAloudJob(chatId: String) -> [String: Any] {
            [
                "jobId": "read_aloud_job_demo", "chatId": chatId, "phase": "generating", "totalSegments": 1,
                "readySegments": 0,
            ]
        }

        /// A whole chat for a summary row, as `GET /chats/{id}` returns it.
        static func chatJSON(row: [String: Any], index: Int) -> Data {
            let updated = row["updatedAt"] as? String ?? timestamp(Date())
            let created = row["createdAt"] as? String ?? updated
            let title = row["title"] as? String ?? "Chat"
            return data([
                "id": row["id"] as Any,
                "workspaceId": row["workspaceId"] as Any,
                "title": title,
                "messages": [
                    [
                        "id": "message_\(index + 1)_user", "role": "user", "text": "\(title). Where do we stand?",
                        "createdAt": created,
                    ],
                    [
                        "id": "message_\(index + 1)_assistant", "role": "assistant",
                        "text": answers[index % answers.count], "createdAt": updated,
                    ],
                ],
                "createdAt": created,
                "updatedAt": updated,
                "revision": "chat_revision_\(index + 1)",
            ])
        }

        static let newChatId = "chat_demo_new"

        /// What `POST /chats` answers. Every new demo chat is this one.
        static func newChatJSON() -> Data {
            let now = timestamp(Date())
            return data([
                "id": newChatId,
                "workspaceId": "workspace_app",
                "title": "New chat",
                "messages": [[String: Any]](),
                "createdAt": now,
                "updatedAt": now,
                "revision": "chat_revision_new",
            ])
        }

        static let newChatStreamId = "stream_demo_new"

        /// What `GET /streams/{new}` answers: the new chat's turn is still running.
        static func newChatStreamStatusJSON() -> Data {
            data([
                "streamId": newChatStreamId,
                "chatId": newChatId,
                "turnId": "turn_demo_new",
                "state": "running",
                "lastSequence": 0,
                "updatedAt": timestamp(Date()),
            ])
        }

        /// What `POST /chats/{new}/turns` answers: the turn is running, and `text`
        /// is its first message.
        static func newChatTurnJSON(text: String) -> Data {
            data([
                "turnId": "turn_demo_new",
                "streamId": newChatStreamId,
                "status": "running",
                "message": [
                    "id": "message_demo_new_user", "role": "user", "text": text, "createdAt": timestamp(Date()),
                ],
            ])
        }

        private static func forkObject(row: [String: Any], index: Int, forkId: String) -> [String: Any] {
            let updated = row["updatedAt"] as? String ?? timestamp(Date())
            let created = row["createdAt"] as? String ?? updated
            let title = row["title"] as? String ?? "Chat"
            return [
                "id": forkId,
                "workspaceId": row["workspaceId"] as Any,
                "title": "\(title) (fork)",
                "messages": [
                    [
                        "id": "message_\(index + 1)_user", "role": "user", "text": "\(title). Where do we stand?",
                        "createdAt": created,
                    ],
                    [
                        "id": "message_\(index + 1)_assistant", "role": "assistant",
                        "text": answers[index % answers.count], "createdAt": updated,
                    ],
                ],
                "createdAt": updated,
                "updatedAt": updated,
                "revision": "chat_revision_fork_\(index + 1)",
                "forkedFrom": [
                    "chatId": row["id"] as Any,
                    "messageId": "message_\(index + 1)_assistant",
                    "position": "after",
                    "at": updated,
                ],
            ]
        }

        static func forkChatJSON(row: [String: Any], index: Int, forkId: String) -> Data {
            data(forkObject(row: row, index: index, forkId: forkId))
        }

        /// What `POST /chats/{id}/fork` answers for a fork of the latest reply.
        static func forkResultJSON(row: [String: Any], index: Int, forkId: String) -> Data {
            data(["chat": forkObject(row: row, index: index, forkId: forkId)])
        }

        // MARK: Bot

        static let botId = "bot_scout"

        private static func botSummaryObject() -> [String: Any] {
            let created = timestamp(Date().addingTimeInterval(-3 * 86_400))
            return [
                "id": botId,
                "name": "Scout",
                "purpose": "Finds the signal in a busy week",
                "avatar": ["semantic": ["version": 1, "shape": "orb", "color": "rose"]],
                "health": "ready",
                "sessionState": "idle",
                "createdAt": created,
                "updatedAt": timestamp(Date().addingTimeInterval(-3_600)),
                "revision": "bot_revision_1",
            ]
        }

        static func botListJSON() -> Data {
            var list: [String: Any] = ["bots": [botSummaryObject()], "maxBots": 256]
            if AidenDemoBotUX.isRequested { list["messaging"] = ["enabled": true] }
            return data(list)
        }

        /// `GET /bot-conversations`: Scout's one chat, when it matches the `query` item.
        static func botConversationsJSON(for url: URL) -> Data {
            let query =
                URLComponents(url: url, resolvingAgainstBaseURL: false)?
                .queryItems?.first { $0.name == "query" }?.value?
                .trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let title = "Scout"
            let preview = "Flagged the flaky upload test again this week"
            let matches =
                query.isEmpty
                || title.localizedCaseInsensitiveContains(query)
                || preview.localizedCaseInsensitiveContains(query)
            let conversation: [String: Any] = [
                "chatId": "chat_bot_scout",
                "botId": botId,
                "title": title,
                "preview": preview,
                "activityState": "idle",
                "canRespondToApproval": false,
                "createdAt": timestamp(Date().addingTimeInterval(-3 * 86_400)),
                "updatedAt": timestamp(Date().addingTimeInterval(-3_600)),
                "revision": "bot_conversation_revision_1",
            ]
            return data(["conversations": matches ? [conversation] : [Any]()])
        }

        static func botDetailJSON() -> Data {
            var detail = botSummaryObject()
            detail["instructions"] = "Find the important signal, explain it plainly, and keep the owner in control."
            if AidenDemoBotUX.isRequested { detail["botMessaging"] = ["receive": true, "send": true] }
            detail["access"] = [
                "botId": botId,
                "accessMode": "full",
                "revision": "bot_policy_revision_1",
                "policyEpoch": "bot_policy_epoch_1",
                "summary": "Can use your Mac, shell, enabled connections, and skills.",
            ]
            detail["modelSelection"] = ["providerId": "provider_demo", "modelId": "model_demo"]
            return data(detail)
        }

        static func botSessionJSON() -> Data {
            data(botSessionObject())
        }

        /// The longest entry the wire allows is 500 characters; this one is close.
        static let nearLimitMemoryEntry =
            "Weekly planning notes: keep Monday mornings for deep work, batch "
            + "meetings on Tuesday and Thursday afternoons, leave Friday after 3 PM free, flag anything that "
            + "moves a deadline, and ask before booking travel. Mia has swimming on Wednesdays at 5 PM and "
            + "Leo's school pickup is at 3:15 PM, so nothing goes in those slots. Prefer one summary on "
            + "Sunday evening over several small reminders, and keep it under ten lines with the three most "
            + "important items first."

        /// `GET /bots/{botId}/memory`, in the shape of the contract fixture's
        /// `botMemory`: both groups, one entry near the length limit.
        private static func botMemoryObject() -> [String: Any] {
            func group(_ entries: [(id: String, text: String)], limit: Int) -> [String: Any] {
                [
                    "entries": entries.map { ["id": $0.id, "text": $0.text] },
                    "usedChars": entries.reduce(0) { $0 + $1.text.count },
                    "limitChars": limit,
                    "overBudget": false,
                ]
            }
            return [
                "botId": botId,
                "revision": "d3e0a1b2c3d40001",
                "readable": true,
                "memory": group(
                    [
                        ("a1b2c3d4e5f60718", "Weekly meal plan is vegetarian except Fridays."),
                        ("b2c3d4e5f6071829", nearLimitMemoryEntry),
                    ], limit: 2_200),
                "user": group(
                    [
                        ("0f1e2d3c4b5a6978", "Prefers short answers."),
                        ("1122334455667788", "Has two kids, Mia (8) and Leo (5)."),
                    ], limit: 1_375),
                "updatedAt": timestamp(Date().addingTimeInterval(-3_600)),
            ]
        }

        static func botMemoryJSON() -> Data {
            data(botMemoryObject())
        }

        /// A Mac's error body with `code`, as the edit route answers a rejected edit.
        static func errorJSON(code: String, message: String) -> Data {
            data([
                "error": [
                    "code": code,
                    "message": message,
                    "requestId": "request_demo_\(code)",
                    "retryable": false,
                ]
            ])
        }

        /// One connection of `GET …/session/events`: a snapshot frame, then the end,
        /// so the client reconnects and reads the next one.
        static func botSessionEventsBody(withApproval: Bool) -> Data {
            var session = botSessionObject()
            if withApproval {
                session["seq"] = 5
                session["approval"] = [
                    "waitId": "8d1e2f3a-4b5c-4d6e-9f70-a1b2c3d4e5f6",
                    "toolCallId": "call_demo_1",
                    "toolName": "run_command",
                    "summary": "npm run build",
                    "canAllow": true,
                ]
            }
            let frame: [String: Any] = [
                "protocolVersion": 1,
                "botId": botId,
                "epoch": session["epoch"] as Any,
                "seq": session["seq"] as Any,
                "type": "snapshot",
                "payload": ["session": session],
            ]
            let json = String(decoding: data(frame), as: UTF8.self)
            return Data("data: \(json)\n\n".utf8)
        }

        private static func botSessionObject() -> [String: Any] {
            var session = baseBotSessionObject()
            if AidenDemoBotUX.isRequested {
                session["entries"] =
                    (session["entries"] as? [[String: Any]] ?? []) + AidenDemoBotUX.entries(now: Date())
                if AidenDemoBotUX.waitsOnAHandoff {
                    session["handoff"] = AidenDemoBotUX.handoff()
                } else {
                    session["approval"] = AidenDemoBotUX.botApproval()
                }
            }
            return session
        }

        private static func baseBotSessionObject() -> [String: Any] {
            let now = Date()
            return [
                "botId": botId,
                "epoch": "epoch_demo_01",
                "seq": 4,
                "state": "idle",
                "interrupted": false,
                "entries": [
                    [
                        "type": "message", "id": "entry_1", "role": "user",
                        "text": "Plan my week, please.", "createdAt": timestamp(now.addingTimeInterval(-7_200)),
                    ],
                    [
                        "type": "message", "id": "entry_2", "role": "assistant",
                        "text":
                            "Here is a first pass at your week.\n\n- Monday: roadmap review\n- Wednesday: design critique\n- Friday: release notes",
                        "createdAt": timestamp(now.addingTimeInterval(-7_180)),
                    ],
                ],
                "hasOlder": false,
                "question": NSNull(),
                "approval": NSNull(),
            ]
        }

        static let lateApprovalChatTitle = "Fix the flaky upload test"
        static let lateApprovalRunId = "run_demo_late_approval"
        static let lateApprovalSummary = "npm run test:upload"

        /// `GET /chats/{id}/runs/current/events` for a run that has just asked for
        /// approval: it started, it's running, it waits. Nothing ends it.
        static func lateApprovalRunBody(chatId: String) -> Data {
            let now = Date()
            let events: [(String, [String: Any])] = [
                ("run.started", ["runId": lateApprovalRunId, "chatId": chatId, "origin": "remote"]),
                ("status", ["state": "running"]),
                // The phone's projection of an approval (`AidenRemoteRunApproval`).
                (
                    "approval_required",
                    [
                        "approvalId": "approval_demo_late", "summary": lateApprovalSummary,
                        "toolCallId": "call_demo_late", "toolName": "run_command", "canAllow": true,
                    ].merging(
                        AidenDemoBotUX.isRequested
                            ? AidenDemoBotUX.runApprovalFields(summary: lateApprovalSummary) : [:]
                    ) { $1 }
                ),
            ]
            let frames = events.enumerated().map { index, event in
                let frame: [String: Any] = [
                    "protocolVersion": 1, "streamId": lateApprovalRunId, "sequence": index + 1,
                    "timestamp": timestamp(now), "type": event.0, "terminal": false, "payload": event.1,
                ]
                return "id: \(index + 1)\nevent: \(event.0)\ndata: \(String(decoding: data(frame), as: UTF8.self))\n\n"
            }
            return Data(frames.joined().utf8)
        }

        static func notFound() -> Data {
            data([
                "error": [
                    "code": "not_found",
                    "message": "The Mac does not serve that path.",
                    "requestId": "request_demo_not_found",
                    "retryable": false,
                ]
            ])
        }

        private static func workspaceId(ofRow index: Int) -> String {
            if AidenDemoRunOptions.hasNoWorkspaceChat, index == 0 { return "default" }
            return index % 3 == 2 ? "workspace_notes" : "workspace_app"
        }

        /// Chat summaries, newest first. Row `n` takes pattern slot `patternStart + n`:
        /// needs approval, working, needs input, failed, unread, pinned, then read.
        static func rows(instanceId: String, count: Int, patternStart: Int, titleStart: Int = 0) -> [[String: Any]] {
            let now = Date()
            return (0..<count).map { index in
                let updatedAt = now.addingTimeInterval(-Double(5 + index * 37) * 60)
                let createdAt = updatedAt.addingTimeInterval(-30 * 60)
                var row: [String: Any] = [
                    "id": "chat_\(instanceId)_\(index + 1)",
                    "workspaceId": workspaceId(ofRow: index),
                    "title": titles[(titleStart + index) % titles.count],
                    "titlePending": false,
                    "createdAt": timestamp(createdAt),
                    "updatedAt": timestamp(updatedAt),
                    "revision": "rev_" + String(format: "%043d", index + 1),
                    "activity": "idle",
                    "rowState": "idle",
                    "unread": false,
                ]
                let updated = timestamp(updatedAt)
                let started = timestamp(updatedAt.addingTimeInterval(-2 * 60))
                switch patternStart + index {
                case 0:
                    row.merge([
                        "activity": "active", "rowState": "needs_approval", "attentionSince": updated,
                        "runStartedAt": started, "inboxBucket": "needs_you", "inboxSortAt": updated,
                    ]) { $1 }
                case 1:
                    row.merge([
                        "activity": "active", "rowState": "working", "runStartedAt": started,
                        "inboxBucket": "working", "inboxSortAt": started,
                    ]) { $1 }
                case 2:
                    row.merge([
                        "activity": "active", "rowState": "needs_input", "attentionSince": updated,
                        "runStartedAt": started, "inboxBucket": "needs_you", "inboxSortAt": updated,
                    ]) { $1 }
                case 3:
                    row.merge([
                        "unread": true, "lastRunFailed": true, "lastAssistantAt": updated,
                        "inboxBucket": "needs_you", "inboxSortAt": updated,
                    ]) { $1 }
                case 4:
                    row.merge([
                        "unread": true, "lastAssistantAt": updated,
                        "inboxBucket": "updates", "inboxSortAt": updated,
                    ]) { $1 }
                case 5:
                    row.merge(["pinnedAt": updated, "inboxBucket": "pinned", "inboxSortAt": updated]) { $1 }
                default:
                    row.merge(["inboxBucket": "earlier", "inboxSortAt": updated]) { $1 }
                }
                return row
            }
        }

        static func summariesJSON(_ rows: [[String: Any]]) -> Data {
            data(["summaries": rows])
        }

        /// The pre-summaries list an older Mac serves from `/chats`.
        static func legacyChatsJSON(_ rows: [[String: Any]]) -> Data {
            data([
                "chats": rows.enumerated().map { index, row in
                    [
                        "id": row["id"] as Any,
                        "workspaceId": row["workspaceId"] as Any,
                        "title": row["title"] as Any,
                        "messages": [Any](),
                        "createdAt": row["createdAt"] as Any,
                        "updatedAt": row["updatedAt"] as Any,
                        "revision": "chat_revision_\(index + 1)",
                    ]
                }
            ])
        }

        static func timestamp(_ date: Date) -> String {
            let formatter = ISO8601DateFormatter()
            formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            return formatter.string(from: date)
        }

        private static func data(_ object: Any) -> Data {
            // Every value here is built above from literals, so serialization cannot fail.
            try! JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        }
    }

    /// One demo Bot's memory, which edits change the way a Mac's would: a delete
    /// touches only the entry it names, a rewrite gives that entry a new id, and
    /// Forget all empties both groups. A retried edit (the same `Idempotency-Key`)
    /// gets its first answer again instead of being applied twice. It starts from
    /// the contract-shaped view each launch.
    private final class AidenDemoBotMemory: Sendable {
        private struct State {
            var view: AidenBotMemory
            var edits = 0
            /// Each successful edit's answer, by `Idempotency-Key`.
            var answered: [String: Data] = [:]
        }

        /// `{ok: true, view}`.
        private struct Answer: Encodable {
            let ok = true
            let view: AidenBotMemory
        }

        private let state: Mutex<State>

        init() {
            let view = try! JSONDecoder().decode(AidenBotMemory.self, from: AidenDemoContent.botMemoryJSON())
            state = Mutex(State(view: view))
        }

        func viewJSON() -> Data {
            state.withLock { (try? JSONEncoder().encode($0.view)) ?? Data() }
        }

        /// `POST /bots/{botId}/memory/edits`: `{ok, view}` after the edit, 404
        /// `memory_entry_not_found` for an entry this view no longer holds, or 422
        /// for a body that is not an edit. A key that already succeeded replays
        /// that answer.
        func apply(_ body: Data?, idempotencyKey: String?) -> (status: Int, json: Data) {
            state.withLock { state in
                if let idempotencyKey, let earlier = state.answered[idempotencyKey] {
                    return (200, earlier)
                }
                guard let body, let request = try? JSONDecoder().decode(AidenBotMemoryEditRequest.self, from: body)
                else {
                    return (
                        422, AidenDemoContent.errorJSON(code: "invalid_request", message: "That is not a memory edit.")
                    )
                }
                guard let edited = state.view.applying(request.edit) else {
                    return (
                        404,
                        AidenDemoContent.errorJSON(
                            code: "memory_entry_not_found",
                            message: "That memory changed since it was read."
                        )
                    )
                }
                state.edits += 1
                state.view = AidenBotMemory(
                    botId: edited.botId,
                    // A new revision per edit, still 16 lowercase hex characters.
                    revision: String(format: "d3e0a1b2%08x", state.edits),
                    readable: edited.readable,
                    memory: Self.renumbering(request.edit, in: edited.memory, target: .memory, edits: state.edits),
                    user: Self.renumbering(request.edit, in: edited.user, target: .user, edits: state.edits),
                    updatedAt: AidenRemoteTimestamp(rawValue: AidenDemoContent.timestamp(Date())) ?? edited.updatedAt
                )
                let answer = (try? JSONEncoder().encode(Answer(view: state.view))) ?? Data()
                if let idempotencyKey { state.answered[idempotencyKey] = answer }
                return (200, answer)
            }
        }

        /// A Mac's entry id hashes the entry's text, so a rewritten entry comes
        /// back under a new id; the others keep theirs.
        private static func renumbering(
            _ edit: AidenBotMemoryEdit,
            in group: AidenBotMemoryGroup,
            target: AidenBotMemoryTarget,
            edits: Int
        ) -> AidenBotMemoryGroup {
            guard case .replace(let editTarget, let entryId, _) = edit, editTarget == target else { return group }
            let entries = group.entries.map { entry in
                guard entry.id == entryId,
                    let renamed = try? AidenBotMemoryEntry(id: String(format: "e1d17ed0%08x", edits), text: entry.text)
                else { return entry }
                return renamed
            }
            return
                (try? AidenBotMemoryGroup(
                    entries: entries,
                    usedChars: group.usedChars,
                    limitChars: group.limitChars,
                    overBudget: group.overBudget
                )) ?? group
        }
    }

    /// A photo already in the composer of every chat, for screens and UI tests that
    /// need one without the photo picker. Only with `-AidenDemoStagedAttachment YES`.
    enum AidenDemoStagedAttachment {
        static var isRequested: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoStagedAttachment")
        }

        static let reference = AidenAttachmentReference(
            id: "att_" + String(repeating: "a", count: 43),
            name: "Screenshot.png",
            mimeType: "image/png",
            kind: .image,
            size: 1_024,
            expiresAt: .distantFuture
        )
    }

    /// A long chat on the studio machine, served a window at a time, for screens
    /// and UI tests that need Load earlier. Only with `-AidenDemoLongChat YES`, so
    /// no other launch sees it. Its newest replies carry fenced code.
    /// What a UI test can ask of a demo run beyond its scenario.
    enum AidenDemoRunOptions {
        /// Every machine offers Read Aloud, and a reply read aloud keeps generating
        /// (for about two minutes) until it's stopped, so a test can see it playing.
        static var readsAloud: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoReadAloud")
        }

        /// Every machine stays on connecting.
        static var connectsSlowly: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoSlowConnect")
        }

        /// Each machine's first chat sits under No workspace, and can be deleted.
        static var hasNoWorkspaceChat: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoNoWorkspaceChat")
        }

        /// The Laptop says it is `aiden serve` on Linux (contract revision 71),
        /// which keeps no pages and can't keep itself awake.
        static var laptopIsLinuxServer: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoLaptopLinuxServer")
        }

        /// The scenario's first machine, the default, can't be reached.
        static var defaultMachineIsOffline: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoDefaultOffline")
        }

        /// Scout asks to run a command a while after its chat first listens, so a
        /// test can have the keyboard up when the approval arrives.
        static var raisesALateBotApproval: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoLateBotApproval")
        }

        /// The same for the Inbox's "Fix the flaky upload test": its run asks for
        /// approval `lateApprovalDelay` after the chat first looks for it.
        static var raisesALateChatApproval: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoLateChatApproval")
        }

        nonisolated(unsafe) private static var firstChatLook: Date?

        /// How long the chat's first look at its run still has to wait. Later
        /// looks wait for the same moment.
        static func secondsUntilTheLateChatApproval(now: Date = Date()) -> TimeInterval {
            firstListenLock.lock()
            defer { firstListenLock.unlock() }
            let start = firstChatLook ?? now
            firstChatLook = start
            return lateApprovalDelay - now.timeIntervalSince(start)
        }

        static let lateApprovalDelay: TimeInterval = 12
        nonisolated(unsafe) private static var firstListen: Date?
        private static let firstListenLock = NSLock()

        /// True from `lateApprovalDelay` after the chat's first listen.
        static func lateApprovalIsDue(now: Date = Date()) -> Bool {
            firstListenLock.lock()
            defer { firstListenLock.unlock() }
            let start = firstListen ?? now
            firstListen = start
            return now.timeIntervalSince(start) >= lateApprovalDelay
        }
    }

    enum AidenDemoLongChat {
        static let chatId = "chat_studio_8"

        static var isRequested: Bool {
            ProcessInfo.processInfo.arguments.contains("-AidenDemoLongChat")
        }

        static func window(for url: URL) -> Data? {
            let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
            let limit = Int(query.first { $0.name == "limit" }?.value ?? "") ?? 50
            let before = query.first { $0.name == "before" }?.value
            let all = messages
            let end = before.flatMap { cursor in all.firstIndex { ($0["id"] as? String) == cursor } } ?? all.count
            let start = max(0, end - limit)
            let iso = ISO8601DateFormatter()
            iso.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            let created = iso.string(from: Date().addingTimeInterval(-8 * 3600))
            let updated = iso.string(from: Date().addingTimeInterval(-60))
            let object: [String: Any] = [
                "chatId": chatId, "revision": "rev_long", "messages": Array(all[start..<end]), "hasOlder": start > 0,
                "workspaceId": "workspace_app", "title": "Rename the onboarding assets",
                "createdAt": created, "updatedAt": updated,
            ]
            return try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])
        }

        static let messages: [[String: Any]] = {
            let iso = ISO8601DateFormatter()
            iso.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
            let base = Date().addingTimeInterval(-7 * 3600)
            let paragraphs = [
                "Short answer: yes.",
                "I checked the onboarding assets and the naming is inconsistent between the light and dark sets, which is why the catalog shows two entries for each illustration.",
                "Here is what I would do.\n\n- Rename every asset to the kebab-case form\n- Move the dark variants into the same catalog entry\n- Drop the three unused illustrations\n\nNone of this changes behaviour, so it is safe to land on its own.",
                "The longer version: the asset catalog treats a name with a space as a different key from the same name with a hyphen. The loader normalises the key at runtime, so nothing broke, but the Xcode asset preview shows duplicates and the lint step complains. Renaming fixes both.",
            ]
            let codeReply =
                "Here is the rename as a small script.\n\n```swift\nlet assetName = name\n    .replacingOccurrences(of: \" \", with: \"-\")\n    .lowercased()\nprint(assetName)\n```\n\nAnd the command that checks the catalog, which is long enough that it needs to scroll sideways instead of wrapping:\n\n```sh\nxcrun actool --output-format human-readable-text --notices --warnings --platform iphonesimulator --minimum-deployment-target 26.0 Assets.xcassets\n```\n\nThat is all it takes."
            let tools: [(String, String?)] = [
                ("read_file", "AidenOnboardingArtwork.swift"), ("grep", "onboarding-art in ios"),
                ("read_file", "Assets.xcassets/Contents.json"),
                ("list_dir", "Resources"), ("read_file", "AidenOnboardingVignettes.swift"),
                ("run_command", "git status"),
                ("edit_file", "AidenOnboardingArtwork.swift"), ("run_command", "swift test"), ("glob", "**/*.imageset"),
                ("read_file", "AidenPairingView.swift"), ("grep", "Image(\"onboarding"), ("web_search", nil),
            ]
            func step(_ n: Int, _ i: Int, offset: Int, failed: Bool = false) -> [String: Any] {
                let (name, detail) = tools[i % tools.count]
                var d: [String: Any] = [
                    "id": "tool-\(n)", "order": n - 1, "kind": "tool", "toolCallId": "call-\(n)", "toolName": name,
                    "label": name, "status": failed ? "failed" : "completed",
                    "startedAt": 1000 + n, "updatedAt": 1000 + n, "finishedAt": 1000 + n, "contentOffset": offset,
                ]
                if let detail { d["detail"] = detail }
                return d
            }
            var out: [[String: Any]] = []
            let turns = 70
            for turn in 0..<turns {
                let t = base.addingTimeInterval(Double(turn) * 240)
                out.append([
                    "id": "m\(turn * 2 + 1)", "role": "user", "createdAt": iso.string(from: t),
                    "text": turn % 4 == 0
                        ? "Can you also check turn \(turn)? The names still look odd in the dark set and I would like a second opinion before I ship."
                        : "Turn \(turn).",
                ])
                let p1 = paragraphs[turn % paragraphs.count]
                let p2 = paragraphs[(turn + 2) % paragraphs.count]
                let text = turn >= turns - 2 ? codeReply : (turn % 3 == 1 ? p1 : p1 + "\n\n" + p2)
                var message: [String: Any] = [
                    "id": "m\(turn * 2 + 2)", "role": "assistant", "text": text,
                    "createdAt": iso.string(from: t.addingTimeInterval(60)),
                ]
                let isLast = turn == turns - 1
                if turn % 3 == 0 || isLast {
                    let firstRun = isLast ? 14 : 3 + (turn % 9)
                    let secondRun = isLast ? 9 : 2 + (turn % 4)
                    var steps: [[String: Any]] = []
                    var n = 1
                    for i in 0..<firstRun {
                        steps.append(step(n, i, offset: 0))
                        n += 1
                    }
                    let split = (p1 + "\n\n").utf16.count
                    if text.utf16.count > split, text != codeReply {
                        for i in 0..<secondRun {
                            steps.append(step(n, i + 4, offset: split, failed: isLast && i == secondRun - 2))
                            n += 1
                        }
                    }
                    message["timeline"] =
                        [
                            "version": 3, "generationId": "gen-\(turn)", "status": "completed",
                            "startedAt": 1000, "finishedAt": 2000, "steps": steps,
                        ] as [String: Any]
                }
                out.append(message)
            }
            return out
        }()
    }

    /// The chats a demo Mac has been told are read, applied to its summaries.
    private final class AidenDemoReadChats: @unchecked Sendable {
        private let lock = NSLock()
        private let base: Data
        private var read: Set<String> = []

        init(summaries: Data) { base = summaries }

        func markRead(_ chatId: String) {
            lock.lock()
            read.insert(chatId)
            lock.unlock()
        }

        func summaries() -> Data {
            lock.lock()
            let read = self.read
            lock.unlock()
            guard !read.isEmpty,
                var object = try? JSONSerialization.jsonObject(with: base) as? [String: Any],
                let rows = object["summaries"] as? [[String: Any]]
            else { return base }
            object["summaries"] = rows.map { row -> [String: Any] in
                guard let id = row["id"] as? String, read.contains(id) else { return row }
                var row = row
                row["unread"] = false
                return row
            }
            return (try? JSONSerialization.data(withJSONObject: object)) ?? base
        }
    }
#endif
