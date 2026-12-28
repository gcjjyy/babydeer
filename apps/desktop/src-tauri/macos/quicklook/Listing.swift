// The only operation a Quick Look request can start is a non-interactive, bounded listing.
import Foundation

struct Listing: Decodable {
    private struct Response: Decodable {
        let ok: Bool
        let data: Listing?
    }

    private struct Entry: Decodable {
        let path: String
        let type: String
        let size: Int64?
        let encrypted: Bool?
    }

    private let format: String
    private let entries: [Entry]
    private let total: UInt64

    static func preview(of url: URL, with command: URL) throws -> Data {
        let properties = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey])
        guard url.isFileURL, properties.isRegularFile == true, properties.isSymbolicLink != true else {
            throw CocoaError(.fileReadUnsupportedScheme)
        }
        // Only pass an open file, never a user-controlled argument or a directory grant.
        let file = try FileHandle(forReadingFrom: url)
        defer { try? file.close() }
        guard try file.seekToEnd() <= 128 * 1024 * 1024 else { throw CocoaError(.fileReadTooLarge) }
        try file.seek(toOffset: 0)

        let pipe = Pipe()
        let child = Process()
        child.executableURL = command
        child.arguments = ["list", "--json", "--no-input", "--threads", "1",
                           "--on-encrypted", "fail", "--limit", "200", "-"]
        child.standardInput = file
        child.standardOutput = pipe
        child.standardError = FileHandle.nullDevice
        try child.run()
        let timeout = DispatchWorkItem { if child.isRunning { child.terminate() } }
        DispatchQueue.global().asyncAfter(deadline: .now() + 8, execute: timeout)
        defer {
            timeout.cancel()
            if child.isRunning { child.terminate() }
            try? pipe.fileHandleForReading.close()
        }
        var bytes = Data()
        while let chunk = try pipe.fileHandleForReading.read(upToCount: 65536), !chunk.isEmpty {
            guard bytes.count + chunk.count <= 2 * 1024 * 1024 else { throw CocoaError(.fileReadTooLarge) }
            bytes.append(chunk)
        }
        child.waitUntilExit()
        guard child.terminationStatus == 0 else { throw CocoaError(.fileReadCorruptFile) }
        return try render(bytes)
    }

    static func render(_ bytes: Data) throws -> Data {
        let response = try JSONDecoder().decode(Response.self, from: bytes)
        guard response.ok, let result = response.data, result.entries.count <= 200 else {
            throw CocoaError(.fileReadCorruptFile)
        }
        let title = "Baby Deer    \(result.format.uppercased())    \(result.entries.count) / \(result.total)"
        let rows = result.entries.map { entry in
            let path = entry.path.unicodeScalars.prefix(512).map { scalar in
                CharacterSet.controlCharacters.contains(scalar) || CharacterSet.newlines.contains(scalar)
                    ? "�" : String(scalar)
            }.joined()
            let lock = entry.encrypted == true ? "🔒 " : ""
            let size = entry.size.map { ByteCountFormatter.string(fromByteCount: $0, countStyle: .file) }
            let suffix = entry.type == "folder" ? "/" : (size.map { "    " + $0 } ?? "")
            return lock + path + suffix
        }
        return Data((title + "\n\n" + rows.joined(separator: "\n")).utf8)
    }
}
