import Foundation

/// The models and connectors the task editor offers. They count as current
/// only from the last read that worked; the models stay on screen while they
/// are read again, and the connectors, which a task is granted, don't.
struct AidenScheduledInventoryMachine: Equatable, Sendable {
    enum State: Equatable, Sendable {
        case unavailable
        case loading(AidenModelCatalog?)
        case stale(AidenModelCatalog)
        case current(AidenModelCatalog, [AidenScheduledMcpServer])
    }

    enum Event: Equatable, Sendable {
        case load
        case loaded(AidenModelCatalog, [AidenScheduledMcpServer])
        case failed
        /// This phone may no longer change tasks.
        case lostAccess
    }

    private(set) var state: State = .unavailable

    var catalog: AidenModelCatalog? {
        switch state {
        case .unavailable: nil
        case .loading(let catalog): catalog
        case .stale(let catalog), .current(let catalog, _): catalog
        }
    }

    var servers: [AidenScheduledMcpServer] {
        if case .current(_, let servers) = state { return servers }
        return []
    }

    var isCurrent: Bool {
        if case .current = state { return true }
        return false
    }

    mutating func handle(_ event: Event) {
        switch (state, event) {
        case (.unavailable, .load), (.loading, .load), (.stale, .load), (.current, .load):
            state = .loading(catalog)
        case (.loading, .loaded(let catalog, let servers)):
            state = .current(catalog, servers)
        case (.loading, .failed), (.stale, .failed), (.current, .failed):
            // A failed list read says nothing about the connectors either.
            state = catalog.map(State.stale) ?? .unavailable
        case (.unavailable, .failed):
            break
        case (.unavailable, .lostAccess), (.loading, .lostAccess), (.stale, .lostAccess), (.current, .lostAccess):
            state = .unavailable
        case (.unavailable, .loaded), (.stale, .loaded), (.current, .loaded):
            // Access went while it was read.
            AidenMachineTrace.refused(event, in: state, by: Self.self)
        }
    }
}
