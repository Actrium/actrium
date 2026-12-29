import UIKit
import UIKit.UIGestureRecognizerSubclass
import XCTest
@testable import Actrium

private final class StubTouch: UITouch {
    private let point: CGPoint

    init(point: CGPoint) {
        self.point = point
        super.init()
    }

    override func location(in view: UIView?) -> CGPoint {
        point
    }
}

private final class RecordingOutsideTouchRecognizer: PhoneAddressOutsideTouchRecognizer {
    var assignedStates: [UIGestureRecognizer.State] = []

    override var state: UIGestureRecognizer.State {
        get { super.state }
        set {
            assignedStates.append(newValue)
            super.state = newValue
        }
    }
}

@MainActor
final class PhoneAddressOutsideTouchTests: XCTestCase {
    func testCapsuleHitAreaExcludesTransparentCornersAndIncludesRoundedEnds() {
        let capsuleFrame = CGRect(x: 0, y: 0, width: 300, height: 50)

        // Four transparent corners of the bounding rect are outside the capsule.
        XCTAssertFalse(PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(CGPoint(x: 4, y: 4), in: capsuleFrame))
        XCTAssertFalse(PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(CGPoint(x: 296, y: 4), in: capsuleFrame))
        XCTAssertFalse(PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(CGPoint(x: 4, y: 46), in: capsuleFrame))
        XCTAssertFalse(PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(CGPoint(x: 296, y: 46), in: capsuleFrame))

        // Rounded ends and interior are inside the capsule.
        XCTAssertTrue(PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(CGPoint(x: 10, y: 25), in: capsuleFrame))
        XCTAssertTrue(PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(CGPoint(x: 150, y: 25), in: capsuleFrame))
        XCTAssertTrue(PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(CGPoint(x: 290, y: 25), in: capsuleFrame))
        XCTAssertFalse(PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(CGPoint(x: 150, y: 25), in: .zero))
    }

    func testCornerTapDismissesWhileRoundedEndTapKeepsEditingActive() {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
        let capsuleFrame = CGRect(x: 0, y: 0, width: 300, height: 50)
        var dismissCount = 0

        let recognizer = RecordingOutsideTouchRecognizer(
            isPointExcluded: { point in
                PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(point, in: capsuleFrame)
            },
            onOutsideInteraction: {
                dismissCount += 1
            }
        )
        window.addGestureRecognizer(recognizer)

        // Tap inside the rounded end: ignored (fails immediately), editing stays active.
        let insideTouch = StubTouch(point: CGPoint(x: 10, y: 25))
        recognizer.touchesBegan([insideTouch], with: UIEvent())
        XCTAssertEqual(recognizer.assignedStates.last, .failed)
        recognizer.reset()

        // Tap in the transparent corner (4, 4): treated as outside touch and dismisses.
        let cornerTouch = StubTouch(point: CGPoint(x: 4, y: 4))
        recognizer.touchesBegan([cornerTouch], with: UIEvent())
        XCTAssertEqual(recognizer.state, .possible)
        recognizer.touchesEnded([cornerTouch], with: UIEvent())
        XCTAssertEqual(recognizer.assignedStates.last, .ended)

        let dismissed = expectation(description: "deferred outside tap dismisses editing")
        DispatchQueue.main.async {
            dismissed.fulfill()
        }
        wait(for: [dismissed], timeout: 2.0)

        XCTAssertEqual(dismissCount, 1)
    }

    func testInterruptedTouchFailsWithoutDismissingAndNextOutsideTapStillDismisses() {
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 390, height: 844))
        let capsuleFrame = CGRect(x: 0, y: 0, width: 300, height: 50)
        var dismissCount = 0

        let recognizer = RecordingOutsideTouchRecognizer(
            isPointExcluded: { point in
                PhoneAddressOutsideTouchPolicy.isPointInsideExcludedCapsule(point, in: capsuleFrame)
            },
            onOutsideInteraction: {
                dismissCount += 1
            }
        )
        window.addGestureRecognizer(recognizer)

        // System interrupts an outside touch before finger lifts or moves 10pt.
        let interruptedTouch = StubTouch(point: CGPoint(x: 200, y: 300))
        recognizer.touchesBegan([interruptedTouch], with: UIEvent())
        XCTAssertEqual(recognizer.state, .possible)
        recognizer.touchesCancelled([interruptedTouch], with: UIEvent())
        XCTAssertEqual(recognizer.assignedStates.last, .failed)

        let afterCancel = expectation(description: "drain after cancelled touch")
        DispatchQueue.main.async {
            afterCancel.fulfill()
        }
        wait(for: [afterCancel], timeout: 2.0)
        XCTAssertEqual(dismissCount, 0)

        // UIKit resets the recognizer after .failed; the next outside tap must still dismiss.
        recognizer.reset()
        XCTAssertEqual(recognizer.state, .possible)

        let nextTouch = StubTouch(point: CGPoint(x: 200, y: 300))
        recognizer.touchesBegan([nextTouch], with: UIEvent())
        XCTAssertEqual(recognizer.state, .possible)
        recognizer.touchesEnded([nextTouch], with: UIEvent())
        XCTAssertEqual(recognizer.assignedStates.last, .ended)

        let afterNextTap = expectation(description: "next outside tap dismisses editing")
        DispatchQueue.main.async {
            afterNextTap.fulfill()
        }
        wait(for: [afterNextTap], timeout: 2.0)
        XCTAssertEqual(dismissCount, 1)
    }
}
