// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Complete removal (Settings → "Remove Panelin5K…"): finds everything this and earlier versions of Panelin5K left on
// this Mac, by the names only Panelin5K uses, and says what it is. `Leftovers.scan` only looks (pure, tested with a
// fake home folder); the app removes (RemovalRunner) and then scans again, so what it reports as gone is gone.
//
// It never touches the user's files (the drop folder goes only when it is empty), the Thunderbolt Bridge network
// service (part of macOS), or whatever a build's add-on keeps (`SetupAddOn.keptOnRemoval`).
import Foundation
import Security

public enum Leftover: Hashable, Sendable {
    /// An app bundle (only one whose bundle id is Panelin5K's).
    case app(String)
    /// A file or folder Panelin5K made (logs, caches, settings folder with the pairings).
    case path(String)
    /// The drop folder, removed only while nothing is in it.
    case emptyFolder(String)
    /// Pairing keys in the Keychain (one service, any number of items).
    case keychain(String)
    /// A preferences domain (role, settings, receiver ID).
    case preferences(String)
    case loginItem
    /// Screen Recording, Accessibility and the other privacy entries; macOS gives no list, so this is always offered.
    case privacy
    /// Something a build's add-on adds (its own description).
    case addOn(String)

    public func describe(home: String) -> String {
        func short(_ p: String) -> String { p.hasPrefix(home + "/") ? "~" + p.dropFirst(home.count) : p }
        switch self {
        case .app(let p): return "App: \(short(p))"
        case .path(let p): return short(p)
        case .emptyFolder(let p): return "\(short(p)) (empty)"
        case .keychain(let s): return "Pairing keys in the Keychain (\(s))"
        case .preferences(let d): return "Settings (\(d))"
        case .loginItem: return "Start at login"
        case .privacy: return "Privacy permissions (Screen Recording, Accessibility, …)"
        case .addOn(let d): return d
        }
    }

    /// Kept by "Keep settings and pairings".
    public var isSetting: Bool {
        switch self {
        case .keychain, .preferences: return true
        case .path(let p): return Leftovers.settingFolders.contains { p.hasSuffix("/Application Support/" + $0) }
        default: return false
        }
    }
}

public enum Leftovers {
    /// Bundle ids of this app and its earlier names; the preferences domains, caches and privacy entries go by these.
    public static let bundleIDs = ["app.panelin5k.sender", "app.panelin5k.receiver", "app.panellink.sender", "app.omarclink.sender"]
    /// App names of this and earlier versions; a build's add-on may name more (`SetupAddOn.appNames`).
    public static let appNames = ["Panelin5K.app", "Panelin5K-free.app", "Panelin5K Receiver.app", "PanelLink.app", "oMarcLink.app"]
    /// Folders under Application Support: sender ID and file-stored keys (sender), paired senders (receiver).
    public static let settingFolders = ["Panelin5K", "Panelin5K Receiver", "PanelLink", "oMarcLink"]
    public static let logFolders = ["Panelin5K", "Panelin5K Receiver"]
    public static let keychainServices = ["app.panelin5k.psk", "app.panellink.psk", "app.omarclink.psk"]

    /// What the system around the scan looks like; the real one reads this Mac, tests pass fakes.
    public struct World: Sendable {
        public var home: String
        public var exists: @Sendable (String) -> Bool
        public var isEmptyFolder: @Sendable (String) -> Bool
        public var bundleID: @Sendable (String) -> String?
        public var keychainHas: @Sendable (String) -> Bool
        public var loginItemOn: Bool
        public var dropFolder: String
        public var runningApp: String
        public init(home: String, exists: @escaping @Sendable (String) -> Bool, isEmptyFolder: @escaping @Sendable (String) -> Bool,
                    bundleID: @escaping @Sendable (String) -> String?, keychainHas: @escaping @Sendable (String) -> Bool,
                    loginItemOn: Bool, dropFolder: String, runningApp: String) {
            self.home = home; self.exists = exists; self.isEmptyFolder = isEmptyFolder; self.bundleID = bundleID
            self.keychainHas = keychainHas; self.loginItemOn = loginItemOn; self.dropFolder = dropFolder; self.runningApp = runningApp
        }
    }

    public static func isOurs(bundleID: String?) -> Bool {
        guard let id = bundleID else { return false }
        return ["app.panelin5k.", "app.panellink.", "app.omarclink."].contains { id.hasPrefix($0) }
    }

    /// Everything there is to remove. `keepSettings` leaves the preferences, the pairing keys and the settings folders.
    /// `extraApps`: more app names of a build (add-on).
    public static func scan(_ w: World, keepSettings: Bool, extraApps: [String] = []) -> [Leftover] {
        let lib = w.home + "/Library"
        var out: [Leftover] = []
        var apps = ["/Applications", w.home + "/Applications"].flatMap { d in (appNames + extraApps).map { d + "/" + $0 } }
        if !apps.contains(w.runningApp) { apps.append(w.runningApp) }
        for a in apps where w.exists(a) && isOurs(bundleID: w.bundleID(a)) { out.append(.app(a)) }
        if w.loginItemOn { out.append(.loginItem) }
        out.append(.privacy)
        var paths: [String] = []
        for id in bundleIDs {
            paths += ["\(lib)/Caches/\(id)", "\(lib)/HTTPStorages/\(id)", "\(lib)/HTTPStorages/\(id).binarycookies",
                      "\(lib)/Saved Application State/\(id).savedState", "\(lib)/WebKit/\(id)"]
        }
        paths += logFolders.map { "\(lib)/Logs/\($0)" }
        paths += settingFolders.map { "\(lib)/Application Support/\($0)" }
        out += paths.filter(w.exists).map { .path($0) }
        out += bundleIDs.filter { w.exists("\(lib)/Preferences/\($0).plist") }.map { .preferences($0) }
        out += keychainServices.filter(w.keychainHas).map { .keychain($0) }
        if w.exists(w.dropFolder), w.isEmptyFolder(w.dropFolder) { out.append(.emptyFolder(w.dropFolder)) }
        return keepSettings ? out.filter { !$0.isSetting } : out
    }

    /// The commands that need root, run in one password prompt: the privacy entries kept in the system's own
    /// database (Screen Recording, Accessibility), apps the user cannot move to the Trash, and the add-on's own.
    public static func adminCommands(apps: [String], addOn: [[String]]) -> [[String]] {
        addOn + bundleIDs.map { ["/usr/bin/tccutil", "reset", "All", $0] } + apps.map { ["/bin/rm", "-rf", $0] }
    }

    /// A shell line that runs after the app has quit (pid gone) and removes what the quitting app may write again
    /// (its log and its preferences), so nothing is left behind. Quoted with AdminScript.quote.
    /// The preferences file goes too: the preferences daemon wrote an empty one back after `defaults delete`
    /// (MacBook Air 2026-12-24), so it is deleted after a moment.
    public static func afterQuitSweep(pid: Int32, paths: [String], domains: [String], home: String = NSHomeDirectory()) -> String {
        let rm = paths.isEmpty ? ":" : "/bin/rm -rf " + paths.map(AdminScript.quote).joined(separator: " ")
        let defs = domains.map { "/usr/bin/defaults delete \(AdminScript.quote($0)) >/dev/null 2>&1" }.joined(separator: "; ")
        let plists = domains.map { AdminScript.quote("\(home)/Library/Preferences/\($0).plist") }.joined(separator: " ")
        let prefs = domains.isEmpty ? ":" : "\(defs); sleep 2; /bin/rm -f \(plists)"
        return "i=0; while kill -0 \(pid) 2>/dev/null && [ $i -lt 100 ]; do sleep 0.2; i=$((i+1)); done; \(rm); \(prefs)"
    }
}

extension Leftovers.World {
    /// This Mac, as the user running the app sees it.
    public static func live(loginItemOn: Bool, dropFolder: String, runningApp: String = Bundle.main.bundlePath) -> Self {
        Self(home: NSHomeDirectory(),
             exists: { FileManager.default.fileExists(atPath: $0) },
             isEmptyFolder: { p in
                 // .DS_Store alone counts as empty: the Finder makes one as soon as the folder was opened
                 guard let items = try? FileManager.default.contentsOfDirectory(atPath: p) else { return false }
                 return items.allSatisfy { $0 == ".DS_Store" }
             },
             bundleID: { Bundle(path: $0)?.bundleIdentifier },
             keychainHas: { Keychain.has(service: $0) },
             loginItemOn: loginItemOn, dropFolder: dropFolder, runningApp: runningApp)
    }
}

/// The pairing keys: data-protection Keychain items of one service (PeerStore). Never the legacy Keychain: its ACL
/// dialogs block the app (macos/CLAUDE.md). Only this app's own items: it cannot see or touch other apps'.
public enum Keychain {
    private static func query(_ service: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service, kSecUseDataProtectionKeychain: true]
    }
    public static func has(service: String) -> Bool {
        var q = query(service)
        q[kSecMatchLimit] = kSecMatchLimitOne
        return SecItemCopyMatching(q as CFDictionary, nil) == errSecSuccess
    }
    /// Removes every item of `service`. True when none is left.
    @discardableResult
    public static func remove(service: String) -> Bool {
        _ = SecItemDelete(query(service) as CFDictionary)
        return !has(service: service)
    }
}
