// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Bonjour discovery of receivers (`_panelin5k._tcp`, PROTOCOL.md §2).
import Foundation
import Network
import Panelin5KProtocol

public struct DiscoveredReceiver {
    public let endpoint: NWEndpoint
    public let txt: [String: String]
    public var name: String { txt["name"] ?? "\(endpoint)" }
    public var videoPort: UInt16 { txt["vp"].flatMap(UInt16.init) ?? PL.portVideo }
    public var audioPort: UInt16 { txt["ap"].flatMap(UInt16.init) ?? PL.portAudio }
    public var busy: Bool { txt["busy"] == "1" }
}

public enum Discovery {
    /// Returns the receivers currently advertised, browsing for `timeout` seconds.
    /// - Uses each browser's *latest* result set (services that went away are dropped, not accumulated).
    /// - Browses the current and the pre-rename service type, and de-duplicates by the receiver's TXT `id`
    ///   (one receiver can appear several times: both service types, several interfaces, a stale cache entry
    ///   with a conflict-renamed instance name).
    public static func browse(interface: NWInterface?, timeout: Double = 3) async -> [DiscoveredReceiver] {
        let q = DispatchQueue(label: "panelin5k.browse")
        var latest: [String: [DiscoveredReceiver]] = [:]        // per service type
        var browsers: [NWBrowser] = []
        for type in [PL.mdnsService, PL.mdnsServiceLegacy] {
            let params = NWParameters.tcp
            if let interface { params.requiredInterface = interface }
            let b = NWBrowser(for: .bonjourWithTXTRecord(type: type, domain: nil), using: params)
            b.browseResultsChangedHandler = { results, _ in
                latest[type] = results.map { r in
                    var txt: [String: String] = [:]
                    if case .bonjour(let rec) = r.metadata { txt = rec.dictionary }
                    return DiscoveredReceiver(endpoint: r.endpoint, txt: txt)
                }
            }
            b.start(queue: q)
            browsers.append(b)
        }
        try? await Task.sleep(nanoseconds: UInt64(timeout * 1e9))
        browsers.forEach { $0.cancel() }
        return q.sync { dedupe((latest[PL.mdnsService] ?? []) + (latest[PL.mdnsServiceLegacy] ?? [])) }
    }

    /// One entry per receiver id; entries from the current service type win (they come first).
    /// Entries without an id are keyed by name.
    public static func dedupe(_ all: [DiscoveredReceiver]) -> [DiscoveredReceiver] {
        var seen = Set<String>(), out: [DiscoveredReceiver] = []
        for r in all {
            let key = r.txt["id"].map { "id:" + $0.lowercased() } ?? "name:" + r.name
            if seen.insert(key).inserted { out.append(r) }
        }
        return out
    }
}

/// Long-lived discovery: the browsers keep running (a one-shot browse of a few seconds often misses a receiver
/// while the Thunderbolt bridge is still coming up), and are restarted as soon as the interface appears,
/// disappears or changes, so a receiver shows up right after the link does.
public final class DiscoveryWatcher: @unchecked Sendable {
    private let q = DispatchQueue(label: "panelin5k.discovery")
    private var monitor: NWPathMonitor?
    private var poll: DispatchSourceTimer?
    private var browsers: [NWBrowser] = []
    private var latest: [String: [DiscoveredReceiver]] = [:]
    private var name = ""
    private var current: NWInterface?
    private var started = false
    private let onChange: @Sendable ([DiscoveredReceiver]) -> Void

    /// `onChange` is called on a private queue whenever the set of receivers changes.
    public init(onChange: @escaping @Sendable ([DiscoveredReceiver]) -> Void) { self.onChange = onChange }

    /// Starts (or retargets) the watcher for interface `interfaceName` (empty = every interface).
    public func start(interfaceName: String) {
        q.async { [self] in
            name = interfaceName
            if monitor == nil {
                let m = NWPathMonitor()
                m.pathUpdateHandler = { [weak self] path in self?.pathChanged(path) }
                m.start(queue: q)
                monitor = m
                // The path monitor does not report bridge0 coming or going while Wi-Fi is up.
                let t = DispatchSource.makeTimerSource(queue: q)
                t.schedule(deadline: .now() + 1, repeating: 1)
                t.setEventHandler { [weak self] in self?.pathChanged(nil) }
                t.resume()
                poll = t
            }
            started = false
            restartBrowsers(interface: lookup(monitor?.currentPath))
        }
    }

    public func stop() {
        q.async { [self] in
            monitor?.cancel(); monitor = nil
            poll?.cancel(); poll = nil
            browsers.forEach { $0.cancel() }; browsers = []
        }
    }

    private func lookup(_ path: NWPath?) -> NWInterface? {
        name.isEmpty ? nil : NetInterface.named(name)
    }

    private func pathChanged(_ path: NWPath?) {
        let i = lookup(path)
        if started && i?.name == current?.name { return }
        restartBrowsers(interface: i)
    }

    private func restartBrowsers(interface: NWInterface?) {
        browsers.forEach { $0.cancel() }; browsers = []
        latest = [:]
        current = interface; started = true
        onChange([])
        for type in [PL.mdnsService, PL.mdnsServiceLegacy] {
            let params = NWParameters.tcp
            if let interface { params.requiredInterface = interface }
            let b = NWBrowser(for: .bonjourWithTXTRecord(type: type, domain: nil), using: params)
            b.browseResultsChangedHandler = { [weak self] results, _ in
                guard let self else { return }
                self.latest[type] = results.map { r in
                    var txt: [String: String] = [:]
                    if case .bonjour(let rec) = r.metadata { txt = rec.dictionary }
                    return DiscoveredReceiver(endpoint: r.endpoint, txt: txt)
                }
                self.onChange(Discovery.dedupe((self.latest[PL.mdnsService] ?? []) + (self.latest[PL.mdnsServiceLegacy] ?? [])))
            }
            b.start(queue: q)
            browsers.append(b)
        }
    }
}
