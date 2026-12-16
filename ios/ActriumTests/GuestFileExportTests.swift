import Foundation
import XCTest
@testable import Actrium

final class GuestFileExportTests: XCTestCase {
    private func chunk(_ data: Data, reloadKey: Int = 0) throws -> GuestFileExportCall {
        let request = #"{"action":"write","transfer":1,"offset":0,"base64":"\#(data.base64EncodedString())"}"#
        return try GuestFileExportCall(reloadKey: reloadKey, request: request)
    }

    func testValidArgumentsAcceptNormalAndBoundaryInputs() throws {
        XCTAssertTrue(GuestFileExportCall.validName("report.pdf"))
        XCTAssertTrue(GuestFileExportCall.validName("emoji-\u{1F600}.txt"))
        XCTAssertTrue(GuestFileExportCall.validName(String(repeating: "a", count: 255)))
        XCTAssertTrue(try chunk(Data(count: GuestFileExportCall.maxBytes)).hasValidArguments)
    }

    func testInvalidFileNamesAreRejected() {
        let invalidNames = [
            "",
            ".",
            "..",
            "folder/report.pdf",
            "folder\\report.pdf",
            "report\n.pdf",
            "report\t.pdf",
            "report\u{0000}.pdf",
            "report\u{001F}.pdf",
            "report\u{007F}.pdf",
            String(repeating: "a", count: 256),
        ]
        for name in invalidNames {
            XCTAssertFalse(
                GuestFileExportCall.validName(name),
                "Expected invalid file name to be rejected: \(name.debugDescription)"
            )
        }
    }

    func testNegativeReloadKeyAndOversizedDataAreRejected() {
        XCTAssertThrowsError(try chunk(Data([1]), reloadKey: -1))
        XCTAssertThrowsError(try chunk(Data(count: GuestFileExportCall.maxBytes + 1)))
    }

    func testBase64SizeLimitMatchesChunkLimit() throws {
        let payload = Data((0..<GuestFileExportCall.maxBytes).map { UInt8($0 % 251) })
        let encoded = payload.base64EncodedString()
        XCTAssertEqual(encoded.utf8.count, GuestFileExportCall.maxBase64Bytes)
        XCTAssertEqual(Data(base64Encoded: encoded), payload)

        // 256 KiB % 3 == 1, so 256 KiB, 256 KiB + 1, and 256 KiB + 2 all encode to
        // maxBase64Bytes characters (padding shrinks from "==" to none). The
        // decoded byte count check in `hasValidArguments` rejects the overshoot.
        for extra in [1, 2] {
            let over = Data(count: GuestFileExportCall.maxBytes + extra)
            let encodedOver = over.base64EncodedString()
            XCTAssertEqual(encodedOver.utf8.count, GuestFileExportCall.maxBase64Bytes)
            let decodedOver = try XCTUnwrap(Data(base64Encoded: encodedOver))
            XCTAssertEqual(decodedOver.count, GuestFileExportCall.maxBytes + extra)
            XCTAssertThrowsError(try chunk(decodedOver))
        }

        // 256 KiB + 3 starts a new three-byte group and exceeds maxBase64Bytes.
        let threeBytesOverEncoded = Data(count: GuestFileExportCall.maxBytes + 3).base64EncodedString()
        XCTAssertGreaterThan(threeBytesOverEncoded.utf8.count, GuestFileExportCall.maxBase64Bytes)
        XCTAssertGreaterThan((encoded + "A").utf8.count, GuestFileExportCall.maxBase64Bytes)
    }

    func testMalformedBase64IsRejectedByDecoder() {
        for invalid in ["not base64!", "!!!!", "aGVsbG8", "aGVs bG8=", "aGVsbG8=\n"] {
            XCTAssertNil(Data(base64Encoded: invalid), "Expected invalid base64 to fail: \(invalid)")
        }
        XCTAssertNotNil(Data(base64Encoded: "aGVsbG8="))
    }

    @MainActor
    func testCapabilityPermissionValidationMatchesFileExportDeclarationAndReloadNonce() {
        let tab = Tab(
            title: "Console", permissions: ["host:file-export"], reloadNonce: 2
        )
        XCTAssertTrue(BrowserViewModel.isCapabilityPermissionRequestValid(
            tab: tab, expectedReloadNonce: 2, capability: GuestFileExportCall.capability
        ))
        XCTAssertFalse(BrowserViewModel.isCapabilityPermissionRequestValid(
            tab: tab, expectedReloadNonce: 1, capability: GuestFileExportCall.capability
        ))
        XCTAssertFalse(BrowserViewModel.isCapabilityPermissionRequestValid(
            tab: tab, expectedReloadNonce: 3, capability: GuestFileExportCall.capability
        ))
        XCTAssertFalse(BrowserViewModel.isCapabilityPermissionRequestValid(
            tab: tab, expectedReloadNonce: 2, capability: "host:file-import.pick"
        ))

        let exactTab = Tab(
            title: "Exact", permissions: [GuestFileExportCall.capability], reloadNonce: 0
        )
        XCTAssertTrue(BrowserViewModel.isCapabilityPermissionRequestValid(
            tab: exactTab, expectedReloadNonce: 0, capability: GuestFileExportCall.capability
        ))

        let undeclaredTab = Tab(
            title: "Undeclared", permissions: ["host:file-import"], reloadNonce: 0
        )
        XCTAssertFalse(BrowserViewModel.isCapabilityPermissionRequestValid(
            tab: undeclaredTab, expectedReloadNonce: 0, capability: GuestFileExportCall.capability
        ))
        XCTAssertFalse(BrowserViewModel.isCapabilityPermissionRequestValid(
            tab: nil, expectedReloadNonce: 0, capability: GuestFileExportCall.capability
        ))
    }
}
