import Foundation
#if canImport(QuickLookUI)
import QuickLookUI
#else
import Quartz
#endif
import UniformTypeIdentifiers

final class PreviewProvider: QLPreviewProvider, QLPreviewingController {
    func providePreview(for request: QLFilePreviewRequest,
                        completionHandler handler: @escaping @Sendable (QLPreviewReply?, Error?) -> Void) {
        let source = request.fileURL
        let command = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/babydeer-list")
        DispatchQueue.global(qos: .userInitiated).async {
            let scoped = source.startAccessingSecurityScopedResource()
            defer { if scoped { source.stopAccessingSecurityScopedResource() } }
            do {
                let text = try Listing.preview(of: source, with: command)
                let reply = QLPreviewReply(dataOfContentType: .plainText,
                                           contentSize: CGSize(width: 660, height: 480)) { _ in text }
                handler(reply, nil)
            } catch {
                handler(nil, error)
            }
        }
    }
}
