import AVFoundation
import XCTest
@testable import Actrium

private final class TestSynthesizer: AVSpeechSynthesizer {
    private(set) var utterance: AVSpeechUtterance?
    private(set) var speakCount = 0
    private(set) var stopCount = 0

    override func speak(_ utterance: AVSpeechUtterance) {
        self.utterance = utterance
        speakCount += 1
    }

    override func stopSpeaking(at boundary: AVSpeechBoundary) -> Bool {
        stopCount += 1
        return true
    }
}

final class GuestTTSPlaybackTests: XCTestCase {
    @MainActor
    func testStalledPlaybackFailsOnceAndIgnoresLateCallbacks() async throws {
        let synthesizer = TestSynthesizer()
        let playback = GuestTTSPlayback(stallTimeout: .milliseconds(30), makeSynthesizer: { synthesizer })
        let stalled = expectation(description: "Stalled playback failed")
        var results: [GuestTTSPlayback.Status] = []

        try playback.speak(sessionId: "guest", text: "No callbacks", locale: nil, voice: .system) {
            results.append($0)
            stalled.fulfill()
        }
        let delegate = try XCTUnwrap(synthesizer.delegate)
        let utterance = try XCTUnwrap(synthesizer.utterance)
        await fulfillment(of: [stalled], timeout: 2)

        XCTAssertEqual(results, [.failed])
        XCTAssertEqual(synthesizer.stopCount, 1)
        XCTAssertNil(synthesizer.delegate)

        delegate.speechSynthesizer?(synthesizer, didFinish: utterance)
        playback.stop(sessionId: "guest")
        await Task.yield()
        XCTAssertEqual(results, [.failed])
        XCTAssertEqual(synthesizer.stopCount, 1)
    }

    @MainActor
    func testProgressExtendsDeadlineAndFinishDoesNotStopSynthesizer() async throws {
        let synthesizer = TestSynthesizer()
        let playback = GuestTTSPlayback(stallTimeout: .milliseconds(500), makeSynthesizer: { synthesizer })
        let finished = expectation(description: "Playback finished")
        var results: [GuestTTSPlayback.Status] = []

        try playback.speak(sessionId: "guest", text: "Still speaking", locale: nil, voice: .system) {
            results.append($0)
            finished.fulfill()
        }
        let utterance = try XCTUnwrap(synthesizer.utterance)
        synthesizer.delegate?.speechSynthesizer?(synthesizer, didStart: utterance)
        for _ in 0..<5 {
            try await Task.sleep(for: .milliseconds(120))
            synthesizer.delegate?.speechSynthesizer?(
                synthesizer, willSpeakRangeOfSpeechString: NSRange(location: 0, length: 5), utterance: utterance
            )
        }
        XCTAssertTrue(results.isEmpty, "Speech with progress must survive the first deadline")

        synthesizer.delegate?.speechSynthesizer?(synthesizer, didFinish: utterance)
        await fulfillment(of: [finished], timeout: 2)
        XCTAssertEqual(results, [.finished])
        XCTAssertEqual(synthesizer.stopCount, 0)
        XCTAssertNil(synthesizer.delegate)
    }

    @MainActor
    func testReplacementCancelsPreviousAndUnavailableVoiceDoesNotStart() throws {
        let synthesizers = [TestSynthesizer(), TestSynthesizer(), TestSynthesizer()]
        var created = 0
        let playback = GuestTTSPlayback(makeSynthesizer: {
            defer { created += 1 }
            return synthesizers[created]
        })
        var firstResults: [GuestTTSPlayback.Status] = []
        var secondResults: [GuestTTSPlayback.Status] = []
        var rejectedCompletionCalled = false

        try playback.speak(sessionId: "guest", text: "Previous", locale: nil, voice: .system) {
            firstResults.append($0)
        }
        try playback.speak(sessionId: "guest", text: "Replacement", locale: nil, voice: .system) {
            secondResults.append($0)
        }
        XCTAssertEqual(firstResults, [.cancelled])
        XCTAssertEqual(synthesizers[0].stopCount, 1)
        XCTAssertEqual(synthesizers[1].speakCount, 1)

        XCTAssertThrowsError(
            try playback.speak(sessionId: "guest", text: "Unavailable", locale: "zz-ZZ", voice: .male) { _ in
                rejectedCompletionCalled = true
            }
        ) { error in
            XCTAssertEqual(error as? GuestTTSError, .voiceUnavailable)
        }
        XCTAssertEqual(secondResults, [.cancelled])
        XCTAssertEqual(synthesizers[1].stopCount, 1)
        XCTAssertEqual(created, 2)
        XCTAssertEqual(synthesizers[2].speakCount, 0)
        XCTAssertFalse(rejectedCompletionCalled)
    }

    @MainActor
    func testAnotherBridgeKeepsSharedAudioSessionActive() async throws {
        let firstSynthesizer = TestSynthesizer()
        let secondSynthesizer = TestSynthesizer()
        var firstDeactivations = 0
        var secondDeactivations = 0
        let first = GuestTTSPlayback(
            makeSynthesizer: { firstSynthesizer },
            deactivateAudioSession: { firstDeactivations += 1 }
        )
        let second = GuestTTSPlayback(
            makeSynthesizer: { secondSynthesizer },
            deactivateAudioSession: { secondDeactivations += 1 }
        )
        let firstFinished = expectation(description: "First playback finished")
        let secondFinished = expectation(description: "Second playback finished")
        var firstResults: [GuestTTSPlayback.Status] = []
        var secondResults: [GuestTTSPlayback.Status] = []

        try first.speak(sessionId: "first", text: "First", locale: nil, voice: .system) {
            firstResults.append($0)
            firstFinished.fulfill()
        }
        try second.speak(sessionId: "second", text: "Second", locale: nil, voice: .system) {
            secondResults.append($0)
            secondFinished.fulfill()
        }
        let firstDelegate = try XCTUnwrap(firstSynthesizer.delegate)
        let firstUtterance = try XCTUnwrap(firstSynthesizer.utterance)
        let secondDelegate = try XCTUnwrap(secondSynthesizer.delegate)
        let secondUtterance = try XCTUnwrap(secondSynthesizer.utterance)

        // The first bridge must not deactivate audio while the second is still speaking.
        firstDelegate.speechSynthesizer?(firstSynthesizer, didFinish: firstUtterance)
        await Task.yield()
        await fulfillment(of: [firstFinished], timeout: 2)
        XCTAssertEqual(firstResults, [.finished])
        XCTAssertEqual(firstDeactivations, 0)
        XCTAssertEqual(secondDeactivations, 0)
        XCTAssertNotNil(secondSynthesizer.delegate)
        XCTAssertEqual(secondSynthesizer.stopCount, 0)

        secondDelegate.speechSynthesizer?(secondSynthesizer, didFinish: secondUtterance)
        await fulfillment(of: [secondFinished], timeout: 2)
        XCTAssertEqual(secondResults, [.finished])
        XCTAssertEqual(secondDeactivations, 1)
        XCTAssertEqual(secondSynthesizer.stopCount, 0)
    }

    @MainActor
    func testReleasedBridgeReleasesAudioOwnership() async throws {
        let firstSynthesizer = TestSynthesizer()
        let secondSynthesizer = TestSynthesizer()
        var firstDeactivations = 0
        var secondDeactivations = 0
        let first = GuestTTSPlayback(
            makeSynthesizer: { firstSynthesizer },
            deactivateAudioSession: { firstDeactivations += 1 }
        )
        let second = GuestTTSPlayback(
            makeSynthesizer: { secondSynthesizer },
            deactivateAudioSession: { secondDeactivations += 1 }
        )
        let secondFinished = expectation(description: "Remaining playback finished")

        try first.speak(sessionId: "first", text: "First", locale: nil, voice: .system) { _ in
            XCTFail("A released bridge must not deliver playback results")
        }
        try second.speak(sessionId: "second", text: "Second", locale: nil, voice: .system) { status in
            XCTAssertEqual(status, .finished)
            secondFinished.fulfill()
        }
        let secondDelegate = try XCTUnwrap(secondSynthesizer.delegate)
        let secondUtterance = try XCTUnwrap(secondSynthesizer.utterance)

        // Bridge invalidation releases its playback before the utterance finishes.
        first.releaseAll()
        XCTAssertEqual(firstSynthesizer.stopCount, 1)
        XCTAssertNil(firstSynthesizer.delegate)
        XCTAssertEqual(firstDeactivations, 0)
        XCTAssertEqual(secondDeactivations, 0)
        XCTAssertNotNil(secondSynthesizer.delegate)

        secondDelegate.speechSynthesizer?(secondSynthesizer, didFinish: secondUtterance)
        await fulfillment(of: [secondFinished], timeout: 2)
        XCTAssertEqual(secondDeactivations, 1)
        XCTAssertEqual(secondSynthesizer.stopCount, 0)
    }

    @MainActor
    func testExplicitStopCancelsAndRepeatedStopIsIdempotent() async throws {
        let synthesizer = TestSynthesizer()
        let playback = GuestTTSPlayback(makeSynthesizer: { synthesizer })
        var results: [GuestTTSPlayback.Status] = []
        try playback.speak(sessionId: "guest", text: "Stop", locale: nil, voice: .system) {
            results.append($0)
        }
        let delegate = try XCTUnwrap(synthesizer.delegate)
        let utterance = try XCTUnwrap(synthesizer.utterance)

        playback.stop(sessionId: "guest")
        playback.stop(sessionId: "guest")
        delegate.speechSynthesizer?(synthesizer, didCancel: utterance)
        await Task.yield()

        XCTAssertEqual(results, [.cancelled])
        XCTAssertEqual(synthesizer.stopCount, 1)
        XCTAssertNil(synthesizer.delegate)
    }
}
