// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// File exchange settings: the on/off switch and the drop folder, remembered in UserDefaults.
import AppKit
import Foundation

public enum FilesSettings {
    static let enabledKey = "filesEnabled", folderKey = "filesFolder"

    /// "File exchange" switch, default on (the peer is trusted by pairing; arrivals are always announced).
    public static var enabled: Bool {
        get { UserDefaults.standard.object(forKey: enabledKey) as? Bool ?? true }
        set { UserDefaults.standard.set(newValue, forKey: enabledKey) }
    }

    /// `~/Desktop/Panelin5K Drop`: the most findable place (docs/file-exchange.md). The first transfer shows
    /// macOS's one-time "access Desktop folder" prompt.
    public static var defaultFolder: URL {
        FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Desktop").appendingPathComponent("Panelin5K Drop")
    }

    /// Set by `panelin5k-send --files-root`: used instead of the remembered folder, never saved.
    nonisolated(unsafe) public static var folderOverride: URL?

    /// Development: do not open the inbound listener (`panelin5k-send --no-files-listen`), so a sender and a receiver
    /// on one Mac (loopback tests) do not fight over the files port. Files can then only be sent.
    nonisolated(unsafe) public static var listenDisabled = false

    public static var folder: URL {
        get {
            if let o = folderOverride { return o }
            if let p = UserDefaults.standard.string(forKey: folderKey), !p.isEmpty { return URL(fileURLWithPath: p) }
            return defaultFolder
        }
        set { UserDefaults.standard.set(newValue == defaultFolder ? nil : newValue.path, forKey: folderKey) }
    }

    public static var isDefaultFolder: Bool { folder == defaultFolder }

    /// Creates the folder if needed (the first time under Desktop, macOS asks once for access: better during setup
    /// than in the middle of the first transfer). True when it exists afterwards.
    @discardableResult
    public static func ensureFolder() -> Bool {
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: folder.path, isDirectory: &isDir) && isDir.boolValue
    }

    /// The drop folder exists already (cheap; does not create it, so it never triggers the Desktop prompt).
    public static var folderExists: Bool {
        var isDir: ObjCBool = false
        return FileManager.default.fileExists(atPath: folder.path, isDirectory: &isDir) && isDir.boolValue
    }

    /// Creates the folder if needed and shows it in the Finder.
    public static func showFolder() {
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        NSWorkspace.shared.open(folder)
    }

    /// A folder picker (Finder sheet) for the Settings window.
    @MainActor public static func chooseFolder() {
        let p = NSOpenPanel()
        p.canChooseDirectories = true; p.canChooseFiles = false; p.canCreateDirectories = true
        p.prompt = "Use as drop folder"; p.directoryURL = folder.deletingLastPathComponent()
        if p.runModal() == .OK, let u = p.url { folder = u }
    }
}
