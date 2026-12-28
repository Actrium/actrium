import Foundation
import OSLog
import SwiftUI
import UniformTypeIdentifiers

nonisolated final class DiagnosticLog: Sendable {
    static let shared = DiagnosticLog(directory: URL.applicationSupportDirectory
        .appending(path: "Actrium/Diagnostics", directoryHint: .isDirectory))
    private let queue = DispatchQueue(label: "io.actrium.diagnostics", qos: .utility)
    private let directory: URL
    private let limit: Int
    private var file: URL { directory.appendingPathComponent("errors.jsonl") }

    init(directory: URL, limit: Int = 10 * 1024 * 1024) {
        self.directory = directory
        self.limit = limit
    }

    private struct Incident: Decodable {
        let errorId: String
        let source: String
        let code: String
        let message: String
        let tabUrl: String
    }

    func receive(_ json: String) {
        guard json.utf8.count <= 16_384,
              let report = try? JSONDecoder().decode(Incident.self, from: Data(json.utf8)),
              report.errorId.range(of: #"^(TAB|SVC)_00[12]_[A-F0-9]{8}$"#, options: .regularExpression) != nil,
              ["keel-host", "renderer"].contains(report.source),
              report.code.range(of: #"^[a-zA-Z0-9_.-]{1,80}$"#, options: .regularExpression) != nil else {
            Logger().error("Rejected malformed renderer error report")
            return
        }
        record(code: report.code, message: report.message, address: report.tabUrl,
               id: report.errorId, source: report.source)
    }

    @discardableResult
    func record(code: String, message: String, address: String, date: Date = Date(),
                id: String? = nil, source: String = "native") -> String {
        let prefix = code == "GUEST_ROOT_CRASHED" ? "TAB_002_" : "TAB_001_"
        let errorId = id ?? prefix + UUID().uuidString.prefix(8)
        queue.async {
            do {
                try self.append([
                    "timestamp": date.ISO8601Format(), "errorId": errorId, "source": source,
                    "appVersion": Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "unknown",
                    "platform": Self.platform, "osVersion": ProcessInfo.processInfo.operatingSystemVersionString,
                    "tabUrl": Self.address(address), "code": code, "message": Self.redact(message)
                ])
            } catch {
                Logger().error("Could not save error report \(errorId, privacy: .public): \(error)")
            }
        }
        return errorId
    }

    static func unavailable(_ id: String) -> String {
        "App temporarily unavailable. Please try again later. \(id)"
    }

    #if os(macOS)
    private static let platform = "macOS"
    #else
    private static let platform = "iOS"
    #endif

    static func address(_ value: String) -> String {
        guard let url = URL(string: value) else { return "" }
        if url.scheme == "about", value.range(of: #"^about:[a-zA-Z-]{1,48}$"#, options: .regularExpression) != nil {
            return value
        }
        if url.isFileURL { return "file:///" + url.lastPathComponent }
        guard let scheme = url.scheme, ["actr", "https", "http"].contains(scheme),
              let host = url.host else { return "" }
        return scheme + "://" + host + url.path
    }

    private static func redact(_ value: String) -> String {
        String(value.prefix(2048)).replacingOccurrences(
            of: #"(?i)(?:https?|actr|file|wss?)://\S+|ri_\S+|[a-z0-9+/=_-]{48,}|(?:authorization|bearer|cookie|password|secret|token|invite|api[_-]?key|payloadBase64).*"#,
            with: "[redacted]", options: .regularExpression)
    }

    private func append(_ fields: [String: String]) throws {
        let manager = FileManager.default
        try manager.createDirectory(at: directory, withIntermediateDirectories: true)
        var line = try JSONSerialization.data(withJSONObject: fields, options: [.sortedKeys, .withoutEscapingSlashes])
        line.append(10)
        guard line.count <= limit else { throw CocoaError(.fileWriteOutOfSpace) }
        if !manager.fileExists(atPath: file.path) {
            try line.write(to: file, options: .atomic)
            return
        }
        let attributes = try manager.attributesOfItem(atPath: file.path)
        let size = (attributes[.size] as? NSNumber)?.intValue ?? 0
        let modified = attributes[.modificationDate] as? Date ?? .distantPast
        if size + line.count > limit || !Calendar.current.isDateInToday(modified) {
            let remaining = min(limit - line.count, limit * 9 / 10)
            var data = try retained(maxBytes: remaining)
            data.append(line)
            try data.write(to: file, options: .atomic)
            return
        }
        let handle = try FileHandle(forWritingTo: file)
        defer { handle.closeFile() }
        try handle.seekToEnd()
        try handle.write(contentsOf: line)
    }

    private func retained(maxBytes: Int) throws -> Data {
        let cutoff = Date().addingTimeInterval(-7 * 86400).ISO8601Format()
        let lines = try Data(contentsOf: file).split(separator: 10)
        var size = 0
        var kept: [Data] = []
        for line in lines.reversed() {
            guard size + line.count + 1 <= maxBytes else { break }
            guard let item = try JSONSerialization.jsonObject(with: line) as? [String: String],
                  let timestamp = item["timestamp"], timestamp >= cutoff else { continue }
            kept.append(line)
            size += line.count + 1
        }
        var result = Data(capacity: size)
        for line in kept.reversed() {
            result.append(line)
            result.append(10)
        }
        return result
    }

    func snapshot() throws -> Data {
        try queue.sync {
            guard FileManager.default.fileExists(atPath: file.path) else { return Data() }
            let data = try retained(maxBytes: limit)
            try data.write(to: file, options: .atomic)
            return data
        }
    }
}

private struct ErrorReport: FileDocument {
    static var contentType: UTType { UTType(filenameExtension: "jsonl") ?? .data }
    static var readableContentTypes: [UTType] { [contentType] }
    let data: Data

    init(data: Data) { self.data = data }
    init(configuration: ReadConfiguration) throws {
        guard let contents = configuration.file.regularFileContents else { throw CocoaError(.fileReadCorruptFile) }
        data = contents
    }

    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: data)
    }
}

struct ExportLogsButton: View {
    @State private var requested = false

    var body: some View {
        Button("Export Logs") { requested = true }
            .modifier(ErrorReportExporter(requested: $requested))
    }
}

struct ErrorReportExporter: ViewModifier {
    @Binding var requested: Bool
    @State private var report: ErrorReport?
    @State private var exporting = false
    @State private var failed = false

    func body(content: Content) -> some View {
        content.onChange(of: requested) { _, value in
            guard value else { return }
            requested = false
            Task {
                do {
                    let data = try await Task.detached { try DiagnosticLog.shared.snapshot() }.value
                    report = ErrorReport(data: data)
                    exporting = true
                } catch {
                    failed = true
                }
            }
        }
        .fileExporter(isPresented: $exporting, document: report, contentType: ErrorReport.contentType,
                      defaultFilename: "Actrium-errors.jsonl") { result in
            report = nil
            if case .failure = result { failed = true }
        }
        .alert("Could not export logs", isPresented: $failed) {
            Button("OK", role: .cancel) {}
        }
    }
}
