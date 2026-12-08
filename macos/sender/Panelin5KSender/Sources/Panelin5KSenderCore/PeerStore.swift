// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Sender identity and pairing keys (PROTOCOL.md §4.3).
// PSKs go to the data-protection Keychain (no ACL dialogs; needs a signed app with a
// keychain-access-groups entitlement). Unsigned/ad-hoc builds (CLI, development) fall back to a
// mode-0600 file in ~/Library/Application Support/Panelin5K. Never uses the legacy file-based
// Keychain: its per-binary ACLs pop up blocking dialogs after every rebuild.
import Foundation
import Security

public enum PeerStore {
    static let service = "app.panelin5k.psk"
    static let legacyServices = ["app.omarclink.psk", "app.panellink.psk"]          // pre-rename
    static var dir: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let d = base.appendingPathComponent("Panelin5K")
        // move the pre-rename directory (sender id + file-stored PSKs) once.
        if !FileManager.default.fileExists(atPath: d.path),
           let legacy = ["oMarcLink", "PanelLink"].map({ base.appendingPathComponent($0) }).first(where: { FileManager.default.fileExists(atPath: $0.path) }) {
            try? FileManager.default.moveItem(at: legacy, to: d)
        }
        try? FileManager.default.createDirectory(at: d, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        return d
    }

    /// Stable sender UUID.
    public static func senderID() -> UUID {
        let f = dir.appendingPathComponent("sender-id")
        if let s = try? String(contentsOf: f, encoding: .utf8), let u = UUID(uuidString: s.trimmingCharacters(in: .whitespacesAndNewlines)) { return u }
        let u = UUID()
        try? u.uuidString.lowercased().write(to: f, atomically: true, encoding: .utf8)
        return u
    }

    static func baseQuery(_ receiverID: String) -> [CFString: Any] {
        [kSecClass: kSecClassGenericPassword, kSecAttrService: service, kSecAttrAccount: receiverID,
         kSecUseDataProtectionKeychain: true]
    }

    public static func psk(for receiverID: String) -> Data? {
        var q = baseQuery(receiverID)
        q[kSecReturnData] = true
        q[kSecMatchLimit] = kSecMatchLimitOne
        var out: CFTypeRef?
        if SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess, let d = out as? Data { return d }
        for legacy in legacyServices {                          // pre-rename keychain items
            var lq = q; lq[kSecAttrService] = legacy
            if SecItemCopyMatching(lq as CFDictionary, &out) == errSecSuccess, let d = out as? Data { store(psk: d, for: receiverID); return d }
        }
        return fileStore()[receiverID].flatMap { Data(base64Encoded: $0) }
    }

    public static func store(psk: Data, for receiverID: String) {
        forget(receiverID)
        var add = baseQuery(receiverID)
        add[kSecValueData] = psk
        add[kSecAttrAccessible] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        add[kSecAttrLabel] = "Panelin5K receiver \(receiverID)"
        if SecItemAdd(add as CFDictionary, nil) != errSecSuccess {   // e.g. errSecMissingEntitlement in unsigned builds
            var m = fileStore(); m[receiverID] = psk.base64EncodedString(); writeFileStore(m)
        }
    }

    public static func forget(_ receiverID: String) {
        SecItemDelete(baseQuery(receiverID) as CFDictionary)
        var m = fileStore(); if m.removeValue(forKey: receiverID) != nil { writeFileStore(m) }
    }

    static var fileURL: URL { dir.appendingPathComponent("peers.json") }
    static func fileStore() -> [String: String] {
        guard let d = try? Data(contentsOf: fileURL) else { return [:] }
        return (try? JSONDecoder().decode([String: String].self, from: d)) ?? [:]
    }
    static func writeFileStore(_ m: [String: String]) {
        guard let d = try? JSONEncoder().encode(m) else { return }
        FileManager.default.createFile(atPath: fileURL.path, contents: d, attributes: [.posixPermissions: 0o600])
    }
}
