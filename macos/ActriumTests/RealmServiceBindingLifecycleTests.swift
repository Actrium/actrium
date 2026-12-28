import ActrBindings
import ActriumIPC
import Foundation
import os
import Testing
@testable import Actrium

actor ControlledRealmServiceBinding: RealmServiceReplyStreaming {
    let id = UUID()
    private var subscribeContinuation: CheckedContinuation<Void, Error>?
    private var subscribeGeneration: UInt64 = 0
    private var completesSubscribeImmediately = false
    private(set) var suspendCount = 0
    private var replyTeardown: CheckedContinuation<Void, Never>?
    private var pendingReplyRegistration: CheckedContinuation<Void, Never>?
    private var pausesNextReplyRegistration = false
    private(set) var replyRegistrationCount = 0

    func call(_ request: RealmServiceCall) async throws -> Data {
        Data()
    }

    func setCompletesSubscribeImmediately() {
        completesSubscribeImmediately = true
    }

    func subscribe(events: [String], generation: UInt64) async throws {
        subscribeGeneration = max(subscribeGeneration, generation)
        if completesSubscribeImmediately { return }
        try await withCheckedThrowingContinuation { continuation in
            subscribeContinuation = continuation
        }
    }

    func waitUntilSubscribeStarts() async {
        while subscribeContinuation == nil {
            await Task.yield()
        }
    }

    func completeSubscribe(with result: Result<Void, Error>) {
        let continuation = subscribeContinuation
        subscribeContinuation = nil
        continuation?.resume(with: result)
    }

    func suspendEvents(ifGeneration generation: UInt64) {
        guard generation >= subscribeGeneration else { return }
        suspendCount += 1
    }

    func stop() {}

    func registerReplyStream(
        _ streamId: String, subscriptionId: UUID,
        deliver: @escaping @Sendable (ActrBindings.DataChunk) async -> Void,
        fail: @escaping @Sendable (RealmServiceFailure) async -> Void
    ) async throws {
        replyRegistrationCount += 1
        if pausesNextReplyRegistration {
            pausesNextReplyRegistration = false
            await withCheckedContinuation { pendingReplyRegistration = $0 }
        }
    }

    func pauseNextReplyRegistration() { pausesNextReplyRegistration = true }

    func waitForPendingReplyRegistration() async {
        while pendingReplyRegistration == nil { await Task.yield() }
    }

    func finishPendingReplyRegistration() {
        let pending = pendingReplyRegistration
        pendingReplyRegistration = nil
        pending?.resume()
    }

    func unregisterReplyStream(_ subscriptionId: UUID) async {
        await withCheckedContinuation { replyTeardown = $0 }
    }

    func waitForReplyTeardown() async {
        while replyTeardown == nil { await Task.yield() }
    }

    func finishReplyTeardown() {
        let pending = replyTeardown
        replyTeardown = nil
        pending?.resume()
    }
}

private final class ControlledEventReference: RealmServiceEventReference, @unchecked Sendable {
    private struct State {
        var target: ActrBindings.ActrId
        var peer: ActrBindings.ActrId?
        var discoveryError: Error?
        var discovery: CheckedContinuation<ActrBindings.ActrId, Error>?
        var discoveryCount = 0
    }

    private let lock = NSLock()
    private var state: State

    init(target: ActrBindings.ActrId) {
        state = State(target: target)
    }

    var peer: ActrBindings.ActrId? {
        lock.lock()
        defer { lock.unlock() }
        return state.peer
    }

    private var discoveryCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return state.discoveryCount
    }

    func discoverService(serviceType: ActrBindings.ActrType) async throws -> ActrBindings.ActrId {
        try await withCheckedThrowingContinuation { continuation in
            lock.lock()
            state.discovery = continuation
            state.discoveryCount += 1
            lock.unlock()
        }
    }

    func waitForDiscovery(expected count: Int = 1) async {
        while discoveryCount < count { await Task.yield() }
    }

    func completeDiscovery() {
        lock.lock()
        let discovery = state.discovery
        let target = state.target
        let error = state.discoveryError
        state.discovery = nil
        lock.unlock()
        if let error {
            discovery?.resume(throwing: error)
        } else {
            discovery?.resume(returning: target)
        }
    }

    func setTarget(_ target: ActrBindings.ActrId) {
        lock.lock()
        state.target = target
        state.discoveryError = nil
        lock.unlock()
    }

    func failDiscovery(with error: Error) {
        lock.lock()
        state.discoveryError = error
        lock.unlock()
    }

    func setServiceEventPeer(peer: ActrBindings.ActrId?) {
        lock.lock()
        state.peer = peer
        lock.unlock()
    }
}

@MainActor
struct RealmServiceBindingLifecycleTests {
    @Test func immediateReplyResubscribeWaitsForNativeTeardown() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tab = UUID()
        let first = RealmServiceEventSubscription(id: UUID(), streamId: "reply")
        let second = RealmServiceEventSubscription(id: UUID(), streamId: "reply")
        bindings.attach(binding, to: tab)
        try await bindings.subscribe(first, tabId: tab)
        bindings.unsubscribe(first.id, tabId: tab)
        await binding.waitForReplyTeardown()

        let registration = Task { try await bindings.subscribe(second, tabId: tab) }
        await Task.yield()
        #expect(await binding.replyRegistrationCount == 1)
        await binding.finishReplyTeardown()
        try await registration.value
        #expect(await binding.replyRegistrationCount == 2)
    }

    @Test func replacingTheBindingRetiresTheOldReplyWithAnExplicitError() async throws {
        let bindings = RealmServiceBindings()
        let original = ControlledRealmServiceBinding()
        let replacement = ControlledRealmServiceBinding()
        let tab = UUID()
        let first = RealmServiceEventSubscription(id: UUID(), streamId: "reply")
        let (events, delivery) = AsyncStream<RealmServiceEvent>.makeStream()
        let (acknowledgements, acknowledge) = AsyncStream<Void>.makeStream()
        bindings.replyStreamHandler = { tabId, event in
            #expect(tabId == tab)
            delivery.yield(event)
            delivery.finish()
            for await _ in acknowledgements { break }
        }
        bindings.attach(original, to: tab)
        try await bindings.subscribe(first, tabId: tab)
        #expect(try await bindings.replaceConnection(original, with: replacement, tabId: tab) { true })
        var iterator = events.makeAsyncIterator()
        let event = try #require(await iterator.next())
        #expect(event.subscriptionId == first.id)
        #expect(event.failure?.code == "realm_service_peer_changed")
        await original.waitForReplyTeardown()
        await original.finishReplyTeardown()
        #expect(bindings.hasActiveRendererWork(for: tab))
        acknowledge.finish()
        let deadline = ContinuousClock.now.advanced(by: .seconds(2))
        while bindings.hasActiveRendererWork(for: tab), ContinuousClock.now < deadline { await Task.yield() }
        #expect(!bindings.hasActiveRendererWork(for: tab))
        try await bindings.subscribe(.init(id: UUID(), streamId: "reply"), tabId: tab)
        #expect(bindings.hasActiveRendererWork(for: tab))
        #expect(await replacement.replyRegistrationCount == 1)
    }

    @Test func deliveryFailureUsesTheSequenceOfTheFrameItReplaces() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tab = UUID()
        let request = RealmServiceEventSubscription(id: UUID(), streamId: "reply")
        let failure = RealmServiceFailure(code: "realm_service_stream_delivery_failed", message: "Reply failed")
        bindings.attach(binding, to: tab)
        try await bindings.subscribe(request, tabId: tab)

        let event = try #require(bindings.retireReplyForFailure(
            failure, subscriptionId: request.id, expectedTab: tab, replacingSequence: 7
        ))
        #expect(event.sequence == 7)
        #expect(event.failure?.code == failure.code)
        await binding.waitForReplyTeardown()
        await binding.finishReplyTeardown()
    }

    @Test func cancelledReplyRegistrationStillUnregistersAfterNativeCompletion() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tab = UUID()
        let first = RealmServiceEventSubscription(id: UUID(), streamId: "reply")
        await binding.pauseNextReplyRegistration()
        bindings.attach(binding, to: tab)
        let pending = Task { try await bindings.subscribe(first, tabId: tab) }
        await binding.waitForPendingReplyRegistration()
        bindings.unsubscribe(first.id, tabId: tab)
        let replacement = Task {
            try await bindings.subscribe(.init(id: UUID(), streamId: "reply"), tabId: tab)
        }
        await binding.finishPendingReplyRegistration()
        await binding.waitForReplyTeardown()
        #expect(await binding.replyRegistrationCount == 1)
        await binding.finishReplyTeardown()
        await #expect(throws: CancellationError.self) { try await pending.value }
        try await replacement.value
        #expect(await binding.replyRegistrationCount == 2)
    }

    @Test func connectionReplacementPreservesSubscriptionsOnlyForTheCurrentNavigation() async throws {
        let bindings = RealmServiceBindings()
        let original = ControlledRealmServiceBinding()
        let replacement = ControlledRealmServiceBinding()
        await original.setCompletesSubscribeImmediately()
        await replacement.setCompletesSubscribeImmediately()
        let tabId = UUID()
        let subscriptionId = UUID()
        let event = "notes.changed"
        var payloads: [Data] = []
        bindings.attach(original, to: tabId)
        bindings.eventHandler = { receivedTab, received in
            #expect(receivedTab == tabId)
            #expect(received.subscriptionId == subscriptionId)
            payloads.append(received.payload)
        }
        try await bindings.subscribe(RealmServiceEventSubscription(id: subscriptionId, events: [event]), tabId: tabId)

        let stale = try await bindings.replaceConnection(original, with: replacement, tabId: tabId) { false }
        #expect(!stale)
        bindings.publish(bindingId: replacement.id, event: event, payload: Data([0]))
        bindings.publish(bindingId: original.id, event: event, payload: Data([1]))
        for _ in 0..<20 where payloads.isEmpty { await Task.yield() }
        #expect(payloads == [Data([1])])

        let current = try await bindings.replaceConnection(original, with: replacement, tabId: tabId) { true }
        #expect(current)
        bindings.publish(bindingId: original.id, event: event, payload: Data([0]))
        bindings.publish(bindingId: replacement.id, event: event, payload: Data([2]))
        for _ in 0..<20 where payloads.count < 2 { await Task.yield() }
        #expect(payloads == [Data([1]), Data([2])])
        bindings.remove(tabId)
    }

    @Test func publishesWhileSubscribeReplyIsPending() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let subscriptionId = UUID()
        var delivered: [UUID] = []
        bindings.attach(binding, to: tabId)
        bindings.eventHandler = { receivedTab, event in
            #expect(receivedTab == tabId)
            #expect(event.event == "notes.changed")
            delivered.append(event.subscriptionId)
        }
        let request = RealmServiceEventSubscription(
            id: subscriptionId, events: ["notes.changed"]
        )
        #expect(!bindings.hasActiveRendererWork(for: tabId))
        let subscribe = Task {
            try await bindings.subscribe(request, tabId: tabId)
        }
        await binding.waitUntilSubscribeStarts()
        #expect(bindings.hasActiveRendererWork(for: tabId))
        #expect(!bindings.hasActiveRendererWork(for: UUID()))

        bindings.publish(bindingId: binding.id, event: "notes.changed", payload: Data([1, 2, 3]))
        for _ in 0..<20 where delivered.isEmpty {
            await Task.yield()
        }
        #expect(delivered == [subscriptionId])

        await binding.completeSubscribe(with: .success(()))
        try await subscribe.value
        #expect(bindings.hasActiveRendererWork(for: tabId))
        bindings.unsubscribe(subscriptionId, tabId: tabId)
        #expect(!bindings.hasActiveRendererWork(for: tabId))
        for _ in 0..<20 {
            if await binding.suspendCount == 1 { break }
            await Task.yield()
        }
        let suspendCount = await binding.suspendCount
        #expect(suspendCount == 1)
    }

    @Test func pendingUnsubscribeRollsBackEarlyRegistration() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let subscriptionId = UUID()
        var delivered: [UUID] = []
        bindings.attach(binding, to: tabId)
        bindings.eventHandler = { _, event in delivered.append(event.subscriptionId) }
        let request = RealmServiceEventSubscription(
            id: subscriptionId, events: ["notes.changed"]
        )
        let subscribe = Task {
            try await bindings.subscribe(request, tabId: tabId)
        }
        await binding.waitUntilSubscribeStarts()

        bindings.unsubscribe(subscriptionId, tabId: tabId)
        await binding.completeSubscribe(with: .success(()))
        do {
            try await subscribe.value
            Issue.record("A cancelled subscription must not complete successfully.")
        } catch is CancellationError {
            // Expected.
        }

        bindings.publish(bindingId: binding.id, event: "notes.changed", payload: Data())
        for _ in 0..<5 { await Task.yield() }
        #expect(delivered.isEmpty)
        let suspendCount = await binding.suspendCount
        #expect(suspendCount == 1)
    }

    @Test func immediateResubscribeKeepsTheNewEventPeer() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let firstId = UUID()
        let secondId = UUID()
        var delivered: [UUID] = []
        bindings.attach(binding, to: tabId)
        bindings.eventHandler = { _, event in delivered.append(event.subscriptionId) }
        await binding.setCompletesSubscribeImmediately()

        try await bindings.subscribe(
            RealmServiceEventSubscription(id: firstId, events: ["notes.changed"]),
            tabId: tabId
        )
        bindings.unsubscribe(firstId, tabId: tabId)
        try await bindings.subscribe(
            RealmServiceEventSubscription(id: secondId, events: ["notes.changed"]),
            tabId: tabId
        )

        bindings.publish(
            bindingId: binding.id, event: "notes.changed", payload: Data([1])
        )
        for _ in 0..<20 where delivered.isEmpty {
            await Task.yield()
        }
        #expect(delivered == [secondId])
        let suspendCount = await binding.suspendCount
        #expect(suspendCount == 0)
        bindings.remove(tabId)
    }

    @Test func cancellationFromAnotherTabCannotRemoveTheOwnerSubscription() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let subscriptionId = UUID()
        var delivered: [UUID] = []
        bindings.attach(binding, to: tabId)
        bindings.eventHandler = { _, event in delivered.append(event.subscriptionId) }
        await binding.setCompletesSubscribeImmediately()
        try await bindings.subscribe(
            RealmServiceEventSubscription(id: subscriptionId, events: ["notes.changed"]),
            tabId: tabId
        )

        bindings.unsubscribe(subscriptionId, tabId: UUID())
        bindings.publish(bindingId: binding.id, event: "notes.changed", payload: Data([1]))
        for _ in 0..<20 where delivered.isEmpty { await Task.yield() }
        #expect(delivered == [subscriptionId])
        let suspendCount = await binding.suspendCount
        #expect(suspendCount == 0)
    }

    @Test func rustCallbackCapturesOwnershipBeforeUnsubscribeAndResubscribe() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let oldId = UUID()
        let replacementId = UUID()
        var delivered: [UUID] = []
        bindings.attach(binding, to: tabId)
        bindings.eventHandler = { _, event in delivered.append(event.subscriptionId) }
        await binding.setCompletesSubscribeImmediately()
        try await bindings.subscribe(
            RealmServiceEventSubscription(id: oldId, events: ["notes.changed"]), tabId: tabId
        )

        // The synchronous Rust callback captures the old ID before the queued
        // MainActor delivery runs. Replacement on the same binding must not
        // inherit that event. Inject the same registry the test configured;
        // publishing through the shared singleton would bypass these handlers.
        let relay = RealmServiceEventRelay(bindingId: binding.id, registry: bindings)
        relay.onEvent(event: ActrBindings.ServiceEventBridge(
            event: "notes.changed", payload: Data([1])
        ))
        bindings.unsubscribe(oldId, tabId: tabId)
        try await bindings.subscribe(
            RealmServiceEventSubscription(id: replacementId, events: ["notes.changed"]),
            tabId: tabId
        )
        for _ in 0..<5 { await Task.yield() }
        #expect(delivered.isEmpty)

        relay.onEvent(event: ActrBindings.ServiceEventBridge(
            event: "notes.changed", payload: Data([2])
        ))
        for _ in 0..<20 where delivered.isEmpty { await Task.yield() }
        #expect(delivered == [replacementId])
    }

    @Test func rendererReplacementRetiresAnEstablishedSubscription() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let oldId = UUID()
        let recoveredId = UUID()
        var delivered: [UUID] = []
        bindings.attach(binding, to: tabId)
        bindings.eventHandler = { _, event in delivered.append(event.subscriptionId) }
        await binding.setCompletesSubscribeImmediately()
        try await bindings.subscribe(
            RealmServiceEventSubscription(id: oldId, events: ["notes.changed"]), tabId: tabId
        )

        // releaseRenderer(for:) and renderer termination both use this hook;
        // crash recovery then reuses the same tab ID with a new subscription.
        bindings.retireSubscriptions(for: tabId)
        bindings.publish(bindingId: binding.id, event: "notes.changed", payload: Data())
        for _ in 0..<5 { await Task.yield() }
        #expect(delivered.isEmpty)

        try await bindings.subscribe(
            RealmServiceEventSubscription(id: recoveredId, events: ["notes.changed"]), tabId: tabId
        )
        bindings.publish(bindingId: binding.id, event: "notes.changed", payload: Data())
        for _ in 0..<20 where delivered.isEmpty { await Task.yield() }
        #expect(delivered == [recoveredId])
    }

    @Test func rendererReplacementRetiresAPendingSubscription() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let oldId = UUID()
        let recoveredId = UUID()
        var delivered: [UUID] = []
        bindings.attach(binding, to: tabId)
        bindings.eventHandler = { _, event in delivered.append(event.subscriptionId) }
        let subscribe = Task {
            try await bindings.subscribe(
                RealmServiceEventSubscription(id: oldId, events: ["notes.changed"]), tabId: tabId
            )
        }
        await binding.waitUntilSubscribeStarts()

        bindings.retireSubscriptions(for: tabId)
        await binding.completeSubscribe(with: .success(()))
        do {
            try await subscribe.value
            Issue.record("A retired renderer's pending subscribe must not complete.")
        } catch is CancellationError {
            // Expected.
        }

        await binding.setCompletesSubscribeImmediately()
        try await bindings.subscribe(
            RealmServiceEventSubscription(id: recoveredId, events: ["notes.changed"]), tabId: tabId
        )
        bindings.publish(bindingId: binding.id, event: "notes.changed", payload: Data())
        for _ in 0..<20 where delivered.isEmpty { await Task.yield() }
        #expect(delivered == [recoveredId])
    }

    @Test func finalPendingRollbackSuspendsTheLatestSelectedPeer() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let firstId = UUID()
        let secondId = UUID()
        bindings.attach(binding, to: tabId)

        // A is pending at generation 1 while B selects generation 2.
        let first = Task {
            try await bindings.subscribe(
                RealmServiceEventSubscription(id: firstId, events: ["notes.changed"]), tabId: tabId
            )
        }
        await binding.waitUntilSubscribeStarts()
        await binding.setCompletesSubscribeImmediately()
        try await bindings.subscribe(
            RealmServiceEventSubscription(id: secondId, events: ["notes.changed"]), tabId: tabId
        )

        // B's unsubscribe does not suspend because A still occupies the table.
        bindings.unsubscribe(secondId, tabId: tabId)
        for _ in 0..<5 { await Task.yield() }
        var suspendCount = await binding.suspendCount
        #expect(suspendCount == 0)

        // A is rejected as superseded and removes the final table entry. Its
        // rollback must use B's latest generation, not A's stale generation.
        await binding.completeSubscribe(with: .failure(CancellationError()))
        do {
            try await first.value
            Issue.record("The superseded pending subscribe must fail.")
        } catch {
            // Expected.
        }
        for _ in 0..<20 {
            if await binding.suspendCount == 1 { break }
            await Task.yield()
        }
        suspendCount = await binding.suspendCount
        #expect(suspendCount == 1)
    }

    @Test func failedSubscribeDoesNotLeaveARoutableSubscription() async throws {
        let bindings = RealmServiceBindings()
        let binding = ControlledRealmServiceBinding()
        let tabId = UUID()
        let subscriptionId = UUID()
        var delivered: [UUID] = []
        bindings.attach(binding, to: tabId)
        bindings.eventHandler = { _, event in delivered.append(event.subscriptionId) }
        let request = RealmServiceEventSubscription(
            id: subscriptionId, events: ["notes.changed"]
        )
        let subscribe = Task {
            try await bindings.subscribe(request, tabId: tabId)
        }
        await binding.waitUntilSubscribeStarts()
        await binding.completeSubscribe(with: .failure(
            RealmServiceError(message: "subscribe failed")
        ))
        do {
            try await subscribe.value
            Issue.record("The controlled subscribe failure must propagate.")
        } catch {
            // Expected.
        }

        bindings.publish(bindingId: binding.id, event: "notes.changed", payload: Data())
        for _ in 0..<5 { await Task.yield() }
        #expect(delivered.isEmpty)
        let suspendCount = await binding.suspendCount
        #expect(suspendCount == 1)
    }

    @Test func olderSelectionCannotReplaceANewerEventPeer() async throws {
        let controller = RealmServiceEventPeerController()
        let oldTarget = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let newTarget = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let oldReference = ControlledEventReference(target: oldTarget)
        let newReference = ControlledEventReference(target: newTarget)

        try await controller.select(generation: 2, reference: newReference, target: newTarget)
        do {
            try await controller.select(generation: 1, reference: oldReference, target: oldTarget)
            Issue.record("An older selection must not commit its event peer.")
        } catch is CancellationError {
            // Expected.
        }
        #expect(oldReference.peer == nil)
        #expect(newReference.peer == newTarget)
        let selectedPeer = await controller.peer
        #expect(selectedPeer == newTarget)
    }

    @Test func failedReplacementAttachKeepsTheActiveEventPeerUntilCommit() async throws {
        let controller = RealmServiceEventPeerController()
        let originalTarget = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let restartedTarget = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let reference = ControlledEventReference(target: originalTarget)
        let serviceType = ActrBindings.ActrType(publisher: "pub", name: "svc", version: "1.0.0")
        try await controller.select(generation: 1, reference: reference, target: originalTarget)
        #expect(reference.peer == originalTarget)

        // This is the call(_:) path: strict rediscovery returns a restarted
        // Service with a new ActrId while the Front subscription stays alive.
        let activeGeneration = await controller.activeGeneration()
        let generation = try #require(activeGeneration)
        reference.setTarget(restartedTarget)
        let rediscovery = Task {
            try await controller.resolve(
                ifGeneration: generation, reference: reference, serviceType: serviceType
            )
        }
        await reference.waitForDiscovery()
        reference.completeDiscovery()
        let discovery = try await rediscovery.value
        #expect(discovery.target == restartedTarget)

        // Exercise the replacement-Attach branch itself. A failed Attach must
        // skip commit and preserve both the controller and Rust event router.
        do {
            _ = try await RealmServiceBinding.recoverDiscoveredConnection(
                currentTarget: originalTarget,
                discoveredTarget: discovery.target,
                retarget: { () async throws -> ActrBindings.ActrId in
                    throw RealmServiceError(message: "replacement Attach failed")
                },
                resume: { originalTarget },
                commit: { recovered in
                    await controller.commit(discovery, reference: reference, target: recovered)
                }
            )
            Issue.record("The controlled replacement Attach must fail.")
        } catch {
            // Expected.
        }
        #expect(reference.peer == originalTarget)
        var selectedPeer = await controller.peer
        #expect(selectedPeer == originalTarget)

        // Only a successfully established RuntimeConnection publishes B.
        let recovered = try await RealmServiceBinding.recoverDiscoveredConnection(
            currentTarget: originalTarget,
            discoveredTarget: discovery.target,
            retarget: { restartedTarget },
            resume: { originalTarget },
            commit: { recovered in
                await controller.commit(discovery, reference: reference, target: recovered)
            }
        )
        #expect(recovered == restartedTarget)
        #expect(reference.peer == restartedTarget)
        selectedPeer = await controller.peer
        #expect(selectedPeer == restartedTarget)

        // A delayed rediscovery from before the last unsubscribe must not
        // revive the peer, even though it still returns its RPC target.
        await controller.suspend(ifGeneration: 1)
        let staleRefresh = Task {
            try await controller.resolve(
                ifGeneration: generation, reference: reference, serviceType: serviceType
            )
        }
        await reference.waitForDiscovery(expected: 2)
        reference.completeDiscovery()
        let staleDiscovery = try await staleRefresh.value
        await controller.commit(staleDiscovery, reference: reference, target: staleDiscovery.target)
        #expect(reference.peer == nil)
    }

    @Test func olderRpcDiscoveryCannotRestoreARetiredServicePeer() async throws {
        let controller = RealmServiceEventPeerController()
        let oldTarget = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let newTarget = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let oldReference = ControlledEventReference(target: oldTarget)
        let newReference = ControlledEventReference(target: newTarget)
        let serviceType = ActrBindings.ActrType(publisher: "pub", name: "svc", version: "1.0.0")
        try await controller.select(generation: 1, reference: oldReference, target: oldTarget)
        let activeGeneration = await controller.activeGeneration()
        let generation = try #require(activeGeneration)

        let oldResolution = Task {
            try await controller.resolve(
                ifGeneration: generation, reference: oldReference, serviceType: serviceType
            )
        }
        await oldReference.waitForDiscovery()
        let newResolution = Task {
            try await controller.resolve(
                ifGeneration: generation, reference: newReference, serviceType: serviceType
            )
        }
        await newReference.waitForDiscovery()

        // The replacement Service is discovered first. When the older RPC
        // later returns the retired ID, it must not undo that committed peer.
        newReference.completeDiscovery()
        let resolvedNew = try await newResolution.value
        #expect(resolvedNew.target == newTarget)
        await controller.commit(resolvedNew, reference: newReference, target: newTarget)
        oldReference.completeDiscovery()
        let resolvedOld = try await oldResolution.value
        #expect(resolvedOld.target == oldTarget)
        await controller.commit(resolvedOld, reference: oldReference, target: oldTarget)
        #expect(oldReference.peer == oldTarget)
        #expect(newReference.peer == newTarget)
        let selectedPeer = await controller.peer
        #expect(selectedPeer == newTarget)
    }

    @Test func ambiguousServiceDiscoveryDoesNotReplaceAnEventPeer() async throws {
        let controller = RealmServiceEventPeerController()
        let originalTarget = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let reference = ControlledEventReference(target: originalTarget)
        let serviceType = ActrBindings.ActrType(publisher: "pub", name: "svc", version: "1.0.0")
        let ambiguous = RealmServiceError(message: "Multiple Realm Services match the signed type.")

        // Establish a valid subscription, then make the next call's discovery
        // ambiguous. The previously trusted peer must remain unchanged.
        try await controller.select(generation: 1, reference: reference, target: originalTarget)
        #expect(reference.peer == originalTarget)

        let activeGeneration = await controller.activeGeneration()
        let generation = try #require(activeGeneration)
        let rediscovery = Task {
            try await controller.resolve(
                ifGeneration: generation, reference: reference, serviceType: serviceType
            )
        }
        await reference.waitForDiscovery()
        reference.failDiscovery(with: ambiguous)
        reference.completeDiscovery()
        do {
            _ = try await rediscovery.value
            Issue.record("Ambiguous Service rediscovery must fail.")
        } catch {
            // Expected.
        }
        #expect(reference.peer == originalTarget)
        let selectedPeer = await controller.peer
        #expect(selectedPeer == originalTarget)
    }

    @Test func openConnectionFailsPromptlyWhenPeerPreparationIsUnavailable() async throws {
        let counts = OSAllocatedUnfairLock(initialState: (discoveries: 0, preparations: 0, discoveryFailures: 0, preparationFailures: 0))
        let underlying = ActrBindings.ActrError.Unavailable(msg: "Peer has no usable RPC channel (WebRTC: PeerConnectionBuildFailed)")

        do {
            _ = try await RealmServiceBinding.openConnection(
                timeout: .seconds(5),
                retryDelay: .milliseconds(50),
                discover: {
                    counts.withLock { $0.discoveries += 1 }
                    return "service-peer"
                },
                prepare: { _, _ in
                    counts.withLock { $0.preparations += 1 }
                    throw underlying
                },
                onDiscoveryFailure: { _ in
                    counts.withLock { $0.discoveryFailures += 1 }
                },
                onPreparationFailure: { _ in
                    counts.withLock { $0.preparationFailures += 1 }
                }
            )
            Issue.record("Unavailable peer preparation must fail promptly.")
        } catch let error as ActrBindings.ActrError {
            guard case .Unavailable(let message) = error else {
                Issue.record("Expected Unavailable error, got \(error).")
                return
            }
            #expect(message.contains("PeerConnectionBuildFailed"))
        }

        let recorded = counts.withLock { $0 }
        #expect(recorded.discoveries == 1)
        #expect(recorded.preparations == 1)
        #expect(recorded.discoveryFailures == 0)
        #expect(recorded.preparationFailures == 1)
    }

    @Test func openConnectionRetriesDiscoveryAndTransientPreparationSeparately() async throws {
        let counts = OSAllocatedUnfairLock(initialState: (discoveries: 0, preparations: 0, discoveryFailures: 0, preparationFailures: 0))

        let connected = try await RealmServiceBinding.openConnection(
            timeout: .seconds(5),
            retryDelay: .milliseconds(10),
            discover: {
                let attempt = counts.withLock { state -> Int in
                    state.discoveries += 1
                    return state.discoveries
                }
                if attempt < 3 {
                    throw ActrBindings.ActrError.NotFound(msg: "Service not registered yet")
                }
                return "service-peer"
            },
            prepare: { target, _ in
                let attempt = counts.withLock { state -> Int in
                    state.preparations += 1
                    return state.preparations
                }
                if attempt == 1 {
                    throw ActrBindings.ActrError.TimedOut
                }
                return "connected:\(target)"
            },
            onDiscoveryFailure: { _ in
                counts.withLock { $0.discoveryFailures += 1 }
            },
            onPreparationFailure: { _ in
                counts.withLock { $0.preparationFailures += 1 }
            }
        )

        #expect(connected == "connected:service-peer")
        let recorded = counts.withLock { $0 }
        #expect(recorded.discoveries == 3)
        #expect(recorded.preparations == 2)
        #expect(recorded.discoveryFailures == 2)
        #expect(recorded.preparationFailures == 1)
    }

    @Test func openConnectionStopsAfterBoundedTransientPreparationRetriesWithoutRediscovering() async throws {
        let counts = OSAllocatedUnfairLock(initialState: (discoveries: 0, preparations: 0, preparationFailures: 0))

        do {
            _ = try await RealmServiceBinding.openConnection(
                timeout: .seconds(5),
                retryDelay: .milliseconds(10),
                discover: {
                    counts.withLock { $0.discoveries += 1 }
                    return "service-peer"
                },
                prepare: { _, _ in
                    counts.withLock { $0.preparations += 1 }
                    throw ActrBindings.ActrError.TimedOut
                },
                onPreparationFailure: { _ in
                    counts.withLock { $0.preparationFailures += 1 }
                }
            )
            Issue.record("Repeated peer preparation timeouts must fail after bounded retries.")
        } catch ActrBindings.ActrError.TimedOut {
            // Expected.
        }

        let recorded = counts.withLock { $0 }
        #expect(recorded.discoveries == 1)
        #expect(recorded.preparations == 2)
        #expect(recorded.preparationFailures == 2)
    }

    @Test func callDeadlineSurfacesSetupFailureWithoutCancellingSharedStartupOrDispatchingLateRpc() async throws {
        let sharedStartupFinished = OSAllocatedUnfairLock(initialState: false)
        let dispatched = OSAllocatedUnfairLock(initialState: false)
        let sharedStartup = Task<String, Error> {
            try await Task.sleep(for: .milliseconds(250))
            sharedStartupFinished.withLock { $0 = true }
            return "shared-connection"
        }

        let deadline = RealmServiceCallDeadline(timeoutMs: 60)
        do {
            _ = try await deadline.waitForConnection(
                operation: { try await sharedStartup.value },
                lastFailure: {
                    ActrBindings.ActrError.Unavailable(msg: "Peer has no usable RPC channel")
                }
            )
            Issue.record("Call waiting past its deadline must time out.")
        } catch let error as RealmServiceError {
            #expect(error.message.contains("60 ms"))
            #expect(error.message.contains("Peer has no usable RPC channel"))
        }

        // An expired deadline must never dispatch a late RPC.
        do {
            _ = try await deadline.dispatch { _ in
                dispatched.withLock { $0 = true }
                return Data()
            }
            Issue.record("Expired deadline must refuse late RPC dispatch.")
        } catch ActrBindings.ActrError.TimedOut {
            // Expected.
        }
        #expect(!dispatched.withLock { $0 })

        // The caller's timeout must not cancel the shared startup task.
        let connection = try await sharedStartup.value
        #expect(connection == "shared-connection")
        #expect(sharedStartupFinished.withLock { $0 })
    }

    @Test func callDeadlinePassesRemainingBudgetToDispatch() async throws {
        let deadline = RealmServiceCallDeadline(timeoutMs: 200)
        _ = try await deadline.waitForConnection(
            operation: {
                try await Task.sleep(for: .milliseconds(60))
                return "ready"
            },
            lastFailure: { nil }
        )
        let sentTimeout = try await deadline.dispatch { remainingMs in
            remainingMs
        }
        #expect(sentTimeout > 0)
        #expect(sentTimeout < 200)
    }

    @Test func rendererPendingCallsDeliversHostSetupErrorArrivingJustAfterOriginalDeadline() async throws {
        let pending = RealmServicePendingCalls()
        let ordinaryCall = RealmServiceCall(
            id: UUID(),
            route: "CreateResponse",
            payload: Data("hi".utf8),
            timeoutMs: 60
        )
        let uploadOpenCall = RealmServiceCall(
            id: UUID(),
            route: "UploadOpen",
            payload: Data(),
            timeoutMs: 60,
            upload: .init(action: .open, reloadKey: 1, id: nil, streamId: nil, chunkSize: nil)
        )
        // Ordinary RPCs get bounded Renderer reply grace without altering the Host timeout;
        // upload open keeps its exact deadline.
        #expect(ordinaryCall.timeoutMs == 60)
        #expect(ordinaryCall.rendererReplyTimeoutMilliseconds() == 60 + RealmServiceCall.ordinaryReplyGraceMs)
        #expect(uploadOpenCall.rendererReplyTimeoutMilliseconds() == 60)

        let deliveredReply: RealmServiceReply = await withCheckedContinuation { continuation in
            let openDeadline = DispatchTime.now() + .milliseconds(ordinaryCall.timeoutMs)
            pending.register(
                request: ordinaryCall,
                openDeadline: openDeadline,
                ordinaryReplyGraceMs: 250,
                reply: { reply in
                    continuation.resume(returning: reply)
                },
                onTimeout: {
                    RealmServiceFailure(code: "realm_service_timeout", message: "The Service call timed out.")
                }
            )

            // Simulate Host receiving the IPC slightly later and running its own 60 ms
            // RealmServiceCallDeadline, so its detailed setup error arrives just after
            // the Renderer's original 60 ms mark (~85 ms).
            Task {
                try? await Task.sleep(for: .milliseconds(25))
                let hostDeadline = RealmServiceCallDeadline(timeoutMs: ordinaryCall.timeoutMs)
                do {
                    _ = try await hostDeadline.waitForConnection(
                        operation: {
                            try await Task.sleep(for: .seconds(5))
                            return "never-ready"
                        },
                        lastFailure: {
                            ActrBindings.ActrError.Unavailable(msg: "Peer has no usable RPC channel")
                        }
                    )
                } catch {
                    let failure = RealmServiceFailure(serviceError: error)
                    let completed = pending.complete(with: RealmServiceReply(id: ordinaryCall.id, failure: failure))
                    #expect(completed)
                }
            }
        }

        let failure = try #require(deliveredReply.failure)
        #expect(failure.code != "realm_service_timeout")
        #expect(failure.message.contains("60 ms"))
        #expect(failure.message.contains("Peer has no usable RPC channel"))

        // If the Host never replies, the Renderer still enforces its bounded grace timeout.
        let silentCall = RealmServiceCall(
            id: UUID(),
            route: "CreateResponse",
            payload: Data(),
            timeoutMs: 30
        )
        let timedOutReply: RealmServiceReply = await withCheckedContinuation { continuation in
            pending.register(
                request: silentCall,
                openDeadline: DispatchTime.now() + .milliseconds(silentCall.timeoutMs),
                ordinaryReplyGraceMs: 40,
                reply: { reply in
                    continuation.resume(returning: reply)
                },
                onTimeout: {
                    RealmServiceFailure(code: "realm_service_timeout", message: "The Service call timed out.")
                }
            )
        }
        #expect(timedOutReply.failure?.code == "realm_service_timeout")
        #expect(!pending.complete(with: RealmServiceReply(id: silentCall.id, payload: Data())))
    }

    @Test func freshStartupClearsPreviousAttemptFailureWhileJoinersSeeCurrentAttemptFailure() async throws {
        actor SetupTrackerBox {
            var tracker = RealmServiceSetupFailureTracker()

            func begin(_ id: UUID) { tracker.beginAttempt(id) }
            func record(_ error: Error, for id: UUID) { tracker.record(error, for: id) }
            func current() -> Error? { tracker.currentError }
        }

        let box = SetupTrackerBox()
        let firstAttempt = UUID()
        let firstError = ActrBindings.ActrError.Unavailable(msg: "Peer has no usable RPC channel (attempt 1)")

        // Attempt 1 records a peer preparation failure; a caller joining Attempt 1
        // observes that failure if its deadline expires.
        await box.begin(firstAttempt)
        await box.record(firstError, for: firstAttempt)
        let joinedDeadline = RealmServiceCallDeadline(timeoutMs: 40)
        do {
            _ = try await joinedDeadline.waitForConnection(
                operation: {
                    try await Task.sleep(for: .seconds(5))
                    return "attempt-1"
                },
                lastFailure: { await box.current() }
            )
            Issue.record("Caller joining attempt 1 must time out.")
        } catch let error as RealmServiceError {
            #expect(error.message.contains("attempt 1"))
        }

        // Attempt 2 starts fresh and times out during node startup or first discovery
        // before recording any failure; it must not surface Attempt 1's stale error.
        let secondAttempt = UUID()
        await box.begin(secondAttempt)
        // Even a late callback tagged with Attempt 1 must not overwrite Attempt 2.
        await box.record(firstError, for: firstAttempt)

        let secondDeadline = RealmServiceCallDeadline(timeoutMs: 40)
        do {
            _ = try await secondDeadline.waitForConnection(
                operation: {
                    try await Task.sleep(for: .seconds(5))
                    return "attempt-2"
                },
                lastFailure: { await box.current() }
            )
            Issue.record("Attempt 2 must time out when node startup stalls.")
        } catch let error as RealmServiceError {
            #expect(error.message == "The Realm's selected Service did not become ready within 40 ms.")
            #expect(!error.message.contains("attempt 1"))
            #expect(!error.message.contains("Peer has no usable RPC channel"))
        }
    }

    @Test func delayedHostIntakePastRendererTimeoutNeverDispatchesOrdinaryRpc() async throws {
        let pending = RealmServicePendingCalls()
        let executionDeadline = DispatchTime.now() + .milliseconds(40)
        let stampedCall = RealmServiceCall(
            id: UUID(),
            route: "CreateResponse",
            payload: Data("hello".utf8),
            timeoutMs: 40
        ).withExecutionDeadline(executionDeadline)
        let decoded = try JSONDecoder().decode(RealmServiceCall.self, from: try stampedCall.encodedForIPC())

        // Wait until Renderer times out (40 ms execution + 40 ms reply grace).
        let rendererReply: RealmServiceReply = await withCheckedContinuation { continuation in
            pending.register(
                request: decoded,
                openDeadline: executionDeadline,
                ordinaryReplyGraceMs: 40,
                reply: { reply in
                    continuation.resume(returning: reply)
                },
                onTimeout: {
                    RealmServiceFailure(code: "realm_service_timeout", message: "The Service call timed out.")
                }
            )
        }
        #expect(rendererReply.failure?.code == "realm_service_timeout")
        #expect(decoded.remainingExecutionMilliseconds() == nil)

        // Delayed Host intake arrives after the Renderer has already timed out.
        let setupStarted = OSAllocatedUnfairLock(initialState: false)
        let dispatched = OSAllocatedUnfairLock(initialState: false)
        let hostDeadline = RealmServiceCallDeadline(request: decoded)
        #expect(hostDeadline.remainingNanoseconds() == 0)

        do {
            _ = try await hostDeadline.waitForConnection(
                operation: {
                    setupStarted.withLock { $0 = true }
                    return "late-connection"
                },
                lastFailure: { nil }
            )
            Issue.record("Delayed Host intake past absolute deadline must not enter setup.")
        } catch is RealmServiceError {
            // Expected.
        }
        do {
            _ = try await hostDeadline.dispatch { _ in
                dispatched.withLock { $0 = true }
                return Data()
            }
            Issue.record("Delayed Host intake past absolute deadline must never dispatch RPC.")
        } catch ActrBindings.ActrError.TimedOut {
            // Expected.
        }

        #expect(!setupStarted.withLock { $0 })
        #expect(!dispatched.withLock { $0 })
    }

    @Test func timeoutWinsOverLateSetupCompletionWhileRetrievingFailureDetail() async throws {
        actor Gate {
            private var continuation: CheckedContinuation<Void, Never>?
            private var opened = false

            func wait() async {
                if opened { return }
                await withCheckedContinuation { continuation = $0 }
            }

            func open() {
                opened = true
                let pending = continuation
                continuation = nil
                pending?.resume()
            }
        }

        let failureLookupEntered = Gate()
        let releaseFailureLookup = Gate()
        let releaseSetup = Gate()
        let setupReturned = Gate()

        let sharedStartup = Task<String, Error> {
            await releaseSetup.wait()
            defer { Task { await setupReturned.open() } }
            return "late-connection"
        }

        let deadline = RealmServiceCallDeadline(timeoutMs: 40)
        let waitTask = Task<String, Error> {
            try await deadline.waitForConnection(
                operation: { try await sharedStartup.value },
                lastFailure: {
                    await failureLookupEntered.open()
                    await releaseFailureLookup.wait()
                    return ActrBindings.ActrError.Unavailable(msg: "lane error")
                }
            )
        }

        // Wait until the timeout task has fired and suspended inside `lastFailure`.
        await failureLookupEntered.wait()
        // Complete the setup task while `lastFailure` is still suspended.
        await releaseSetup.open()
        await setupReturned.wait()
        try await Task.sleep(for: .milliseconds(10))
        // Now allow `lastFailure` to return the diagnostic detail.
        await releaseFailureLookup.open()

        do {
            _ = try await waitTask.value
            Issue.record("Timeout must win over late setup completion during failure lookup.")
        } catch let error as RealmServiceError {
            #expect(error.message.contains("40 ms"))
            #expect(error.message.contains("lane error"))
        }

        // Shared startup must remain intact for other callers.
        let sharedConnection = try await sharedStartup.value
        #expect(sharedConnection == "late-connection")
    }

    @Test func targetCacheReusesHealthyServiceDuringStreamingAndRediscoversOnExpiryOrFailure() async throws {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var cache = RealmServiceTargetCache(ttl: .seconds(30))
        cache.recordVerified(targetA, at: start)

        var reuseCount = 0
        var rediscoverCount = 0

        // Simulate 50 rapid streaming PollResponse RPCs over 25 seconds: zero
        // RouteCandidates rediscoveries while the target remains fresh.
        for poll in 0..<50 {
            let now = start.advanced(by: .milliseconds(poll * 500))
            let outcome = try await RealmServiceBinding.resolveCallConnection(
                currentTarget: targetA,
                cache: cache,
                now: now,
                reuse: {
                    reuseCount += 1
                    return targetA
                },
                rediscover: {
                    rediscoverCount += 1
                    return targetB
                }
            )
            #expect(outcome.connection == targetA)
            #expect(!outcome.rediscovered)
        }
        #expect(reuseCount == 50)
        #expect(rediscoverCount == 0)

        // Forced rediscovery (e.g. after ConnectionNotReady) immediately switches to targetB.
        let forced = try await RealmServiceBinding.resolveCallConnection(
            currentTarget: targetA,
            cache: cache,
            forceRediscover: true,
            now: start.advanced(by: .seconds(2)),
            reuse: {
                reuseCount += 1
                return targetA
            },
            rediscover: {
                rediscoverCount += 1
                return targetB
            }
        )
        #expect(forced.connection == targetB)
        #expect(forced.rediscovered)
        #expect(rediscoverCount == 1)

        // Invalidation after a peer failure forces rediscovery on the next RPC.
        cache.invalidate(ifTarget: targetB)
        #expect(cache.isFresh(for: targetA, at: start.advanced(by: .seconds(5))))
        cache.invalidate(ifTarget: targetA)
        #expect(!cache.isFresh(for: targetA, at: start.advanced(by: .seconds(5))))

        let afterInvalidation = try await RealmServiceBinding.resolveCallConnection(
            currentTarget: targetA,
            cache: cache,
            now: start.advanced(by: .seconds(5)),
            reuse: { targetA },
            rediscover: {
                rediscoverCount += 1
                return targetB
            }
        )
        #expect(afterInvalidation.connection == targetB)
        #expect(afterInvalidation.rediscovered)
        #expect(rediscoverCount == 2)

        // After recording targetB, TTL expiry triggers a fresh discovery.
        let refreshedAt = start.advanced(by: .seconds(5))
        cache.recordVerified(targetB, at: refreshedAt)
        #expect(cache.isFresh(for: targetB, at: refreshedAt.advanced(by: .seconds(29))))
        #expect(!cache.isFresh(for: targetB, at: refreshedAt.advanced(by: .seconds(30))))

        let afterExpiry = try await RealmServiceBinding.resolveCallConnection(
            currentTarget: targetB,
            cache: cache,
            now: refreshedAt.advanced(by: .seconds(30)),
            reuse: { targetB },
            rediscover: {
                rediscoverCount += 1
                return targetB
            }
        )
        #expect(afterExpiry.rediscovered)
        #expect(rediscoverCount == 3)
    }

    @Test func targetInvalidationMatchesTransportAndSessionErrorsOnly() {
        #expect(RealmServiceBinding.shouldInvalidateDiscoveredTarget(
            ActrBindings.ActrError.ConnectionNotReady(info: ActrBindings.ConnectionNotReadyInfo(retryAfterMs: 100))
        ))
        #expect(RealmServiceBinding.shouldInvalidateDiscoveredTarget(
            ActrBindings.ActrError.DeliveryUncertain(operationId: "op-1", cause: "transport retired")
        ))
        #expect(RealmServiceBinding.shouldInvalidateDiscoveredTarget(ActrBindings.ActrError.Unavailable(msg: "peer down")))
        #expect(RealmServiceBinding.shouldInvalidateDiscoveredTarget(ActrBindings.ActrError.TimedOut))
        #expect(RealmServiceBinding.shouldInvalidateDiscoveredTarget(ActrBindings.ActrError.NotFound(msg: "missing")))
        #expect(RealmServiceBinding.shouldInvalidateDiscoveredTarget(RealmServiceError(message: "SessionExpired")))
        #expect(!RealmServiceBinding.shouldInvalidateDiscoveredTarget(RealmServiceError(message: "Invalid request payload")))
    }

    @Test func remoteConnectionNotReadyDispatchesOnceWithoutReplayAndNextCallRediscovers() async throws {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var currentTarget = targetA
        var cache = RealmServiceTargetCache(ttl: .seconds(30))
        cache.recordVerified(targetA, at: start)

        var dispatchedTargets: [ActrBindings.ActrId] = []
        var rediscoverCount = 0
        var connectionNotReadyNotified = 0

        func selectConnection(at now: ContinuousClock.Instant) async throws -> (ActrBindings.ActrId, RealmServiceBinding.ConnectionSelectionSource) {
            let outcome = try await RealmServiceBinding.resolveCallConnection(
                currentTarget: currentTarget,
                cache: cache,
                now: now,
                reuse: { currentTarget },
                rediscover: {
                    rediscoverCount += 1
                    currentTarget = targetB
                    cache.recordVerified(targetB, at: now)
                    return targetB
                }
            )
            return (outcome.connection, outcome.rediscovered ? .rediscovered : .cached)
        }

        // First call receives a remote 10011 ConnectionNotReady: must dispatch
        // exactly once (no automatic replay) and invalidate the cached target.
        do {
            _ = try await RealmServiceBinding.dispatchCall(
                select: { try await selectConnection(at: start.advanced(by: .seconds(1))) },
                dispatch: { target in
                    dispatchedTargets.append(target)
                    throw ActrBindings.ActrError.ConnectionNotReady(
                        info: ActrBindings.ConnectionNotReadyInfo(retryAfterMs: 100)
                    )
                },
                invalidateTarget: { target in
                    cache.invalidate(ifTarget: target)
                },
                onConnectionNotReady: { _ in
                    connectionNotReadyNotified += 1
                }
            )
            Issue.record("Remote ConnectionNotReady must propagate without replaying.")
        } catch let error as ActrBindings.ActrError {
            guard case .ConnectionNotReady = error else {
                Issue.record("Expected ConnectionNotReady, got \(error)")
                return
            }
        }

        #expect(dispatchedTargets == [targetA])
        #expect(rediscoverCount == 0)
        #expect(connectionNotReadyNotified == 1)
        #expect(!cache.isFresh(for: targetA, at: start.advanced(by: .seconds(1))))

        // The next independent caller RPC sees the invalidated cache and rediscovers B.
        let reply: String = try await RealmServiceBinding.dispatchCall(
            select: { try await selectConnection(at: start.advanced(by: .seconds(2))) },
            dispatch: { target in
                dispatchedTargets.append(target)
                return "ok-\(target.serialNumber)"
            },
            invalidateTarget: { target in cache.invalidate(ifTarget: target) },
            onConnectionNotReady: { _ in connectionNotReadyNotified += 1 }
        )
        #expect(reply == "ok-2")
        #expect(dispatchedTargets == [targetA, targetB])
        #expect(rediscoverCount == 1)
    }

    @Test func pinnedReplyPeerFailureNeverDispatchesToReplacementUntilReregistration() async throws {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var currentTarget = targetA
        var pinnedReplyTarget: ActrBindings.ActrId? = targetA
        var cache = RealmServiceTargetCache(ttl: .seconds(30))
        cache.recordVerified(targetA, at: start)

        var dispatchedTargets: [ActrBindings.ActrId] = []
        var rediscoverCount = 0
        var failRepliesTargets: [ActrBindings.ActrId] = []

        func selectReplyConnection(at now: ContinuousClock.Instant) async throws -> (ActrBindings.ActrId, RealmServiceBinding.ConnectionSelectionSource) {
            try await RealmServiceReplySelection.resolve(pinned: {
                guard let pinned = pinnedReplyTarget else { return nil }
                return (pinned, .pinned)
            }) {
                let outcome = try await RealmServiceBinding.resolveCallConnection(
                    currentTarget: currentTarget,
                    cache: cache,
                    now: now,
                    reuse: { currentTarget },
                    rediscover: {
                        rediscoverCount += 1
                        currentTarget = targetB
                        cache.recordVerified(targetB, at: now)
                        return targetB
                    }
                )
                return (outcome.connection, outcome.rediscovered ? .rediscovered : .cached)
            }
        }

        // Triggering RPC on pinned A fails with ConnectionNotReady: failReplies
        // closes the registration on A and the error propagates without dispatching to B.
        do {
            _ = try await RealmServiceBinding.dispatchCall(
                select: { try await selectReplyConnection(at: start.advanced(by: .seconds(1))) },
                dispatch: { target in
                    dispatchedTargets.append(target)
                    throw ActrBindings.ActrError.ConnectionNotReady(
                        info: ActrBindings.ConnectionNotReadyInfo(retryAfterMs: 100)
                    )
                },
                invalidateTarget: { target in cache.invalidate(ifTarget: target) },
                onConnectionNotReady: { target in
                    failRepliesTargets.append(target)
                    if pinnedReplyTarget == target {
                        pinnedReplyTarget = nil
                    }
                }
            )
            Issue.record("Pinned reply peer failure must surface peer loss to the caller.")
        } catch let error as ActrBindings.ActrError {
            guard case .ConnectionNotReady = error else {
                Issue.record("Expected ConnectionNotReady, got \(error)")
                return
            }
        }

        #expect(failRepliesTargets == [targetA])
        #expect(pinnedReplyTarget == nil)
        #expect(dispatchedTargets == [targetA])
        #expect(rediscoverCount == 0)

        // Caller re-registers its reply stream first, which rediscovers and pins B.
        let reregistered = try await selectReplyConnection(at: start.advanced(by: .seconds(2)))
        #expect(reregistered.0 == targetB)
        #expect(reregistered.1 == .rediscovered)
        #expect(rediscoverCount == 1)
        pinnedReplyTarget = reregistered.0

        // Only after re-registration on B does the next RPC dispatch to B.
        let reply: String = try await RealmServiceBinding.dispatchCall(
            select: { try await selectReplyConnection(at: start.advanced(by: .seconds(2))) },
            dispatch: { target in
                dispatchedTargets.append(target)
                return "reply-from-\(target.serialNumber)"
            },
            invalidateTarget: { target in cache.invalidate(ifTarget: target) },
            onConnectionNotReady: { _ in }
        )
        #expect(reply == "reply-from-2")
        #expect(dispatchedTargets == [targetA, targetB])
    }

    @Test func deliveryUncertainDispatchesOnceInvalidatesCacheAndNextPollRediscovers() async throws {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var currentTarget = targetA
        var cache = RealmServiceTargetCache(ttl: .seconds(30))
        cache.recordVerified(targetA, at: start)

        var dispatchedTargets: [ActrBindings.ActrId] = []
        var rediscoverCount = 0

        func selectConnection(at now: ContinuousClock.Instant) async throws -> (ActrBindings.ActrId, RealmServiceBinding.ConnectionSelectionSource) {
            let outcome = try await RealmServiceBinding.resolveCallConnection(
                currentTarget: currentTarget,
                cache: cache,
                now: now,
                reuse: { currentTarget },
                rediscover: {
                    rediscoverCount += 1
                    currentTarget = targetB
                    cache.recordVerified(targetB, at: now)
                    return targetB
                }
            )
            return (outcome.connection, outcome.rediscovered ? .rediscovered : .cached)
        }

        // DeliveryUncertain must propagate after a single dispatch (no replay)
        // and invalidate the cached target so the next poll does not stick to A.
        do {
            _ = try await RealmServiceBinding.dispatchCall(
                select: { try await selectConnection(at: start.advanced(by: .seconds(1))) },
                dispatch: { target in
                    dispatchedTargets.append(target)
                    throw ActrBindings.ActrError.DeliveryUncertain(
                        operationId: "poll-1",
                        cause: "WebRTC transport retired"
                    )
                },
                invalidateTarget: { target in cache.invalidate(ifTarget: target) },
                onConnectionNotReady: { _ in
                    Issue.record("DeliveryUncertain must not invoke ConnectionNotReady teardown.")
                }
            )
            Issue.record("DeliveryUncertain must propagate without replaying.")
        } catch let error as ActrBindings.ActrError {
            guard case .DeliveryUncertain = error else {
                Issue.record("Expected DeliveryUncertain, got \(error)")
                return
            }
        }

        #expect(dispatchedTargets == [targetA])
        #expect(rediscoverCount == 0)
        #expect(!cache.isFresh(for: targetA, at: start.advanced(by: .seconds(1))))

        // Next independent poll rediscovers B immediately without waiting for TTL expiry.
        let reply: String = try await RealmServiceBinding.dispatchCall(
            select: { try await selectConnection(at: start.advanced(by: .seconds(2))) },
            dispatch: { target in
                dispatchedTargets.append(target)
                return "poll-ok-\(target.serialNumber)"
            },
            invalidateTarget: { target in cache.invalidate(ifTarget: target) },
            onConnectionNotReady: { _ in }
        )
        #expect(reply == "poll-ok-2")
        #expect(dispatchedTargets == [targetA, targetB])
        #expect(rediscoverCount == 1)
    }

    @Test func targetCacheGenerationBlocksStaleDiscoveryWriteBack() {
        let targetA = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 1)
        let targetB = ActrBindings.ActrId(realm: "realm@example.test", serialNumber: 2)
        let start = ContinuousClock.now
        var cache = RealmServiceTargetCache(ttl: .seconds(30))

        let emptyGeneration = cache.generation
        cache.invalidate(ifTarget: targetA)
        #expect(cache.generation != emptyGeneration)
        let wroteStaleEmpty = cache.recordVerified(targetA, expectedGeneration: emptyGeneration, at: start)
        #expect(!wroteStaleEmpty)
        #expect(cache.target == nil)

        let currentGeneration = cache.generation
        let wroteCurrent = cache.recordVerified(targetA, expectedGeneration: currentGeneration, at: start)
        #expect(wroteCurrent)
        #expect(cache.isFresh(for: targetA, at: start.advanced(by: .seconds(1))))

        let inFlightGeneration = cache.generation
        cache.invalidate(ifTarget: targetA)
        let wroteStaleInFlight = cache.recordVerified(targetA, expectedGeneration: inFlightGeneration, at: start.advanced(by: .seconds(2)))
        #expect(!wroteStaleInFlight)
        #expect(cache.target == nil)

        let freshGeneration = cache.generation
        let wroteTargetB = cache.recordVerified(targetB, expectedGeneration: freshGeneration, at: start.advanced(by: .seconds(3)))
        #expect(wroteTargetB)
        let generationBeforeNoop = cache.generation
        cache.invalidate(ifTarget: targetA)
        #expect(cache.generation == generationBeforeNoop)
        #expect(cache.target == targetB)
    }
}
