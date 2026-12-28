import ActriumIPC
import Foundation
import Testing
import WebKit
@testable import Actrium

struct TextFileEditTests {
    private func withFile(_ data: Data, ext: String = "md", _ test: (URL, RendererLocalFile) throws -> Void) throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).\(ext)")
        try data.write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        try test(url, RendererLocalFile(url: url))
    }

    @Test(arguments: ["TXT", "CSV", "tsv", "xml", "Yaml", "yml", "log", "jsonl", "toml", "ini"])
    func plainTextFilesCanBeEditedAndReopened(_ ext: String) throws {
        try withFile(Data("original".utf8), ext: ext) { url, file in
            let edit = try TextFileEdit(file)
            #expect(edit.text == "original")
            let saved = try edit.save("updated\n")
            #expect(try TextFileEdit(saved).text == "updated\n")
            #expect(try Data(contentsOf: url) == Data("updated\n".utf8))
        }
    }

    @MainActor
    @Test func bundledEditorRetainsTextAcrossFailedSaveAndRetry() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(UUID()).json")
        let source = #"{"large":9007199254740993,"html":"</script>"}"#
        try Data(source.utf8).write(to: url)
        defer { try? FileManager.default.removeItem(at: url) }
        let editor = try GuestTextEditor(document: TextFileEdit(RendererLocalFile(url: url)))
        defer { editor.finish() }
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 640, height: 400),
                              styleMask: .borderless, backing: .buffered, defer: false)
        window.contentView = editor.view
        try await editor.load()
        let snapshot = try await editor.snapshot()
        #expect(snapshot == source)
        let lease = try RendererFileIO().reserve(tabId: UUID())
        await #expect(throws: TextFileEdit.Failure.tooLarge) {
            try await editor.write(String(repeating: "x", count: 65537), lease: lease)
        }
        try await editor.resume()
        _ = try await editor.view.evaluateJavaScript("""
            document.querySelector('.cm-content').focus();
            document.execCommand('insertText', false, '  ')
            """)
        let retry = try await editor.snapshot()
        #expect(retry == "  " + source)
        _ = try await editor.write(retry, lease: lease)
        #expect(try Data(contentsOf: url) == Data(("  " + source).utf8))
    }

    @Test func savesOriginalTwicePreservingFormatAndReference() throws {
        try withFile(Data("\u{FEFF}one\r\ntwo".utf8)) { url, file in
            let edit = try TextFileEdit(file)
            #expect(edit.text == "one\ntwo")
            let saved = try edit.save("one\nthree\n")
            #expect(saved.reference.fileId == file.reference.fileId)
            #expect(try Data(contentsOf: url) == Data("\u{FEFF}one\r\nthree\r\n".utf8))
            let next = try TextFileEdit(saved).save("new")
            #expect(try next.read(offset: 0, count: 64) == Data("\u{FEFF}new".utf8))
            #expect(try Data(contentsOf: url) == Data("\u{FEFF}new".utf8))
        }
    }

    @Test func neverOverwritesExternalChangesOrReplacement() throws {
        for options in [Data.WritingOptions.atomic, []] {
            try withFile(Data("old".utf8)) { url, file in
                let edit = try TextFileEdit(file)
                try Data("external".utf8).write(to: url, options: options)
                #expect(throws: (any Error).self) { try edit.save("mine") }
                #expect(try Data(contentsOf: url) == Data("external".utf8))
            }
        }
    }

    @Test func revokedSaveLeavesOriginalIntactAndAllowsRetry() throws {
        try withFile(Data("original".utf8)) { url, file in
            let edit = try TextFileEdit(file)
            let attempt = Progress(totalUnitCount: 1)
            attempt.cancel()
            #expect(throws: CancellationError.self) { try edit.save("cancelled", attempt: attempt) }
            #expect(try Data(contentsOf: url) == Data("original".utf8))
            _ = try edit.save("saved")
            #expect(try Data(contentsOf: url) == Data("saved".utf8))
        }
    }

    @Test func invalidOrOversizeTextCannotDamageOriginal() throws {
        for data in [Data([0xff]), Data([0]), Data("a\r\nb\nc".utf8), Data(repeating: 65, count: 65537)] {
            try withFile(data) { _, file in
                #expect(throws: (any Error).self) { try TextFileEdit(file) }
            }
        }
        try withFile(Data()) { url, file in
            let edit = try TextFileEdit(file)
            #expect(throws: (any Error).self) { try edit.save(String(repeating: "é", count: 32769)) }
            #expect(try Data(contentsOf: url).isEmpty)
            let saved = try edit.save(String(repeating: "é", count: 32768))
            #expect(saved.reference.size == 65536)
        }
    }
}
