// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Thunderbolt Bridge: the network service on bridge0 that carries Panelin5K (IPv6 link-local,
// PROTOCOL.md §2). People delete or disable it to fix other problems; then nothing is ever found. The state is
// read with `networksetup` and `ifconfig` (no admin needed); repairing it needs one admin prompt.
import Foundation

public enum BridgeStatus: Equatable, Sendable {
    /// The interface is up (cable connected, other side running).
    case active
    /// Configured correctly; no link yet (no cable, or the other Mac is off).
    case inactive
    case serviceMissing
    case serviceDisabled
    /// IPv6 is off on the service: no link-local address, Panelin5K falls back to IPv4 or fails.
    case ipv6Off
    /// No Thunderbolt Bridge hardware port at all.
    case noHardware
}

public enum Bridge {
    public struct Service: Equatable, Sendable {
        public var name: String
        public var enabled: Bool
    }

    /// The hardware port name on `device` from `networksetup -listallhardwareports`.
    public static func hardwarePort(_ listAllHardwarePorts: String, device: String) -> String? {
        var port: String?
        for line in listAllHardwarePorts.split(separator: "\n").map({ $0.trimmingCharacters(in: .whitespaces) }) {
            if line.hasPrefix("Hardware Port: ") { port = String(line.dropFirst("Hardware Port: ".count)) }
            else if line == "Device: \(device)" { return port }
        }
        return nil
    }

    /// The service on `device` from `networksetup -listnetworkserviceorder`: "(4) Name" or "(*) Name" (disabled),
    /// followed by "(Hardware Port: …, Device: bridge0)".
    public static func service(_ serviceOrder: String, device: String) -> Service? {
        var last: Service?
        for line in serviceOrder.split(separator: "\n").map({ $0.trimmingCharacters(in: .whitespaces) }) {
            if line.hasPrefix("(Hardware Port:") {
                if line.hasSuffix("Device: \(device))"), let s = last { return s }
            } else if line.hasPrefix("("), let close = line.firstIndex(of: ")") {
                let tag = line[line.index(after: line.startIndex)..<close]
                let name = line[line.index(after: close)...].trimmingCharacters(in: .whitespaces)
                last = Service(name: name, enabled: tag != "*")
            }
        }
        return nil
    }

    /// `networksetup -getinfo <service>` says "IPv6: Off".
    public static func ipv6Off(_ getInfo: String) -> Bool {
        getInfo.split(separator: "\n").contains { $0.trimmingCharacters(in: .whitespaces) == "IPv6: Off" }
    }

    public static func classify(hardwarePort: String?, service: Service?, ipv6Off: Bool, linkActive: Bool) -> BridgeStatus {
        guard let service else { return hardwarePort == nil ? .noHardware : .serviceMissing }
        if !service.enabled { return .serviceDisabled }
        if ipv6Off { return .ipv6Off }
        return linkActive ? .active : .inactive
    }

    /// The `networksetup` calls that repair `status` (run as root through AdminScript).
    public static func repairCommands(_ status: BridgeStatus, hardwarePort: String?, service: Service?) -> [[String]] {
        let ns = "/usr/sbin/networksetup"
        switch status {
        case .serviceMissing:
            guard let port = hardwarePort else { return [] }
            return [[ns, "-createnetworkservice", port, port], [ns, "-setv6automatic", port]]
        case .serviceDisabled:
            guard let s = service else { return [] }
            return [[ns, "-setnetworkserviceenabled", s.name, "on"], [ns, "-setv6automatic", s.name]]
        case .ipv6Off:
            guard let s = service else { return [] }
            return [[ns, "-setv6automatic", s.name]]
        case .active, .inactive, .noHardware:
            return []
        }
    }

    /// Live state of `device` (default bridge0). Runs three small tools; call off the main thread.
    public static func probe(device: String = "bridge0") -> (status: BridgeStatus, hardwarePort: String?, service: Service?) {
        let port = hardwarePort(Tool.run("/usr/sbin/networksetup", ["-listallhardwareports"]), device: device)
        let svc = service(Tool.run("/usr/sbin/networksetup", ["-listnetworkserviceorder"]), device: device)
        let off = svc.map { ipv6Off(Tool.run("/usr/sbin/networksetup", ["-getinfo", $0.name])) } ?? false
        let active = Tool.run("/sbin/ifconfig", [device]).contains("status: active")
        return (classify(hardwarePort: port, service: svc, ipv6Off: off, linkActive: active), port, svc)
    }
}

enum Tool {
    static func run(_ path: String, _ args: [String]) -> String {
        let p = Process(), pipe = Pipe()
        p.executableURL = URL(fileURLWithPath: path)
        p.arguments = args
        p.standardOutput = pipe
        p.standardError = FileHandle.nullDevice
        do { try p.run() } catch { return "" }
        let out = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        p.waitUntilExit()
        return out
    }
}
