// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Finding the Thunderbolt Bridge. NWPathMonitor does not list bridge0 while another interface (Wi-Fi)
// carries the default route: seen 2026-12-02 on macOS 15.8.1 (iMac19,1) and macOS 27 (Mac mini), so a lookup in
// `availableInterfaces` never finds it. The interface is instead taken from a scoped link-local address
// (`fe80::1%bridge0`), after getifaddrs says it is up. Listeners, browsers and connections that require it work
// and stay on it (Bonjour advertises on bridge0 only).
import Foundation
import Network

public enum NetInterface {
    /// Is the interface present, up and running? (getifaddrs)
    public static func isUp(_ name: String) -> Bool {
        var list: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&list) == 0 else { return false }
        defer { freeifaddrs(list) }
        let want = UInt32(IFF_UP | IFF_RUNNING)
        var p = list
        while let c = p {
            if String(cString: c.pointee.ifa_name) == name, c.pointee.ifa_flags & want == want { return true }
            p = c.pointee.ifa_next
        }
        return false
    }

    /// The Network.framework interface for a BSD name (e.g. "bridge0"), or nil if it is absent or down.
    public static func named(_ name: String) -> NWInterface? {
        guard !name.isEmpty, isUp(name) else { return nil }
        return IPv6Address("fe80::1%\(name)")?.interface
    }
}
