import Foundation
import XCTest
@testable import Actrium

final class GuestFileExportTests: XCTestCase {
    func testValidArgumentsAcceptNormalAndBoundaryInputs() {
        XCTAssertTrue(GuestFileExportCall(
            reloadKey: 0, name: "report.pdf", data: Data("hello".utf8)
        ).hasValidArguments)
        // Multi-byte UTF-8 name (emoji) exercises the byte-length limit.
        XCTAssertTrue(GuestFileExportCall(
            reloadKey: 3, name: "emoji-\u{1F600}.txt", data: Data()
        ).hasValidArguments)
        XCTAssertTrue(GuestFileExportCall(
            reloadKey: 0, name: String(repeating: "a", count: 255), data: Data()
        ).hasValidArguments)
        XCTAssertTrue(GuestFileExportCall(
            reloadKey: 0, name: "full.bin", data: Data(count: GuestFileExportCall.maxBytes)
        ).hasValidArguments)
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
                GuestFileExportCall(reloadKey: 0, name: name, data: Data()).hasValidArguments,
                "Expected invalid file name to be rejected: \(name.debugDescription)"
            )
        }
    }

    func testNegativeReloadKeyAndOversizedDataAreRejected() {
        XCTAssertFalse(GuestFileExportCall(
            reloadKey: -1, name: "report.pdf", data: Data()
        ).hasValidArguments)
        XCTAssertFalse(GuestFileExportCall(
            reloadKey: 0, name: "report.pdf", data: Data(count: GuestFileExportCall.maxBytes + 1)
        ).hasValidArguments)
    }

    func testBase64SizeLimitMatchesSevenMiBLimit() throws {
        let payload = Data((0..<GuestFileExportCall.maxBytes).map { UInt8($0 % 251) })
        let encoded = payload.base64EncodedString()
        XCTAssertEqual(encoded.utf8.count, GuestFileExportCall.maxBase64Bytes)
        XCTAssertEqual(Data(base64Encoded: encoded), payload)

        // 7 MiB % 3 == 1, so 7 MiB, 7 MiB + 1, and 7 MiB + 2 all encode to
        // maxBase64Bytes characters (padding shrinks from "==" to none). The
        // decoded byte count check in `hasValidArguments` rejects the overshoot.
        for extra in [1, 2] {
            let over = Data(count: GuestFileExportCall.maxBytes + extra)
            let encodedOver = over.base64EncodedString()
            XCTAssertEqual(encodedOver.utf8.count, GuestFileExportCall.maxBase64Bytes)
            let decodedOver = try XCTUnwrap(Data(base64Encoded: encodedOver))
            XCTAssertEqual(decodedOver.count, GuestFileExportCall.maxBytes + extra)
            XCTAssertFalse(GuestFileExportCall(
                reloadKey: 0, name: "full.bin", data: decodedOver
            ).hasValidArguments)
        }

        // 7 MiB + 3 starts a new three-byte group and exceeds maxBase64Bytes.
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
