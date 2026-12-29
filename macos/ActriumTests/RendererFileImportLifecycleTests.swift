import ActriumCore
import ActriumIPC
import AVKit
import AppKit
import Foundation
import PDFKit
import Quartz
import Testing
@testable import Actrium

@MainActor
struct RendererFileImportLifecycleTests {
    @Test func exportRecoversAfterFocusLossAndIgnoresLateAbort() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let exporter = RendererFileExport()
        let tab = UUID()
        defer { exporter.cancel(tabId: tab) }
        func request(_ json: String, focused: Bool = true) async throws -> String? {
            let call = try GuestFileExportCall(reloadKey: 1, request: json)
            let reply = await exporter.reply(to: call, tabId: tab, selectedFile: { _ in
                throw RendererLocalFile.Failure.unavailable
            }, authorizedWindow: { _ in focused ? window : nil })
            return reply.error
        }
        let first = #"{"action":"write","transfer":1,"offset":0,"base64":"YQ=="}"#
        let second = #"{"action":"write","transfer":1,"offset":1,"base64":"Yg=="}"#
        let abort = #"{"action":"abort","transfer":1}"#
        #expect(try await request(first) == nil)
        #expect(try await request(second, focused: false) != nil)
        #expect(try await request(second) != nil)
        #expect(try await request(#"{"action":"write","transfer":2,"offset":0,"base64":"Yw=="}"#) == nil)
        #expect(try await request(abort, focused: false) == nil)
        #expect(try await request(#"{"action":"write","transfer":2,"offset":1,"base64":"ZA=="}"#) == nil)
    }

    @Test func referencesCarryMetadataOnlyAndExpireOnReload() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        let sizes = [8, 4, 4, 16].map { $0 * 1024 * 1024 }
        let originals = try sizes.enumerated().map { index, size in
            let url = directory.appendingPathComponent("attachment-\(index).pdf")
            try Data([0x42]).write(to: url)
            let handle = try FileHandle(forWritingTo: url)
            try handle.truncate(atOffset: UInt64(size))
            try handle.close()
            return try RendererLocalFile(url: url)
        }
        let picker = ControlledPicker(result: .success(originals.map(SelectedGuestFile.reference)))
        let broker = RendererFileImport(makePicker: { picker })
        let tabId = UUID()
        let result = try await request(broker, tabId: tabId, reloadKey: 1, reference: true) { window }
        let references = try #require(result.references)
        #expect(references.map(\.size) == sizes)
        #expect(result.files.isEmpty)
        #expect(try result.encodedJSON().utf8.count < 1024)
        let fileId = try #require(references.first?.fileId)
        let read = GuestFileAccessCall(reloadKey: 1, fileId: fileId, operation: .read, offset: 0)
        let response = await access(broker, read, tabId: tabId)
        let chunk = try #require(response.data)
        #expect(chunk.count == GuestFileAccessCall.chunkBytes)
        #expect(chunk.first == 0x42)
        #expect(throws: RendererLocalFile.Failure.unavailable) { try broker.file(fileId, tabId: UUID(), reloadKey: 1) }
        broker.update(tabId: tabId, reloadKey: 2)
        #expect(throws: RendererLocalFile.Failure.unavailable) { try broker.file(fileId, tabId: tabId, reloadKey: 1) }
    }

    @Test func videoSurfacePausesOnHideAndReleasesThePlayerOnClose() throws {
        let surface = RendererSurfaceHostView(frame: NSRect(x: 0, y: 0, width: 640, height: 480))
        surface.isFocusedTab = true
        let overlay = GuestNativePreview(fileId: UUID(), reloadKey: 1, session: 1, top: 52)
        let player = AVPlayer()
        overlay.showVideo(player, on: surface)
        let view = try #require(overlay.subviews.compactMap { $0 as? AVPlayerView }.first)
        #expect(view.player === player)
        #expect(view.showsFullScreenToggleButton)
        surface.isFocusedTab = false
        #expect(overlay.isHidden && player.rate == 0)
        overlay.finish()
        #expect(view.player == nil && surface.nativePreview == nil)
    }

    @Test func invalidLocalVideoDoesNotStartAPlayer() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).MP4")
        try Data([1, 2]).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        #expect(GuestVideo.supports(url.lastPathComponent))
        #expect(!GuestVideo.supports("movie.mp4.exe"))
        await #expect(throws: (any Error).self) { try await GuestVideo.player(for: url) }
    }

    @Test func officePreviewOwnsQuickLookUntilTheSessionEnds() throws {
        let surface = RendererSurfaceHostView(frame: NSRect(x: 0, y: 0, width: 640, height: 480))
        let window = NSWindow(contentRect: surface.frame, styleMask: .titled, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = surface
        surface.isFocusedTab = true
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).docx")
        let text = NSAttributedString(string: "Office preview")
        try text.data(from: NSRange(location: 0, length: text.length),
                      documentAttributes: [.documentType: NSAttributedString.DocumentType.officeOpenXML]).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }

        let overlay = GuestNativePreview(fileId: UUID(), reloadKey: 1, session: 1, top: 52)
        try overlay.show(url, on: surface)
        defer { overlay.finish() }
        let view = try #require(overlay.subviews.compactMap { $0 as? QLPreviewView }.first)
        try #require(!view.shouldCloseWithWindow)
        overlay.detach()
        #expect(view.previewItem?.previewItemURL == url)
        overlay.attach(to: surface)
        #expect(view.previewItem?.previewItemURL == url)
        window.close()
        #expect(view.previewItem?.previewItemURL == url)
        overlay.finish()
        #expect(view.previewItem == nil)
        #expect(surface.nativePreview == nil)
    }

    @Test func officeOverlayKeepsTheHeaderInteractiveAndFollowsTheSurface() throws {
        let surface = RendererSurfaceHostView(frame: NSRect(x: 0, y: 0, width: 640, height: 480))
        let window = PickerTestWindow(contentRect: surface.frame, styleMask: [], backing: .buffered, defer: false)
        let container = NSView(frame: surface.frame)
        window.contentView = container
        container.addSubview(surface)
        surface.isFocusedTab = true
        let overlay = GuestNativePreview(fileId: UUID(), reloadKey: 1, session: 2, top: 52)
        overlay.attach(to: surface)
        #expect(overlay.frame == NSRect(x: 0, y: 52, width: 640, height: 428))
        let header = surface.convert(NSPoint(x: 40, y: 20), to: surface.superview)
        let body = surface.convert(NSPoint(x: 40, y: 140), to: surface.superview)
        #expect(surface.hitTest(header) === surface)
        #expect(surface.hitTest(body) === overlay)
        surface.apply(size: NSSize(width: 900, height: 600), isOverviewMode: false)
        #expect(overlay.frame == NSRect(x: 0, y: 52, width: 900, height: 548))
        surface.isFocusedTab = false
        #expect(overlay.isHidden)
        surface.isFocusedTab = true
        #expect(!overlay.isHidden)
        surface.prepareForReuse()
        #expect(overlay.superview == nil)
    }

    @Test func officePlacementRejectsInvalidInsetsAndStaleCloseRequests() {
        let fileId = UUID()
        let preview = GuestNativePreview(fileId: fileId, reloadKey: 3, session: 10, top: 52)
        #expect(!preview.matches(fileId: fileId, reloadKey: 3, session: 9))
        #expect(!preview.matches(fileId: fileId, reloadKey: 2, session: 10))
        #expect(!preview.matches(fileId: UUID(), reloadKey: 3, session: 10))
        #expect(preview.matches(fileId: fileId, reloadKey: 3, session: 10))
        #expect(!GuestFileAccessCall.PreviewLayout(session: 1, top: 51).isValid)
        #expect(GuestFileAccessCall.PreviewLayout(session: 1, top: 52).isValid)
        #expect(!GuestFileAccessCall.PreviewLayout(session: 1, top: .infinity).isValid)
        #expect(GuestFileAccessCall.PreviewLayout(session: 1, top: nil).isValid)
    }

    @Test func closingAnOldOfficeSessionCannotRemoveItsReplacement() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).docx")
        try Data([1]).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let selected = try RendererLocalFile(url: url)
        let picker = ControlledPicker(result: .success([.reference(selected)]))
        let broker = RendererFileImport(makePicker: { picker })
        let tab = UUID()
        _ = try await request(broker, tabId: tab, reloadKey: 1, reference: true) { window }
        broker.previewWindow = { _, _ in window }
        let id = selected.reference.fileId
        func send(_ session: Int, top: Double?) {
            let call = GuestFileAccessCall(reloadKey: 1, fileId: id, operation: .previewLayout,
                                           placement: .init(session: session, top: top))
            broker.startAccess(call, tabId: tab, deliver: { _, _ in }, immediate: { reply in
                #expect(reply.error == nil)
            })
        }
        send(1, top: 52)
        send(2, top: 52)
        send(1, top: nil)
        #expect(broker.nativePreviews[tab]?.matches(fileId: id, reloadKey: 1, session: 2) == true)
        send(2, top: nil)
        #expect(broker.nativePreviews[tab] == nil)
        send(3, top: 52)
        broker.update(tabId: tab, reloadKey: 2)
        #expect(broker.nativePreviews[tab] == nil)
        broker.close(tabId: tab)
    }

    @Test func pdfPagesStayBoundedAndExpireOnRelease() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).PDF")
        let document = PDFDocument()
        document.insert(PDFPage(), at: 0)
        document.insert(PDFPage(), at: 1)
        try #require(document.write(to: url))
        defer { try? FileManager.default.removeItem(at: url) }
        let original = try RendererLocalFile(url: url)
        let picker = ControlledPicker(result: .success([.reference(original)]))
        let broker = RendererFileImport(makePicker: { picker })
        let tab = UUID()
        _ = try await request(broker, tabId: tab, reloadKey: 1, reference: true) { window }
        broker.previewWindow = { _, _ in window }
        let id = original.reference.fileId
        let result = await access(broker, .init(reloadKey: 1, fileId: id, operation: .pdfPage, offset: 1), tabId: tab)
        let page = try #require(result.page)
        #expect(page.count == 2)
        #expect(page.width * page.height <= 2_000_000)
        #expect(result.data?.starts(with: [0xff, 0xd8]) == true)
        _ = await access(broker, .init(reloadKey: 1, fileId: id, operation: .release), tabId: tab)
        let stale = await access(broker, .init(reloadKey: 1, fileId: id, operation: .pdfPage, offset: 0), tabId: tab)
        #expect(stale.error != nil)
    }

    @Test func textPreviewReadsTheOwnedReferenceWithinBudget() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        for (ext, count) in [("TXT", 0), ("md", 1), ("markdown", 65536), ("json", 65537), ("txt", 1024 * 1024)] {
            let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).\(ext)")
            let bytes = Data(repeating: 65, count: count)
            try bytes.write(to: url)
            defer { try? FileManager.default.removeItem(at: url) }
            let original = try RendererLocalFile(url: url)
            let picker = ControlledPicker(result: .success([.reference(original)]))
            let broker = RendererFileImport(makePicker: { picker })
            let tab = UUID()
            _ = try await request(broker, tabId: tab, reloadKey: 1, reference: true) { window }
            broker.previewWindow = { _, _ in window }
            let call = GuestFileAccessCall(reloadKey: 1, fileId: original.reference.fileId, operation: .preview)
            let reply = await access(broker, call, tabId: tab)
            #expect(reply.error == nil)
            #expect(reply.previewName == url.lastPathComponent)
            #expect(reply.data == bytes)
            broker.close(tabId: tab)
            let stale = await access(broker, call, tabId: tab)
            #expect(stale.error != nil)
        }
    }

    @Test func previewAtSixteenMiBReadsBoundedPagesAndKeepsUTF8Intact() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).txt")
        try Data().write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let page = 1024 * 1024
        let writer = try FileHandle(forWritingTo: url)
        let block = Data(repeating: 65, count: page)
        for _ in 0..<16 { try writer.write(contentsOf: block) }
        try writer.seek(toOffset: UInt64(page - 2))
        try writer.write(contentsOf: Data("😀".utf8))
        try writer.seek(toOffset: UInt64(16 * page - 3))
        try writer.write(contentsOf: Data("end".utf8))
        try writer.close()
        let file = try RendererLocalFile(url: url)
        let broker = RendererFileImport()
        let tab = UUID()
        let id = try #require(UUID(uuidString: broker.registerStored(url, tabId: tab, reloadKey: 1)))
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        broker.previewWindow = { _, _ in window }
        func preview(_ index: Int) async -> GuestFileAccessReply {
            await access(broker, .init(reloadKey: 1, fileId: id, operation: .preview, offset: index), tabId: tab)
        }
        let first = await preview(0)
        #expect(first.textPageCount == 16)
        #expect(first.version != nil)
        #expect(first.data?.count == page - 2)
        let second = await preview(1)
        #expect(second.version == first.version)
        #expect(second.data?.prefix(4) == Data("😀".utf8))
        #expect(second.data?.count == page + 2)
        let last = await preview(15)
        #expect(last.data?.suffix(3) == Data("end".utf8))
        #expect(try last.encodedJSON().utf8.count < 10_000_000)
        #expect(await preview(16).error != nil)
        #expect(try file.textPreviewPage(15).suffix(3) == Data("end".utf8))
    }

    @Test func largeReferencePreviewKeepsTheTextOnDisk() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).txt")
        try Data([65]).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let writer = try FileHandle(forWritingTo: url)
        try writer.truncate(atOffset: UInt64(16 * 1024 * 1024 + 1))
        try writer.close()
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let file = try RendererLocalFile(url: url)
        let picker = ControlledPicker(result: .success([.reference(file)]))
        let broker = RendererFileImport(makePicker: { picker })
        let tab = UUID()
        _ = try await request(broker, tabId: tab, reloadKey: 1, reference: true, source: .files) { window }
        broker.previewWindow = { _, _ in window }
        let id = file.reference.fileId
        let preview = await access(broker, .init(reloadKey: 1, fileId: id, operation: .preview), tabId: tab)
        #expect(preview.error == nil)
        #expect(preview.previewName == url.lastPathComponent)
        #expect(preview.data == nil)
        let read = await access(broker, .init(reloadKey: 1, fileId: id, operation: .read, offset: 0), tabId: tab)
        #expect(read.data?.count == GuestFileAccessCall.chunkBytes)
    }

    @Test func inactiveAndRevokedPreviewsDoNotReportAStaleFile() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).pdf")
        try Data([1]).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let original = try RendererLocalFile(url: url)
        let picker = ControlledPicker(result: .success([.reference(original)]))
        let broker = RendererFileImport(makePicker: { picker })
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let tabId = UUID()
        _ = try await request(broker, tabId: tabId, reloadKey: 1, reference: true) { window }
        for error in [RendererFileImport.PreviewFailure.inactive, .revoked, .busy, .undeclared] {
            broker.previewWindow = { _, _ in throw error }
            let call = GuestFileAccessCall(reloadKey: 1, fileId: original.reference.fileId, operation: .preview)
            let reply = await access(broker, call, tabId: tabId)
            #expect(reply.error == error.errorDescription)
            #expect(reply.error != RendererLocalFile.Failure.unavailable.errorDescription)
        }
    }

    @Test func fileAccessKeepsItsDocumentQuotaWhileAReplyIsWaiting() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data([1]).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let original = try RendererLocalFile(url: url)
        let picker = ControlledPicker(result: .success([.reference(original)]))
        let io = RendererFileIO(maxPerTab: 1)
        let broker = RendererFileImport(fileIO: io, makePicker: { picker })
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let tabId = UUID()
        _ = try await request(broker, tabId: tabId, reloadKey: 1, reference: true) { window }

        let first = GuestFileAccessCall(reloadKey: 1, fileId: original.reference.fileId, operation: .read, offset: 0)
        var finishReply: CheckedContinuation<Void, Never>?
        var replyCancelled: Bool?
        defer { finishReply?.resume() }
        broker.startAccess(first, tabId: tabId) { reply, _ in
            #expect(reply.data == Data([1]))
            await withCheckedContinuation { finishReply = $0 }
            replyCancelled = Task.isCancelled
        } immediate: { _ in Issue.record("The first request should be accepted.") }
        let deadline = ContinuousClock.now + .seconds(1)
        while finishReply == nil && .now < deadline { try await Task.sleep(for: .milliseconds(5)) }
        try #require(finishReply != nil)
        #expect(broker.hasPendingAccess(tabId))
        #expect(!broker.hasPendingAccess(UUID()))

        let second = GuestFileAccessCall(reloadKey: 1, fileId: original.reference.fileId, operation: .thumbnail)
        let denied = await access(broker, second, tabId: tabId)
        #expect(denied.error == RendererFileIO.Failure.busy.errorDescription)
        #expect(denied.data == nil)
        _ = try io.reserve(tabId: UUID())

        broker.cancelAccess(.init(id: first.id, reloadKey: 1), tabId: tabId)
        let continuation = finishReply
        finishReply = nil
        continuation?.resume()
        let cancelDeadline = ContinuousClock.now + .seconds(1)
        while replyCancelled == nil && .now < cancelDeadline { try await Task.sleep(for: .milliseconds(5)) }
        #expect(replyCancelled == true)
        #expect(!broker.hasPendingAccess(tabId))
    }

    @Test func readsAndDecodesAnUnlinkedProviderFileThroughItsDescriptor() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).png")
        let png = try #require(Data(base64Encoded:
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAACklEQVR4nGMAAQAABQABDQottAAAAABJRU5ErkJggg=="
        ))
        try png.write(to: url)
        let file = try RendererLocalFile(url: url)
        try FileManager.default.removeItem(at: url)
        #expect(try file.read(offset: 0, count: file.reference.size) == png)
        #expect(try file.image(thumbnail: true) != nil)
        #expect(try file.image(thumbnail: false) != nil)
    }

    @Test func documentPreviewRejectsAReplacementAtTheSelectedPath() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID().uuidString).docx")
        try Data([1]).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let file = try RendererLocalFile(url: url)
        #expect(try file.documentURL() == url)
        try Data([2]).write(to: url, options: .atomic)
        #expect(throws: RendererLocalFile.Failure.changed) { try file.documentURL() }
    }

    @Test func rejectsAnOriginalEditedAfterSelection() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data([1]).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let file = try RendererLocalFile(url: url)
        let handle = try FileHandle(forWritingTo: url)
        try handle.truncate(atOffset: 8)
        try handle.close()
        #expect(throws: RendererLocalFile.Failure.changed) { try file.read(offset: 0, count: 1) }
    }

    @Test func reloadCancelsTheOldRequestAndIgnoresItsLateResult() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let oldPicker = ControlledPicker()
        let newPicker = ControlledPicker()
        var pickers = [oldPicker, newPicker]
        let broker = RendererFileImport(makePicker: { pickers.removeFirst() })
        let tabId = UUID()
        defer {
            broker.cancel(tabId: tabId)
            oldPicker.finish(.success([]))
            newPicker.finish(.success([]))
        }
        let oldRequest = Task { try await request(broker, tabId: tabId, reloadKey: 1) { window } }
        try await oldPicker.waitUntilStarted()
        broker.update(tabId: tabId, reloadKey: 2)
        #expect(try await oldRequest.value.error != nil)
        #expect(oldPicker.cancelled)

        let newRequest = Task { try await request(broker, tabId: tabId, reloadKey: 2) { window } }
        try await newPicker.waitUntilStarted()
        oldPicker.finish(.success([.inline(.init(name: "stale.txt", data: Data([1])))]))
        await Task.yield()
        let busy = try await request(broker, tabId: tabId, reloadKey: 2) { window }
        #expect(busy.error == "A selection dialog is already open.")
        newPicker.finish(.success([.inline(.init(name: "current.txt", data: Data([2])))]))
        let result = try await newRequest.value
        #expect(result.error == nil)
        #expect(result.files.map(\.name) == ["current.txt"])
    }

    @Test func aTimedOutRequestReleasesItsPickerAndAllowsRetry() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let stalled = ControlledPicker()
        let retry = ControlledPicker(result: .success([.inline(.init(name: "retry.txt", data: Data()))]))
        var pickers = [stalled, retry]
        let broker = RendererFileImport(timeout: 0.1, makePicker: { pickers.removeFirst() })
        let tabId = UUID()
        defer { stalled.finish(.success([])) }
        let pending = Task { try await request(broker, tabId: tabId, reloadKey: 1) { window } }
        try await stalled.waitUntilStarted()
        let result = try await pending.value
        #expect(result.error == "The file selection timed out.")
        #expect(result.files.isEmpty)
        #expect(stalled.cancelled)
        let selected = try await request(broker, tabId: tabId, reloadKey: 1) { window }
        #expect(selected.error == nil)
        #expect(selected.files.map(\.name) == ["retry.txt"])
    }

    @Test func closingTheTabReleasesItsRequestWithoutWaitingForTheProvider() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let picker = ControlledPicker()
        let broker = RendererFileImport(makePicker: { picker })
        let tabId = UUID()
        defer { picker.finish(.success([])) }
        let pending = Task { try await request(broker, tabId: tabId, reloadKey: 1) { window } }
        try await picker.waitUntilStarted()
        broker.update(tabId: tabId, reloadKey: 1)
        #expect(!picker.cancelled)
        broker.cancel(tabId: tabId)
        let result = try await pending.value
        #expect(picker.cancelled)
        #expect(result.error != nil)
        #expect(result.files.isEmpty)
    }

    @Test func revokingAuthorizationCancelsAnInFlightSelection() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let picker = ControlledPicker()
        let broker = RendererFileImport(makePicker: { picker })
        let tabId = UUID()
        var authorized = true
        defer { picker.finish(.success([])) }
        let pending = Task {
            try await request(broker, tabId: tabId, reloadKey: 1) { authorized ? window : nil }
        }
        try await picker.waitUntilStarted()
        authorized = false
        broker.update(tabId: tabId, reloadKey: 1)
        let result = try await pending.value
        #expect(picker.cancelled)
        #expect(result.error != nil)
        #expect(result.files.isEmpty)
    }

    @Test func lateRevocationPreventsDeliveryOfAlreadyReadFiles() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let picker = ControlledPicker()
        let broker = RendererFileImport(makePicker: { picker })
        let tabId = UUID()
        var authorized = true
        let pending = Task {
            try await request(broker, tabId: tabId, reloadKey: 1) { authorized ? window : nil }
        }
        try await picker.waitUntilStarted()
        authorized = false
        picker.finish(.success([.inline(.init(name: "private.txt", data: Data([1])))]))
        let result = try await pending.value
        #expect(result.error == "File import authorization changed.")
        #expect(result.files.isEmpty)
    }

    @Test func cancellationAndReadFailuresAllowTheNextSelection() async throws {
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let cancelled = ControlledPicker(result: .success([]))
        let failed = ControlledPicker(result: .failure(CocoaError(.fileReadNoSuchFile)))
        let selected = ControlledPicker(result: .success([.inline(.init(name: "retry.txt", data: Data()))]))
        var pickers = [cancelled, failed, selected]
        let broker = RendererFileImport(makePicker: { pickers.removeFirst() })
        let tabId = UUID()
        let first = try await request(broker, tabId: tabId, reloadKey: 1) { window }
        #expect(first.error == nil && first.files.isEmpty)
        let second = try await request(broker, tabId: tabId, reloadKey: 1) { window }
        #expect(second.error == "Could not read the selected items.")
        let third = try await request(broker, tabId: tabId, reloadKey: 1) { window }
        #expect(third.error == nil)
        #expect(third.files.map(\.name) == ["retry.txt"])
    }

    @Test func revocationDuringStagingAndReleasedIDsNeverChangeOriginals() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data("original".utf8).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let original = try RendererLocalFile(url: url)
        let id = original.reference.fileId
        let picker = ControlledPicker(result: .success([.reference(original)]))
        let broker = RendererFileImport(makePicker: { picker })
        let tab = UUID()
        _ = try await request(broker, tabId: tab, reloadKey: 1, reference: true, source: .files) { window }
        let write = #"{"action":"writeText","fileId":"\#(id)","content":"changed"}"#
        let deadline = GuestLocalStorageCall.deadline(forReference: true)
        await #expect(throws: RendererReferenceEdit.Expired.self) {
            try await broker.editReference(id, tabId: tab, reloadKey: 1, request: write, deadline: 0) { true }
        }
        var authorized = true
        await #expect(throws: RendererFileImport.PreviewFailure.self) {
            try await broker.editReference(id, tabId: tab, reloadKey: 1, request: write, deadline: deadline) {
                defer { authorized = false }
                return authorized
            }
        }
        _ = await access(broker, .init(reloadKey: 1, fileId: id, operation: .release), tabId: tab)
        await #expect(throws: RendererLocalFile.Failure.unavailable) {
            try await broker.editReference(id, tabId: tab, reloadKey: 1, request: write, deadline: deadline) { true }
        }
        #expect(try String(contentsOf: url, encoding: .utf8) == "original")
    }

    private func pickOriginal(_ url: URL, failReopen: Bool = false) async throws -> (RendererFileImport, UUID, UUID) {
        try Data("old".utf8).write(to: url)
        let original = try RendererLocalFile(url: url)
        let picker = ControlledPicker(result: .success([.reference(original)]))
        let broker = failReopen ? RendererFileImport(
            reopen: { _, _ in throw RendererLocalFile.Failure.unavailable }, makePicker: { picker }
        ) : RendererFileImport(makePicker: { picker })
        let tab = UUID()
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        _ = try await request(broker, tabId: tab, reloadKey: 1, reference: true, source: .files) { window }
        return (broker, tab, original.reference.fileId)
    }

    @Test func readsTrackTheSavedVersionAcrossFileSizeChanges() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: url) }
        let (broker, tab, id) = try await pickOriginal(url)
        let read = GuestFileAccessCall(reloadKey: 1, fileId: id, operation: .read, offset: 0)
        var version = id
        #expect(await access(broker, read, tabId: tab).version == version)
        for content in ["new", "longer", "x"] {
            let write = #"{"action":"writeText","fileId":"\#(id)","content":"\#(content)"}"#
            let result = try await broker.editReference(
                id, tabId: tab, reloadKey: 1, request: write, deadline: GuestLocalStorageCall.deadline(forReference: true)
            ) { true }
            let reply = await access(broker, read, tabId: tab)
            let next = try #require(reply.version)
            #expect(next != version)
            #expect(result.contains(next.uuidString))
            #expect(reply.data == Data(content.utf8))
            version = next
        }
    }

    @Test func aSavedFileThatCannotReopenInvalidatesTheOldReference() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: url) }
        let (broker, tab, id) = try await pickOriginal(url, failReopen: true)
        let write = #"{"action":"writeText","fileId":"\#(id)","content":"new"}"#
        await #expect(throws: RendererLocalFile.Failure.savedButUnavailable) {
            try await broker.editReference(id, tabId: tab, reloadKey: 1, request: write,
                                           deadline: GuestLocalStorageCall.deadline(forReference: true)) { true }
        }
        #expect(try String(contentsOf: url, encoding: .utf8) == "new")
        #expect(throws: RendererLocalFile.Failure.unavailable) { try broker.file(id, tabId: tab, reloadKey: 1) }
    }

    @Test func onlyLivePickerFilesCanBeCommitted() throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data("before".utf8).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let file = try RendererLocalFile(url: url)
        let request = #"{"action":"writeText","fileId":"\#(file.reference.fileId)","content":"after"}"#
        let deadline = GuestLocalStorageCall.deadline(forReference: true)
        for source in [RendererLocalFile.Source.photo, .storedCopy] {
            let alias = try RendererLocalFile(url: url, source: source)
            #expect(throws: RendererLocalFile.Failure.unavailable) {
                try RendererReferenceEdit(file: alias, request: request, deadline: deadline)
            }
        }
        let staged = try RendererReferenceEdit(file: file, request: request, deadline: deadline)
        try Data("changed elsewhere".utf8).write(to: url)
        #expect(throws: RendererLocalFile.Failure.changed) { try staged.commit(to: file) }
        #expect(try String(contentsOf: url, encoding: .utf8) == "changed elsewhere")
    }

    @Test func referenceWritesRequireLiveAccessAndPreserveThePickerID() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent("note.txt")
        try Data("hello".utf8).write(to: url)
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let original = try RendererLocalFile(url: url)
        let picker = ControlledPicker(result: .success([.reference(original)]))
        let broker = RendererFileImport(makePicker: { picker })
        let tab = UUID()
        _ = try await request(broker, tabId: tab, reloadKey: 1, reference: true, source: .files) { window }
        let storage = RendererLocalStorage(database: GuestLocalStorage(path: ":memory:"))
        storage.fileImport = broker
        let id = original.reference.fileId
        let manifest = #"{"hostModules":{"fs":{"rpc":["edit","write"]},"file-import":{"rpc":["pick"]}}}"#
        let config: [String: Any] = ["localStorageOrigin": "test", "reloadKey": 1, "capabilityManifestJSON": manifest,
                                     "permissions": ["host:fs.edit", "host:fs.write", "host:file-import.pick", "host:file-reference.write"]]
        let document = try #require(UUID(uuidString: storage.prepare(tabId: tab, config: config)["localStorageDocumentId"] as? String ?? ""))
        func send(_ operation: GuestLocalStorageCall.Operation, _ fields: [String: Any]) async throws -> GuestLocalStorageReply {
            var input = fields
            input["action"] = operation.rawValue
            input["fileId"] = id.uuidString
            input["reference"] = true
            let data = try JSONSerialization.data(withJSONObject: input)
            let call = GuestLocalStorageCall(id: UUID(), documentId: document, operation: operation, key: "", value: String(decoding: data, as: UTF8.self))
            let json = String(decoding: try JSONEncoder().encode(call), as: UTF8.self)
            let response = try await storage.reply(to: json, tabId: tab)
            return try JSONDecoder().decode(GuestLocalStorageReply.self, from: Data(try #require(response).utf8))
        }
        let edit = ["oldString": "hello", "newString": "updated"]
        #expect(try await send(.editText, edit).error != nil)
        #expect(try String(contentsOf: url, encoding: .utf8) == "hello")
        storage.canWriteReference = { $0 == tab && $1 == 1 }
        let saved = try await send(.editText, edit)
        #expect(saved.error == nil)
        #expect(saved.value?.contains(id.uuidString) == true)
        #expect(try String(contentsOf: url, encoding: .utf8) == "updated")
        #expect(try await send(.editText, ["insertAt": "end", "newString": "next"]).error == nil)
        #expect(try await send(.writeText, ["content": "final"]).error == nil)
        let updated = try broker.file(id, tabId: tab, reloadKey: 1)
        #expect(updated.reference.fileId == id)
        #expect(updated.version != original.version)
        #expect(try updated.read(offset: 0, count: 100) == Data("final".utf8))
        try Data("external".utf8).write(to: url, options: .atomic)
        #expect(try await send(.writeText, ["content": "stale"]).error != nil)
        #expect(try String(contentsOf: url, encoding: .utf8) == "external")
        #expect(try broker.file(id, tabId: tab, reloadKey: 1) === updated)
    }

    @Test func retainedOriginalRequiresItsOwnOriginAndCurrentGrant() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data("hello".utf8).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let original = try RendererLocalFile(url: url)
        let id = original.reference.fileId
        let picker = ControlledPicker(result: .success([.reference(original)]))
        let broker = RendererFileImport(makePicker: { picker })
        let window = PickerTestWindow(contentRect: .zero, styleMask: [], backing: .buffered, defer: true)
        let tab = UUID()
        _ = try await request(broker, tabId: tab, reloadKey: 1, reference: true, source: .files) { window }
        let database = GuestLocalStorage(path: ":memory:")
        func send(_ action: String, _ host: RendererFileImport, origin: String = "one",
                  allowed: Bool = true) async throws -> GuestLocalStorageReply {
            let storage = RendererLocalStorage(database: database)
            storage.fileImport = host
            storage.canAccessOriginal = { _, _ in allowed }
            let manifest = #"{"hostModules":{"file-storage":{"rpc":["get","remove"]}}}"#
            let config: [String: Any] = ["localStorageOrigin": origin, "reloadKey": 1,
                                         "capabilityManifestJSON": manifest, "permissions": ["host:file-storage"]]
            let raw = storage.prepare(tabId: tab, config: config)["localStorageDocumentId"] as? String
            let document = try #require(UUID(uuidString: raw ?? ""))
            let data = try JSONEncoder().encode(["action": action, "fileId": id.uuidString])
            let call = GuestLocalStorageCall(id: UUID(), documentId: document,
                                            operation: action == "forget" ? .fileRemove : .fileGet,
                                            key: "", value: String(decoding: data, as: UTF8.self))
            let json = String(decoding: try JSONEncoder().encode(call), as: UTF8.self)
            let reply = try await storage.reply(to: json, tabId: tab)
            return try JSONDecoder().decode(GuestLocalStorageReply.self, from: Data(try #require(reply).utf8))
        }
        #expect(try await send("retain", broker).error == nil)
        broker.close(tabId: tab)
        let reopened = RendererFileImport()
        #expect(try await send("restore", reopened, origin: "two").error != nil)
        #expect(try await send("restore", reopened, allowed: false).error != nil)
        #expect(try await send("restore", reopened).value?.contains(id.uuidString) == true)
        let file = try reopened.file(id, tabId: tab, reloadKey: 1)
        #expect(try file.read(offset: 0, count: 5) == Data("hello".utf8))
        #expect(try await send("forget", reopened).error == nil)
        #expect(try await send("restore", reopened).error != nil)
    }

    private func request(
        _ broker: RendererFileImport, tabId: UUID, reloadKey: Int, reference: Bool? = nil,
        source: GuestFileImportCall.Source = .photos, authorizedWindow: @escaping () -> NSWindow?
    ) async throws -> GuestFileImportReply {
        let call = GuestFileImportCall(reloadKey: reloadKey, source: source, accept: [], multiple: true, reference: reference)
        let json = String(decoding: try JSONEncoder().encode(call), as: UTF8.self)
        let response = try await broker.reply(to: json, tabId: tabId) { _ in authorizedWindow() }
        let encoded = try #require(response)
        return try JSONDecoder().decode(GuestFileImportReply.self, from: Data(encoded.utf8))
    }

    private func access(_ broker: RendererFileImport, _ call: GuestFileAccessCall, tabId: UUID) async -> GuestFileAccessReply {
        await withCheckedContinuation { continuation in
            broker.startAccess(call, tabId: tabId) { reply, _ in continuation.resume(returning: reply) }
                immediate: { continuation.resume(returning: $0) }
        }
    }
}

@MainActor
private final class PickerTestWindow: NSWindow {
    override var isKeyWindow: Bool { true }
}

@MainActor
private final class ControlledPicker: FileImportPicking {
    private var continuation: CheckedContinuation<[SelectedGuestFile], Error>?
    private let result: Result<[SelectedGuestFile], Error>?
    private var started = false
    private(set) var cancelled = false

    init(result: Result<[SelectedGuestFile], Error>? = nil) {
        self.result = result
    }

    func pick(_ call: GuestFileImportCall, in window: NSWindow) async throws -> [SelectedGuestFile] {
        started = true
        if let result { return try result.get() }
        return try await withCheckedThrowingContinuation { continuation = $0 }
    }

    // Keep the continuation alive to simulate a provider that calls back after cancellation.
    func cancel() { cancelled = true }

    func finish(_ result: Result<[SelectedGuestFile], Error>) {
        let pending = continuation
        continuation = nil
        pending?.resume(with: result)
    }

    func waitUntilStarted() async throws {
        let deadline = ContinuousClock.now + .seconds(1)
        while !started && ContinuousClock.now < deadline {
            await Task.yield()
        }
        try #require(started)
    }
}
