// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The parts of the file exchange UI that the sender menu and the macOS receiver's panel share (docs/file-exchange.md).
import SwiftUI
import UserNotifications

/// "↑ 2 files · 45%" and "↓ 1 file · 80%"; nothing while idle.
public struct FilesProgress: View {
    let status: FilesStatus?
    public init(status: FilesStatus?) { self.status = status }
    public static func line(_ arrow: String, _ t: FilesTransfer) -> String {
        "\(arrow) \(t.files) file\(t.files == 1 ? "" : "s") · \(t.percent)%"
    }
    public var body: some View {
        if let s = status, s.sending != nil || s.receiving != nil {
            VStack(alignment: .leading, spacing: 2) {
                if let t = s.sending { Label(Self.line("↑", t), systemImage: "arrow.up.doc").font(.caption) }
                if let t = s.receiving { Label(Self.line("↓", t), systemImage: "arrow.down.doc").font(.caption) }
            }
            .foregroundStyle(.secondary)
        }
    }
}

/// "iMac sent 3 files" notifications. Needs the app bundle (UserNotifications); a bare CLI build only logs.
public enum FilesNotifier {
    public static func arrived(from peer: String, urls: [URL]) {
        let n = urls.count
        let body = n == 1 ? urls[0].lastPathComponent : "\(n) files"
        FilesLog.write("files: \(peer) sent \(body)")
        guard Bundle.main.bundleIdentifier != nil else { return }
        let center = UNUserNotificationCenter.current()
        center.requestAuthorization(options: [.alert]) { granted, _ in
            guard granted else { return }
            let c = UNMutableNotificationContent()
            c.title = n == 1 ? "\(peer) sent a file" : "\(peer) sent \(n) files"
            c.body = body
            center.add(UNNotificationRequest(identifier: UUID().uuidString, content: c, trigger: nil))
        }
    }
}
