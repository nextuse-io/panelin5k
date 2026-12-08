// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// macOS ties a privacy permission to the app's code signature. After an update signed differently (ad-hoc, another
// Mac's local identity, a Developer ID) the old entry stays in System Settings, can even be switched on, but never
// matches the new build. Switching it off and on does not help; only removing the entry does.
import CoreGraphics
import Foundation

public enum PrivacyPermission: String, Sendable {
    case screenRecording = "ScreenCapture"
    case accessibility = "Accessibility"

    /// Only ever this app's own entry: without a bundle id `tccutil` would reset the permission for every app.
    public static func resetArguments(_ p: PrivacyPermission, bundleID: String?) -> [String]? {
        guard let id = bundleID, !id.isEmpty else { return nil }
        return ["reset", p.rawValue, id]
    }

    /// Removes this app's entry so that macOS asks again for the running build. Call only while the permission is
    /// missing and the user asked for it. Returns false if it could not be removed.
    @discardableResult
    public func reset(bundleID: String? = Bundle.main.bundleIdentifier) -> Bool {
        guard let args = Self.resetArguments(self, bundleID: bundleID) else { return false }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/tccutil")
        p.arguments = args
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        do { try p.run() } catch { return false }
        p.waitUntilExit()
        SenderLog.write("permission \(rawValue): removed the old entry (exit \(p.terminationStatus))")
        return p.terminationStatus == 0
    }

    public static var screenRecordingAllowed: Bool { CGPreflightScreenCaptureAccess() }
}
