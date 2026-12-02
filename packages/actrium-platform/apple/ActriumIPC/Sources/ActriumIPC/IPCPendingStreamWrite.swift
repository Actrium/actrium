import Foundation

final class IPCPendingStreamWrite: @unchecked Sendable {
    private enum State {
        case pending
        case waiting(CheckedContinuation<Void, Error>)
        case writing(CheckedContinuation<Void, Error>)
        case finished(Error?)
    }

    private let lock = NSLock()
    private var state = State.pending

    var isWaiting: Bool {
        lock.withLock {
            if case .waiting = state { return true }
            return false
        }
    }

    @MainActor
    func wait(until deadline: DispatchTime, enqueue: (@escaping @Sendable (Error?) -> Void) throws -> Void) async throws {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                guard install(continuation) else { return }
                do {
                    try enqueue { [self] error in finish(error) }
                } catch {
                    finish(error)
                    return
                }
                DispatchQueue.global().asyncAfter(deadline: deadline) { [weak self] in
                    self?.finish(IPCError.writeTimedOut, beforeWrite: true)
                }
            }
        } onCancel: {
            finish(CancellationError(), beforeWrite: true)
        }
    }

    func begin(before deadline: DispatchTime) -> Bool {
        guard DispatchTime.now() < deadline else {
            finish(IPCError.writeTimedOut, beforeWrite: true)
            return false
        }
        return lock.withLock {
            guard case .waiting(let continuation) = state else { return false }
            state = .writing(continuation)
            return true
        }
    }

    private func install(_ continuation: CheckedContinuation<Void, Error>) -> Bool {
        let previous = lock.withLock {
            let previous = state
            if case .pending = state { state = .waiting(continuation) }
            return previous
        }
        if case .finished(let error) = previous {
            resume(continuation, error: error)
            return false
        }
        return true
    }

    private func finish(_ error: Error?, beforeWrite: Bool = false) {
        let continuation: CheckedContinuation<Void, Error>? = lock.withLock {
            let continuation: CheckedContinuation<Void, Error>?
            switch state {
            case .pending: continuation = nil
            case .waiting(let value): continuation = value
            case .writing(let value) where !beforeWrite: continuation = value
            case .writing, .finished: return nil
            }
            state = .finished(error)
            return continuation
        }
        if let continuation { resume(continuation, error: error) }
    }

    private func resume(_ continuation: CheckedContinuation<Void, Error>, error: Error?) {
        if let error { continuation.resume(throwing: error) }
        else { continuation.resume() }
    }
}
