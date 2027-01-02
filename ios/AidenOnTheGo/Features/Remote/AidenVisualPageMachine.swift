import Foundation

/// One full-screen page: asked for, drawing in its web view, shown, or given up
/// on. A page being reloaded after its process died keeps its id.
struct AidenVisualPageMachine: Equatable, Sendable {
    typealias ID = Int

    enum State: Equatable, Sendable {
        case loading(ID)
        case document(ID, html: String, outdated: Bool, isDrawn: Bool)
        case failed(String)
    }

    enum Event: Equatable, Sendable {
        case load
        case loaded(ID, AidenVisualDocumentLoad)
        /// The page said it is ready, or took too long to say so.
        case drawn(ID)
        case stopped(ID, String)
    }

    private(set) var state: State = .loading(0)
    private var lastID: ID = 0

    /// Returns the id of the newest request, which its answer comes back with.
    @discardableResult
    mutating func handle(_ event: Event) -> ID {
        switch (event, state) {
        case (.load, .loading), (.load, .document), (.load, .failed):
            lastID += 1
            state = .loading(lastID)

        case (.loaded(let id, let result), .loading(let current)) where id == current:
            switch result {
            case .live(let html): state = .document(id, html: html, outdated: false, isDrawn: false)
            case .cached(let html): state = .document(id, html: html, outdated: true, isDrawn: false)
            case .failed(let message): state = .failed(message)
            }

        case (.drawn(let id), .document(let current, let html, let outdated, _)) where id == current:
            state = .document(id, html: html, outdated: outdated, isDrawn: true)

        case (.stopped(let id, let message), .document(let current, _, _, _)) where id == current:
            state = .failed(message)

        case (.loaded, .loading), (.loaded, .document), (.loaded, .failed),
             (.drawn, .loading), (.drawn, .document), (.drawn, .failed),
             (.stopped, .loading), (.stopped, .document), (.stopped, .failed):
            break
        }
        return lastID
    }
}
