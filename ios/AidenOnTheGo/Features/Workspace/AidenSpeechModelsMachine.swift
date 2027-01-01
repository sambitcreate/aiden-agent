import Foundation

/// The computer's speech models: read, followed while one downloads, and
/// changed from here. A change drops the read that is out, so a slow one
/// can't put a cancelled download or an old choice back.
struct AidenSpeechModelsMachine: Equatable, Sendable {
    typealias Token = Int

    enum Change: Equatable, Sendable {
        case download(String)
        case cancelDownload(String)
        case select(String)
    }

    enum Request: Equatable, Sendable {
        case read(Token)
        case change(Token, Change)

        var token: Token {
            switch self {
            case .read(let token), .change(let token, _): token
            }
        }
    }

    enum State: Equatable, Sendable {
        /// Nothing has been read. `failure` is why, once a try has ended.
        case unread(Request?, failure: String?)
        /// The last answer stands through a failure, which shows beside it.
        case shown(AidenSpeechStatus, Request?, failure: String?)
    }

    enum Event: Equatable, Sendable {
        case load
        case change(Change)
        case answered(Token, AidenSpeechStatus)
        case failed(Token, String)
        case cancelled(Token)
    }

    enum Effect: Equatable, Sendable {
        case send(Request)
    }

    private(set) var state: State = .unread(nil, failure: nil)
    private var lastToken: Token = 0

    var status: AidenSpeechStatus? {
        if case .shown(let status, _, _) = state { return status }
        return nil
    }

    var failure: String? {
        switch state {
        case .unread(_, let failure), .shown(_, _, let failure): failure
        }
    }

    var request: Request? {
        switch state {
        case .unread(let request, _), .shown(_, let request, _): request
        }
    }

    var change: Change? {
        if case .change(_, let change) = request { return change }
        return nil
    }

    private mutating func token() -> Token {
        lastToken += 1
        return lastToken
    }

    mutating func handle(_ event: Event) -> [Effect] {
        switch (state, event) {
        case (.unread(_, let failure), .load):
            let request = Request.read(token())
            state = .unread(request, failure: failure)
            return [.send(request)]
        case (.shown(_, .change, _), .load):
            // The change's answer is the whole status, and newer than a read.
            return []
        case (.shown(let status, nil, let failure), .load), (.shown(let status, .read, let failure), .load):
            let request = Request.read(token())
            state = .shown(status, request, failure: failure)
            return [.send(request)]

        case (.shown(let status, _, let failure), .change(let change)):
            let request = Request.change(token(), change)
            state = .shown(status, request, failure: failure)
            return [.send(request)]
        case (.unread, .change):
            AidenMachineTrace.refused(event, in: state, by: Self.self)
            return []

        case (_, .answered(let token, let status)):
            guard request?.token == token else { return [] }
            state = .shown(status, nil, failure: nil)
            return []
        case (.unread(let request, _), .failed(let token, let message)):
            if request?.token == token { state = .unread(nil, failure: message) }
            return []
        case (.shown(let status, let request, _), .failed(let token, let message)):
            if request?.token == token { state = .shown(status, nil, failure: message) }
            return []
        case (.unread(let request, let failure), .cancelled(let token)):
            if request?.token == token { state = .unread(nil, failure: failure) }
            return []
        case (.shown(let status, let request, let failure), .cancelled(let token)):
            if request?.token == token { state = .shown(status, nil, failure: failure) }
            return []
        }
    }
}
