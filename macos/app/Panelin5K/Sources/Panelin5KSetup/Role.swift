// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The app's role: this Mac sends its picture to an iMac (Sender) or shows another computer's picture
// (Receiver). Stored in UserDefaults; switching it restarts the app.
import Foundation

public enum Role: String, CaseIterable, Sendable {
    case sender, receiver

    /// The sender is built and tested on macOS 14 and later; the receiver runs on 13 (iMac18,3 tops out at Ventura).
    public static let senderMinimumMajor = 14

    public func isSupported(osMajor: Int) -> Bool { self == .receiver || osMajor >= Self.senderMinimumMajor }

    public var title: String { self == .sender ? "Use an iMac as a display" : "Be the display" }
    public var summary: String {
        switch self {
        case .sender: return "This Mac sends its picture to an iMac running Panelin5K over a Thunderbolt cable. Choose this on your laptop or desktop Mac."
        case .receiver: return "This Mac (usually an iMac) shows the picture of another computer connected by a Thunderbolt cable."
        }
    }
    public var unsupportedReason: String? {
        self == .sender ? "Needs macOS \(Self.senderMinimumMajor) or later. On this Mac, Panelin5K can be the display." : nil
    }
}

public struct RoleStore {
    public static let roleKey = "role"
    public static let setupDoneKey = "setupDone"
    public static let everConnectedKey = "everConnected"
    let defaults: UserDefaults
    public init(defaults: UserDefaults = .standard) { self.defaults = defaults }

    public var role: Role? {
        get { defaults.string(forKey: Self.roleKey).flatMap(Role.init(rawValue:)) }
        nonmutating set { defaults.set(newValue?.rawValue, forKey: Self.roleKey) }
    }
    public var setupDone: Bool {
        get { defaults.bool(forKey: Self.setupDoneKey) }
        nonmutating set { defaults.set(newValue, forKey: Self.setupDoneKey) }
    }
    /// Set the first time a picture flowed in this role (the "pairing" step is then done).
    public var everConnected: Bool {
        get { defaults.bool(forKey: Self.everConnectedKey) }
        nonmutating set { defaults.set(newValue, forKey: Self.everConnectedKey) }
    }

    /// The role for an existing install that predates the role choice: the old sender app (bundle id
    /// app.panelin5k.sender, the one this app keeps) finished its own setup guide.
    public func migratedRole() -> Role? {
        if role != nil { return role }
        return defaults.bool(forKey: "onboardingDone") ? .sender : nil
    }

    /// Settings of the old "Panelin5K Receiver.app" (bundle id app.panelin5k.receiver), copied once when this Mac
    /// becomes a receiver, so the receiver ID (pairings on the senders), name and screen choice stay.
    public static let receiverLegacyKeys = ["receiverID", "name", "screen", "overlay", "coverScreen", "interface"]
    public func importLegacyReceiverSettings(from old: UserDefaults?) {
        guard let old, defaults.object(forKey: "legacyReceiverImported") == nil else { return }
        for k in Self.receiverLegacyKeys where defaults.object(forKey: k) == nil {
            if let v = old.object(forKey: k) { defaults.set(v, forKey: k) }
        }
        defaults.set(true, forKey: "legacyReceiverImported")
    }
}
