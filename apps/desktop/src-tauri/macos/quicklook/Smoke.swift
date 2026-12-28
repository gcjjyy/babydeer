// Run when bundling on a Mac. Exercise the same JSON reader and process as the extension.
import Foundation

@main
enum Smoke {
    static func main() throws {
        let archive = URL(fileURLWithPath: CommandLine.arguments[1])
        let command = URL(fileURLWithPath: CommandLine.arguments[2])
        let bytes = try Listing.preview(of: archive, with: command)
        let text = String(decoding: bytes, as: UTF8.self)
        precondition(text.contains("Baby Deer    ZIP") && text.contains("아기사슴 & example.txt"))
        let malicious = #"{"ok":true,"data":{"format":"zip","total":3,"entries":[{"type":"file","path":"x\n\u202Epdf"}]}}"#
        let safe = try Listing.render(Data(malicious.utf8))
        let shown = String(decoding: safe, as: UTF8.self)
        precondition(shown.contains("1 / 3") && !shown.contains("x\n") && !shown.contains("\u{202E}"))
        precondition((try? Listing.render(Data())) == nil)
    }
}
