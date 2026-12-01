import ActriumIPC
import Foundation
import SwiftProtobuf

nonisolated struct RealmServiceLegacyUploads<Peer> {
    static var begin: String { "actrium.responses.v1.ResponsesService.BeginUpload" }
    static var finish: String { "actrium.responses.v1.ResponsesService.FinishUpload" }
    static var cancel: String { "actrium.responses.v1.ResponsesService.CancelStream" }

    private struct Pin {
        let peer: Peer
        let expiration: ContinuousClock.Instant
    }

    private static var pinLifetime: Duration { .seconds(300) }
    private static var maxCompletedPins: Int { 16 }

    private var pins: [String: Pin] = [:]
    private var completed: [String: Pin] = [:]
    private(set) var beginning = 0

    mutating func reserveBegin() throws {
        let now = ContinuousClock.now
        pins = pins.filter { $0.value.expiration > now }
        completed = completed.filter { $0.value.expiration > now }
        guard pins.count + beginning < 16 else {
            throw RealmServiceError(message: "Too many pending Service uploads.")
        }
        beginning += 1
    }

    mutating func finishBegin() { beginning -= 1 }

    mutating func register(_ ack: Data, peer: Peer, now: ContinuousClock.Instant = .now) throws {
        let response = try ResponsesUploadRouting_BeginResult(serializedBytes: ack)
        guard case .stream(let stream) = response.outcome else { return }
        guard RealmServiceEventSubscription.isValidStreamID(stream.streamID), pins[stream.streamID] == nil,
              completed[stream.streamID].map({ $0.expiration <= now }) ?? true else {
            throw RealmServiceError(message: "The Service returned an invalid or already active upload stream ID.")
        }
        completed.removeValue(forKey: stream.streamID)
        pins[stream.streamID] = Pin(peer: peer, expiration: now + Self.pinLifetime)
    }

    mutating func peer(
        for streamId: String, includeCompleted: Bool = false, now: ContinuousClock.Instant = .now
    ) -> Peer? {
        if let pin = pins[streamId] {
            if pin.expiration > now {
                pins[streamId] = Pin(peer: pin.peer, expiration: now + Self.pinLifetime)
                return pin.peer
            }
            pins.removeValue(forKey: streamId)
        }
        guard includeCompleted, let pin = completed[streamId] else { return nil }
        if pin.expiration > now { return pin.peer }
        completed.removeValue(forKey: streamId)
        return nil
    }

    mutating func finish(
        _ streamId: String, response: Data, now: ContinuousClock.Instant = .now
    ) throws {
        let result = try ResponsesUploadRouting_FinishResult(serializedBytes: response)
        guard case .fileID = result.outcome, let pin = pins.removeValue(forKey: streamId) else { return }
        // A completed upload can be retried against the same Actor without
        // taking an active-upload slot or accepting further chunks.
        if completed.count >= Self.maxCompletedPins,
           let oldest = completed.min(by: { $0.value.expiration < $1.value.expiration }) {
            completed.removeValue(forKey: oldest.key)
        }
        completed[streamId] = Pin(peer: pin.peer, expiration: now + Self.pinLifetime)
    }

    mutating func cancel(_ streamId: String) { pins.removeValue(forKey: streamId) }

    mutating func clear() {
        pins.removeAll()
        completed.removeAll()
    }
}
