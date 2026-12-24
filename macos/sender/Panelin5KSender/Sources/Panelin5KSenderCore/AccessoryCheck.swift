// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Accessory security on Apple Silicon laptops (System Settings > Privacy & Security > "Allow accessories to
// connect"). Until a cable is approved, macOS keeps the port to USB only: Thunderbolt (the `CIO` transport) is
// not provisioned, so Thunderbolt Bridge never comes up and the iMac is never found. Seen on a MacBook
// (2026-11-25): port `AuthorizationRequired = Yes`, `UserAuthorizationStatusDescription = "No Action"`,
// `TransportsProvisioned = (CC, USB3, USB2)`. Setting it to "Always" fixed it.
//
// The setting itself is not readable by apps, so this checks the live state of the USB-C ports (IOKit `IOPort`,
// no root needed) plus Thunderbolt Bridge. It can only tell "blocked" while the cable is connected.
// "Allowed" needs only proof that macOS lets Thunderbolt through on a connected port (`CIO` provisioned or active),
// not that Thunderbolt Bridge is up: after "Always" and a replug the bridge stays down until the iMac answers, and
// the check must not wait for that (2026-12-24, MacBook: the step stayed on "waiting" with the setting on "Always").
import Foundation
import IOKit

public enum AccessoryState: Equatable, Sendable {
    /// Thunderbolt Bridge is active: accessories are allowed (or not restricted on this Mac).
    case allowed
    /// A connected USB-C port waits for approval and has no Thunderbolt: the setting blocks the iMac.
    case blocked(port: String)
    /// No cable connected (or no Thunderbolt link yet): cannot tell.
    case unknown
}

public enum AccessoryCheck {
    public struct Port: Equatable {
        public var name: String
        public var connected: Bool
        public var authorizationRequired: Bool
        public var supported: [String]
        public var provisioned: [String]
        public var active: [String]
        /// macOS's own words for the approval ("No Action", "Not Required", …); only logged.
        public var authorization: String
        public init(name: String, connected: Bool, authorizationRequired: Bool, supported: [String], provisioned: [String],
                    active: [String] = [], authorization: String = "") {
            self.name = name; self.connected = connected; self.authorizationRequired = authorizationRequired
            self.supported = supported; self.provisioned = provisioned; self.active = active; self.authorization = authorization
        }
        /// Thunderbolt runs on this port, or macOS has opened it for Thunderbolt.
        var thunderboltAllowed: Bool { connected && (provisioned.contains("CIO") || active.contains("CIO")) }
        /// A cable is in, the port could do Thunderbolt, and macOS holds it back waiting for approval. A device macOS
        /// reports as "Authorized" is approved: if it runs no Thunderbolt, it is no Thunderbolt device (a USB-C monitor
        /// or hub), and the setting is not what stops it. Seen 2026-12-24 on a MacBook Air: a USB-C monitor
        /// ("Authorized", USB2 + DisplayPort) made the step say "blocked" whatever the setting was.
        /// The same monitor said "No Action" after a replug, so its DisplayPort mode counts as well: a port that drives a
        /// display has a monitor (or a dock's display) on it, not an iMac waiting for Thunderbolt.
        var waitingForApproval: Bool {
            connected && authorizationRequired && authorization != "Authorized" && supported.contains("CIO")
                && !thunderboltAllowed && !provisioned.contains("DisplayPort")
        }
        /// One line for the log.
        public var summary: String {
            "\(name) connected=\(connected) auth=\(authorizationRequired) (\(authorization)) provisioned=\(provisioned.joined(separator: ",")) active=\(active.joined(separator: ","))"
        }
    }

    public static func classify(ports: [Port], bridgeActive: Bool) -> AccessoryState {
        if bridgeActive { return .allowed }
        if let p = ports.first(where: \.waitingForApproval) { return .blocked(port: p.name) }
        if ports.contains(where: \.thunderboltAllowed) { return .allowed }
        return .unknown
    }

    /// "Allow accessories to connect" exists only on Mac laptops. Desktops (Mac mini, iMac, Studio, Pro) have a battery
    /// service without a battery (`BatteryInstalled = No`), so a laptop is a Mac with an installed battery.
    public static let appliesToThisMac: Bool = hasBattery()

    static func hasBattery() -> Bool {
        let s = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching("AppleSmartBattery"))
        guard s != 0 else { return false }
        defer { IOObjectRelease(s) }
        return (IORegistryEntryCreateCFProperty(s, "BatteryInstalled" as CFString, kCFAllocatorDefault, 0)?
            .takeRetainedValue() as? Bool) ?? false
    }

    /// Live state. Cheap (IOKit lookup plus one `ifconfig`); fine to call once a second.
    /// On a Mac without the setting (not a laptop) there is nothing to block: always `.allowed`.
    public static func current(bridge: String = "bridge0") -> AccessoryState {
        guard appliesToThisMac else { return .allowed }
        return classify(ports: ports(), bridgeActive: bridgeActive(bridge))
    }

    /// All `IOPort` services (USB-C, MagSafe, HDMI, SD; the class names differ per Mac, the base class does not).
    public static func ports() -> [Port] {
        var it: io_iterator_t = 0
        guard IOServiceGetMatchingServices(kIOMainPortDefault, IOServiceMatching("IOPort"), &it) == KERN_SUCCESS else { return [] }
        defer { IOObjectRelease(it) }
        var out: [Port] = []
        var s = IOIteratorNext(it)
        while s != 0 {
            var props: Unmanaged<CFMutableDictionary>?
            if IORegistryEntryCreateCFProperties(s, &props, kCFAllocatorDefault, 0) == KERN_SUCCESS,
               let d = props?.takeRetainedValue() as? [String: Any] {
                out.append(Port(name: d["PortDescription"] as? String ?? "port",
                                connected: d["ConnectionActive"] as? Bool ?? false,
                                authorizationRequired: d["AuthorizationRequired"] as? Bool ?? false,
                                supported: d["TransportsSupported"] as? [String] ?? [],
                                provisioned: d["TransportsProvisioned"] as? [String] ?? [],
                                active: d["TransportsActive"] as? [String] ?? [],
                                authorization: d["UserAuthorizationStatusDescription"] as? String ?? ""))
            }
            IOObjectRelease(s)
            s = IOIteratorNext(it)
        }
        return out
    }

    static func bridgeActive(_ bridge: String) -> Bool {
        let p = Process(), pipe = Pipe()
        p.executableURL = URL(fileURLWithPath: "/sbin/ifconfig")
        p.arguments = [bridge]
        p.standardOutput = pipe
        p.standardError = FileHandle.nullDevice
        do { try p.run() } catch { return false }
        let out = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        p.waitUntilExit()
        return out.contains("status: active")
    }

    /// System Settings > Privacy & Security (where "Allow accessories to connect" lives).
    public static let settingsURL = URL(string: "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension")!
}
