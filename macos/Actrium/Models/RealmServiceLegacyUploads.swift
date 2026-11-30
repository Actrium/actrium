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

    private var pins: [String: Pin] = [:]
    private(set) var beginning = 0

    mutating func reserveBegin() throws {
        let now = ContinuousClock.now
        pins = pins.filter { $0.value.expiration > now }
        guard pins.count + beginning < 16 else {
            throw RealmServiceError(message: "Too many pending Service uploads.")
        }
        beginning += 1
    }

    mutating func finishBegin() { beginning -= 1 }

    mutating func register(_ ack: Data, peer: Peer, now: ContinuousClock.Instant = .now) throws {
        let response = try ResponsesUploadRouting_BeginResult(serializedBytes: ack)
        guard case .stream(let stream) = response.outcome else { return }
        guard RealmServiceEventSubscription.isValidStreamID(stream.streamID), pins[stream.streamID] == nil else {
            throw RealmServiceError(message: "The Service returned an invalid or already active upload stream ID.")
        }
        pins[stream.streamID] = Pin(peer: peer, expiration: now + .seconds(300))
    }

    mutating func peer(for streamId: String, now: ContinuousClock.Instant = .now) -> Peer? {
        guard let pin = pins[streamId] else { return nil }
        guard pin.expiration > now else {
            pins.removeValue(forKey: streamId)
            return nil
        }
        pins[streamId] = Pin(peer: pin.peer, expiration: now + .seconds(300))
        return pin.peer
    }

    mutating func finish(_ streamId: String, response: Data) throws {
        let result = try ResponsesUploadRouting_FinishResult(serializedBytes: response)
        if case .fileID = result.outcome { cancel(streamId) }
    }

    mutating func cancel(_ streamId: String) { pins.removeValue(forKey: streamId) }

    mutating func clear() { pins.removeAll() }
}
