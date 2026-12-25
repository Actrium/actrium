import Speech
import XCTest
@testable import ExpoSpeechRecognition

final class ExpoSpeechRecognitionLifecycleTests: XCTestCase {
    func testExpoSpeechRecognitionConcurrentInvalidationAndDeinitDoesNotAbort() throws {
        let moduleClass = try XCTUnwrap(
            NSClassFromString("ExpoSpeechRecognition") as? NSObject.Type
        )
        let startSelector = NSSelectorFromString("start:")
        let invalidateSelector = NSSelectorFromString("invalidate")
        XCTAssertTrue(moduleClass.instancesRespond(to: startSelector))
        XCTAssertTrue(moduleClass.instancesRespond(to: invalidateSelector))

        let iterations = 12
        let finished = expectation(description: "concurrent speech module teardowns finished")
        finished.expectedFulfillmentCount = iterations

        for index in 0..<iterations {
            let queue = DispatchQueue.global(qos: .userInitiated)
            queue.async {
                autoreleasepool {
                    let module = moduleClass.init()
                    let options: NSDictionary = [
                        "lang": "en-US",
                        "requiresOnDeviceRecognition": true
                    ]
                    _ = module.perform(startSelector, with: options)
                    // Vary the race window so actor initialization and dealloc overlap.
                    usleep(useconds_t((index % 4) * 1500))
                    if index.isMultiple(of: 2) {
                        _ = module.perform(invalidateSelector)
                    }
                }
                finished.fulfill()
            }
        }

        wait(for: [finished], timeout: 10.0)
        // Allow SFSpeechRecognizer XPC main-queue callbacks and async actor teardowns to drain.
        let settled = expectation(description: "actor teardowns settled")
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) {
            settled.fulfill()
        }
        wait(for: [settled], timeout: 10.0)
    }

    func testDelayedStartReleasedAfterTeardownDoesNotStartEngineOrTask() async throws {
        let recognizer = try await ExpoSpeechRecognizer(locale: Locale(identifier: "en-US"))
        let options = SpeechRecognitionOptions(dictionary: [
            "lang": "en-US",
            "interimResults": true,
            "continuous": false,
            "requiresOnDeviceRecognition": true
        ])

        // Simulate invalidation detaching and tearing down the actor before a queued start executes.
        await recognizer.teardown()
        let tornDown = await recognizer.isTornDown
        XCTAssertTrue(tornDown)

        let callbackLock = NSLock()
        var invokedCallbacks: [String] = []
        let recordCallback: (String) -> Void = { name in
            callbackLock.lock()
            invokedCallbacks.append(name)
            callbackLock.unlock()
        }

        // Release the delayed start while holding the detached actor reference.
        await recognizer.start(
            options: options,
            resultHandler: { _ in recordCallback("result") },
            errorHandler: { _ in recordCallback("error") },
            endHandler: { recordCallback("end") },
            startHandler: { recordCallback("start") },
            speechStartHandler: { recordCallback("speechstart") },
            audioStartHandler: { _ in recordCallback("audiostart") },
            audioEndHandler: { _ in recordCallback("audioend") },
            volumeChangeHandler: { _ in recordCallback("volumechange") }
        )

        let hasResources = await recognizer.hasActiveResources
        let state = await recognizer.getState()
        let hasMainActorState = await MainActor.run { recognizer.hasActiveMainActorState }

        XCTAssertFalse(hasResources)
        XCTAssertEqual(state, "inactive")
        XCTAssertFalse(hasMainActorState)
        callbackLock.lock()
        let snapshot = invokedCallbacks
        callbackLock.unlock()
        XCTAssertTrue(snapshot.isEmpty)
    }

    func testInvalidationSerializesInFlightRecognitionResultsAndDropsLateCallbacks() {
        let iterations = 40
        for iteration in 0..<iterations {
            let module = ExpoSpeechRecognitionTesting.makeModule()
            let trackingLock = NSLock()
            var invalidated = false
            var eventsBeforeInvalidate = 0
            var eventsAfterInvalidate: [String] = []

            module.setEventObserverForTesting { name, _ in
                trackingLock.lock()
                if invalidated {
                    eventsAfterInvalidate.append(name)
                } else {
                    eventsBeforeInvalidate += 1
                }
                trackingLock.unlock()
            }
            module.addListener("result")
            module.addListener("nomatch")
            module.addListener("error")
            module.addListener("end")

            let methodQueue = DispatchQueue(label: "test.speech.methodQueue.\(iteration)")
            let resultQueueA = DispatchQueue(label: "test.speech.resultsA.\(iteration)")
            let resultQueueB = DispatchQueue(label: "test.speech.resultsB.\(iteration)")
            let group = DispatchGroup()

            for step in 0..<16 {
                group.enter()
                let queue = step.isMultiple(of: 2) ? resultQueueA : resultQueueB
                queue.async {
                    let nonEmpty = FakeSpeechRecognitionResult(
                        transcript: "utterance \(step)",
                        isFinal: step.isMultiple(of: 3)
                    )
                    module.handleRecognitionResult(nonEmpty, maxAlternatives: 2)
                    if step.isMultiple(of: 4) {
                        let emptyFinal = FakeSpeechRecognitionResult(transcript: "", isFinal: true)
                        module.handleRecognitionResult(emptyFinal, maxAlternatives: 1)
                    }
                    group.leave()
                }
            }

            group.enter()
            methodQueue.async {
                usleep(useconds_t((iteration % 4) * 200))
                module.invalidate()
                trackingLock.lock()
                invalidated = true
                trackingLock.unlock()
                group.leave()
            }

            group.enter()
            DispatchQueue.global(qos: .userInitiated).async {
                module.handleRecognitionError(NSError(domain: "test", code: 1))
                module.handleEnd()
                module.removeListeners(1)
                group.leave()
            }

            XCTAssertEqual(group.wait(timeout: .now() + 5.0), .success)

            // Explicitly exercise late callbacks after invalidation has completed.
            module.addListener("result")
            module.handleRecognitionResult(
                FakeSpeechRecognitionResult(transcript: "late result", isFinal: true),
                maxAlternatives: 1
            )
            module.handleRecognitionError(NSError(domain: "test", code: 2))
            module.handleEnd()

            trackingLock.lock()
            let lateEvents = eventsAfterInvalidate
            let earlyCount = eventsBeforeInvalidate
            trackingLock.unlock()

            XCTAssertGreaterThanOrEqual(earlyCount, 0)
            XCTAssertTrue(lateEvents.isEmpty, "Expected no events after invalidate, got \(lateEvents)")
            XCTAssertFalse(module.hasRetainedRecognitionStateForTesting)
        }
    }
}

private final class FakeTranscriptionSegment: SFTranscriptionSegment {
    private let stubSubstring: String

    init(substring: String) {
        self.stubSubstring = substring
        super.init()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var substring: String { stubSubstring }
    override var timestamp: TimeInterval { 0.1 }
    override var duration: TimeInterval { 0.25 }
    override var confidence: Float { 0.95 }
}

private final class FakeTranscription: SFTranscription {
    private let stubFormattedString: String
    private let stubSegments: [SFTranscriptionSegment]

    init(formattedString: String) {
        self.stubFormattedString = formattedString
        self.stubSegments = formattedString.isEmpty
            ? []
            : [FakeTranscriptionSegment(substring: formattedString)]
        super.init()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var formattedString: String { stubFormattedString }
    override var segments: [SFTranscriptionSegment] { stubSegments }
}

private final class FakeSpeechRecognitionResult: SFSpeechRecognitionResult {
    private let stubTranscriptions: [SFTranscription]
    private let stubIsFinal: Bool

    init(transcript: String, isFinal: Bool) {
        self.stubTranscriptions = transcript.isEmpty
            ? []
            : [FakeTranscription(formattedString: transcript)]
        self.stubIsFinal = isFinal
        super.init()
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var transcriptions: [SFTranscription] { stubTranscriptions }
    override var bestTranscription: SFTranscription {
        stubTranscriptions.first ?? FakeTranscription(formattedString: "")
    }
    override var isFinal: Bool { stubIsFinal }
}
