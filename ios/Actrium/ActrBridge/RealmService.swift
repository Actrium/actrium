import Foundation
import React

/// iOS Realm Service React Native module. In-process counterpart of the macOS
/// ViewService module (macos/ActriumViewService/XPCNativeModules.swift): the JS
/// contract (`NativeModules.RealmService`, the `realmServiceEvent` event) is
/// identical, but the bindings run in this process, so calls hop straight to
/// `RealmServiceBindings` instead of crossing XPC.
///
/// Not ported from the macOS module: ACTR Discovery (`discover`).
@objc(RealmService)
final class RealmService: RCTEventEmitter {
    private struct WeakModuleReference {
        weak var value: RealmService?
    }

    /// Per-window, per-tab module registry. Tabs sharing one fingerprint share
    /// one RN bridge; a single "last created wins" pointer would misroute
    /// events, so every JS call registers its module for its Guest session (the
    /// ActrBridge pattern). Restored tabs can reuse a UUID in two windows, so a
    /// windowed registration wins over the legacy tab-only entry.
    private static var instancesByTab: [String: WeakModuleReference] = [:]
    private static let registryLock = NSLock()
    /// Last-created module, kept as the fallback route for tabs that never
    /// issued a call (or whose module was deallocated).
    private static weak var activeInstance: RealmService?

    private var hasListeners = false

    override init() {
        super.init()
        Self.registryLock.lock()
        Self.activeInstance = self
        Self.registryLock.unlock()
    }

    // MARK: - Event emission (wired from BrowserViewModel.init)

    /// A Service event for a tab's declared event subscription. Field-for-field
    /// identical to the macOS module's `emit(_:tabId:)`.
    static func emit(_ event: RealmServiceEvent, tabId: String, windowId: String? = nil) {
        DispatchQueue.main.async {
            guard let instance = module(forTab: tabId, windowId: windowId), instance.hasListeners else { return }
            var body: [String: Any] = [
                "tabId": tabId,
                "subscriptionId": event.subscriptionId.uuidString,
                "event": event.event,
                "payloadBase64": event.payload.base64EncodedString(),
            ]
            if let windowId { body["windowId"] = windowId }
            instance.sendEvent(withName: "realmServiceEvent", body: body)
        }
    }

    /// One DataStream reply chunk (or its terminal failure). The binding hands
    /// reply chunks over as `RealmServiceEvent` with `event` carrying the
    /// stream ID, matching the macOS `emitReplyChunk(_:tabId:)` body.
    static func emitReply(_ event: RealmServiceEvent, tabId: String, windowId: String? = nil) {
        DispatchQueue.main.async {
            guard let instance = module(forTab: tabId, windowId: windowId), instance.hasListeners else { return }
            var body: [String: Any] = [
                "tabId": tabId,
                "subscriptionId": event.subscriptionId.uuidString,
                "streamId": event.event,
                "sequence": String(event.sequence),
                "payloadBase64": event.payload.base64EncodedString(),
            ]
            if let windowId { body["windowId"] = windowId }
            if let failure = event.failure {
                body["error"] = failure.message
                body["errorCode"] = failure.code
            }
            instance.sendEvent(withName: "realmServiceEvent", body: body)
        }
    }

    private static func registryKey(_ tabId: String, windowId: String?) -> String {
        guard let windowId else { return tabId }
        return "\(tabId)|\(windowId)"
    }

    /// The module owning the given Guest session, falling back to the tab-only
    /// entry and then to the last-created module.
    private static func module(forTab tabId: String, windowId: String? = nil) -> RealmService? {
        registryLock.lock()
        let key = registryKey(tabId, windowId: windowId)
        var registered = instancesByTab[key]?.value
        if instancesByTab[key] != nil && registered == nil {
            // Lazy cleanup of stale weak entries.
            instancesByTab.removeValue(forKey: key)
        }
        if registered == nil, windowId != nil {
            // Fall back to a legacy registration that predates windowed roots.
            registered = instancesByTab[tabId]?.value
        }
        let fallback = activeInstance
        registryLock.unlock()
        return registered ?? fallback
    }

    private static func register(_ module: RealmService, forTab tabId: String, windowId: String? = nil) {
        registryLock.lock()
        instancesByTab[registryKey(tabId, windowId: windowId)] = WeakModuleReference(value: module)
        registryLock.unlock()
    }

    // MARK: - RCTEventEmitter

    override func startObserving() {
        hasListeners = true
    }

    override func stopObserving() {
        hasListeners = false
    }

    @objc override static func requiresMainQueueSetup() -> Bool {
        true
    }

    override func supportedEvents() -> [String] {
        ["realmServiceEvent"]
    }

    // MARK: - Bridge methods

    @objc(call:route:payloadBase64:timeoutMs:resolver:rejecter:)
    func call(
        _ tabId: String,
        route: String,
        payloadBase64: String,
        timeoutMs: NSNumber,
        resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        call(tabId, windowId: nil, route: route, payloadBase64: payloadBase64,
             timeoutMs: timeoutMs, resolve: resolve, reject: reject)
    }

    @objc(call:windowId:route:payloadBase64:timeoutMs:resolver:rejecter:)
    func callInWindow(
        _ tabId: String,
        windowId: String,
        route: String,
        payloadBase64: String,
        timeoutMs: NSNumber,
        resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        call(tabId, windowId: windowId, route: route, payloadBase64: payloadBase64,
             timeoutMs: timeoutMs, resolve: resolve, reject: reject)
    }

    private func call(
        _ tabId: String,
        windowId: String?,
        route: String,
        payloadBase64: String,
        timeoutMs: NSNumber,
        resolve: @escaping RCTPromiseResolveBlock,
        reject: @escaping RCTPromiseRejectBlock
    ) {
        let parsedWindowId: UUID?
        do {
            parsedWindowId = try Self.parsedWindowId(windowId)
        } catch {
            reject("invalid_service_call", "Invalid Service call arguments.", nil)
            return
        }
        guard let tabUUID = UUID(uuidString: tabId),
              let payload = Data(base64Encoded: payloadBase64),
              (1 ... 300_000).contains(timeoutMs.intValue) else {
            reject("invalid_service_call", "Invalid Service call arguments.", nil)
            return
        }
        Self.register(self, forTab: tabId, windowId: windowId)
        let request = RealmServiceCall(route: route, payload: payload, timeoutMs: Int64(timeoutMs.intValue))
        Task { @MainActor in
            do {
                let data = try await RealmServiceBindings.shared.call(
                    request, tabId: tabUUID, windowId: parsedWindowId
                )
                resolve(["payloadBase64": data.base64EncodedString()])
            } catch let failure as RealmServiceFailure {
                reject(failure.code, failure.message, nil)
            } catch {
                reject("realm_service_call_failed", error.localizedDescription, error)
            }
        }
    }

    /// Renderer file upload for one cached attachment. Field-for-field identical
    /// to the macOS ViewService module (`XPCNativeModules.swift`), except the
    /// binding runs in this process. `open` returns the request ID as the
    /// `uploadId`, matching the macOS RendererProcessPool reply.
    @objc(upload:request:resolver:rejecter:)
    func upload(
        _ tabId: String,
        request: NSDictionary,
        resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        let base64 = request["payloadBase64"] as? String ?? ""
        let fileId = (request["fileId"] as? String).flatMap(UUID.init(uuidString:))
        // A 7 MiB inline payload encodes to this many base64 characters.
        let maxBase64Bytes = 4 * ((7 * 1024 * 1024 + 2) / 3)
        guard let rawAction = request["action"] as? String,
              let action = RealmServiceCall.Upload.Action(rawValue: rawAction),
              let reloadKey = (request["reloadKey"] as? NSNumber)?.intValue, reloadKey >= 0,
              let timeoutMs = (request["timeoutMs"] as? NSNumber)?.intValue,
              (1...300_000).contains(timeoutMs), base64.utf8.count <= maxBase64Bytes,
              request["fileId"] == nil || (fileId != nil && action == .send && request["payloadBase64"] == nil),
              let payload = Data(base64Encoded: base64),
              let tabUUID = UUID(uuidString: tabId) else {
            reject("invalid_service_upload", "Invalid Service upload arguments.", nil)
            return
        }
        let upload = RealmServiceCall.Upload(
            action: action, reloadKey: reloadKey,
            id: (request["uploadId"] as? String).flatMap(UUID.init(uuidString:)),
            streamId: request["streamId"] as? String,
            chunkSize: (request["chunkSize"] as? NSNumber)?.intValue,
            fileId: fileId
        )
        let call = RealmServiceCall(
            id: UUID(), route: request["route"] as? String ?? "", payload: payload,
            timeoutMs: Int64(timeoutMs), upload: upload
        )
        Self.register(self, forTab: tabId)
        Task { @MainActor in
            do {
                let data = try await RealmServiceBindings.shared.upload(call, tabId: tabUUID)
                var result: [String: Any] = ["payloadBase64": data.base64EncodedString()]
                if action == .open { result["uploadId"] = call.id.uuidString }
                resolve(result)
            } catch let failure as RealmServiceFailure {
                reject("realm_service_call_failed", failure.message, failure)
            } catch {
                reject("realm_service_call_failed", error.localizedDescription, error)
            }
        }
    }

    @objc(subscribeServiceEvents:events:resolver:rejecter:)
    func subscribeServiceEvents(
        _ tabId: String,
        events: [String],
        resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        subscribeServiceEvents(tabId, windowId: nil, events: events, resolve: resolve, reject: reject)
    }

    @objc(subscribeServiceEvents:windowId:events:resolver:rejecter:)
    func subscribeServiceEventsInWindow(
        _ tabId: String,
        windowId: String,
        events: [String],
        resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        subscribeServiceEvents(tabId, windowId: windowId, events: events, resolve: resolve, reject: reject)
    }

    private func subscribeServiceEvents(
        _ tabId: String,
        windowId: String?,
        events: [String],
        resolve: @escaping RCTPromiseResolveBlock,
        reject: @escaping RCTPromiseRejectBlock
    ) {
        let parsedWindowId: UUID?
        do {
            parsedWindowId = try Self.parsedWindowId(windowId)
        } catch {
            reject("invalid_service_event", "Invalid window ID.", nil)
            return
        }
        guard let tabUUID = UUID(uuidString: tabId),
              !events.isEmpty, events.allSatisfy({ !$0.isEmpty }) else {
            reject("invalid_service_event", "A Service event subscription needs declared event names.", nil)
            return
        }
        Self.register(self, forTab: tabId, windowId: windowId)
        subscribe(tabId: tabUUID, windowId: parsedWindowId,
                  subscription: RealmServiceEventSubscription(events: events),
                  resolve: resolve, reject: reject)
    }

    @objc(subscribeServiceStream:streamId:resolver:rejecter:)
    func subscribeServiceStream(
        _ tabId: String,
        streamId: String,
        resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        subscribeServiceStream(tabId, windowId: nil, streamId: streamId, resolve: resolve, reject: reject)
    }

    @objc(subscribeServiceStream:windowId:streamId:resolver:rejecter:)
    func subscribeServiceStreamInWindow(
        _ tabId: String,
        windowId: String,
        streamId: String,
        resolver resolve: @escaping RCTPromiseResolveBlock,
        rejecter reject: @escaping RCTPromiseRejectBlock
    ) {
        subscribeServiceStream(tabId, windowId: windowId, streamId: streamId, resolve: resolve, reject: reject)
    }

    private func subscribeServiceStream(
        _ tabId: String,
        windowId: String?,
        streamId: String,
        resolve: @escaping RCTPromiseResolveBlock,
        reject: @escaping RCTPromiseRejectBlock
    ) {
        let parsedWindowId: UUID?
        do {
            parsedWindowId = try Self.parsedWindowId(windowId)
        } catch {
            reject("invalid_service_stream_id", "Invalid window ID.", nil)
            return
        }
        guard let tabUUID = UUID(uuidString: tabId),
              RealmServiceEventSubscription.isValidStreamID(streamId) else {
            reject("invalid_service_stream_id", "Invalid Service DataStream ID.", nil)
            return
        }
        Self.register(self, forTab: tabId, windowId: windowId)
        subscribe(tabId: tabUUID, windowId: parsedWindowId,
                  subscription: RealmServiceEventSubscription(events: [], streamId: streamId),
                  resolve: resolve, reject: reject)
    }

    private func subscribe(
        tabId: UUID,
        windowId: UUID?,
        subscription: RealmServiceEventSubscription,
        resolve: @escaping RCTPromiseResolveBlock,
        reject: @escaping RCTPromiseRejectBlock
    ) {
        Task { @MainActor in
            do {
                try await RealmServiceBindings.shared.subscribe(
                    subscription, tabId: tabId, windowId: windowId
                )
                resolve(subscription.id.uuidString)
            } catch let failure as RealmServiceFailure {
                reject(failure.code, failure.message, nil)
            } catch {
                reject("realm_service_subscribe_failed", error.localizedDescription, error)
            }
        }
    }

    @objc(unsubscribeServiceEvents:subscriptionId:)
    func unsubscribeServiceEvents(_ tabId: String, subscriptionId: String) {
        unsubscribeServiceEvents(tabId, windowId: nil, subscriptionId: subscriptionId)
    }

    @objc(unsubscribeServiceEvents:windowId:subscriptionId:)
    func unsubscribeServiceEventsInWindow(_ tabId: String, windowId: String, subscriptionId: String) {
        unsubscribeServiceEvents(tabId, windowId: windowId, subscriptionId: subscriptionId)
    }

    private func unsubscribeServiceEvents(_ tabId: String, windowId: String?, subscriptionId: String) {
        // Unsubscribe is best-effort: the JS cleanup path must not fail on a
        // stale or malformed ID, so unparseable input is dropped silently.
        let parsedWindowId: UUID?
        do {
            parsedWindowId = try Self.parsedWindowId(windowId)
        } catch {
            return
        }
        guard let tabUUID = UUID(uuidString: tabId),
              let subscriptionUUID = UUID(uuidString: subscriptionId) else { return }
        Task { @MainActor in
            RealmServiceBindings.shared.unsubscribe(
                subscriptionUUID, tabId: tabUUID, windowId: parsedWindowId
            )
        }
    }

    private struct InvalidWindowID: Error {}

    /// A missing window ID is legacy (macOS or pre-window roots); a present but
    /// malformed one must not fall back to an unscoped binding.
    private static func parsedWindowId(_ windowId: String?) throws -> UUID? {
        guard let windowId else { return nil }
        guard let parsed = UUID(uuidString: windowId) else { throw InvalidWindowID() }
        return parsed
    }
}
