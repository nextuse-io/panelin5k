// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Network.framework helpers: TCP parameters, async connection wrapper, control channel.
import Foundation
import Network
import Panelin5KProtocol

public struct PLError: Error, CustomStringConvertible {
    public let description: String
    public init(_ d: String) { description = d }
}

public enum PLNet {
    /// TCP parameters per PROTOCOL.md §3: TCP_NODELAY, keepalive 2/1/3, interactive video class,
    /// optionally pinned to one interface (Thunderbolt Bridge).
    public static func parameters(interface: NWInterface?) -> NWParameters {
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        tcp.enableKeepalive = true
        tcp.keepaliveIdle = 2
        tcp.keepaliveInterval = 1
        tcp.keepaliveCount = 3
        tcp.connectionTimeout = 5
        let p = NWParameters(tls: nil, tcp: tcp)
        p.serviceClass = .interactiveVideo
        if let interface { p.requiredInterface = interface }
        return p
    }

    /// Finds an interface by BSD name (e.g. "bridge0"). Returns nil if it is absent or down. NWPathMonitor does
    /// not list bridge0 while Wi-Fi is up, so this goes through `NetInterface`.
    public static func interface(named name: String) async -> NWInterface? {
        NetInterface.named(name)
    }
}

/// Thin async wrapper around NWConnection.
public final class PLConnection {
    public let conn: NWConnection
    public let queue: DispatchQueue

    public init(_ endpoint: NWEndpoint, parameters: NWParameters, label: String) {
        conn = NWConnection(to: endpoint, using: parameters)
        queue = DispatchQueue(label: "panelin5k.\(label)", qos: .userInteractive)
    }

    public func start() async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            var resumed = false
            conn.stateUpdateHandler = { [conn] st in
                guard !resumed else { return }
                switch st {
                case .ready: resumed = true; cont.resume()
                case .failed(let e): resumed = true; cont.resume(throwing: e)
                case .waiting(let e): resumed = true; conn.cancel(); cont.resume(throwing: e)
                case .cancelled: resumed = true; cont.resume(throwing: PLError("connection cancelled"))
                default: break
                }
            }
            conn.start(queue: queue)
        }
    }

    /// Remote host of an established connection (used to reach the video port of the same peer).
    public var remoteHost: NWEndpoint.Host? {
        if case .hostPort(let h, _) = conn.currentPath?.remoteEndpoint { return h }
        return nil
    }

    public func send(_ d: Data, completion: ((NWError?) -> Void)? = nil) {
        conn.send(content: d, completion: .contentProcessed { e in completion?(e) })
    }

    public func sendAsync(_ d: Data) async throws {
        try await withCheckedThrowingContinuation { (c: CheckedContinuation<Void, Error>) in
            conn.send(content: d, completion: .contentProcessed { e in if let e { c.resume(throwing: e) } else { c.resume() } })
        }
    }

    public func receive(min: Int, max: Int) async throws -> Data {
        try await withCheckedThrowingContinuation { (c: CheckedContinuation<Data, Error>) in
            conn.receive(minimumIncompleteLength: min, maximumLength: max) { data, _, complete, err in
                if let err { c.resume(throwing: err); return }
                if let data, !data.isEmpty { c.resume(returning: data); return }
                c.resume(throwing: PLError(complete ? "peer closed" : "empty receive"))
            }
        }
    }

    public func receiveExactly(_ n: Int) async throws -> Data {
        var out = Data()
        while out.count < n { out.append(try await receive(min: 1, max: n - out.count)) }
        return out
    }

    public func cancel() { conn.cancel() }
}

/// Control channel: length-prefixed JSON messages (PROTOCOL.md §4.1).
public final class ControlChannel {
    public let connection: PLConnection
    public let messages: AsyncThrowingStream<(type: String, json: Data), Error>
    private let cont: AsyncThrowingStream<(type: String, json: Data), Error>.Continuation

    public init(_ c: PLConnection) {
        connection = c
        var k: AsyncThrowingStream<(type: String, json: Data), Error>.Continuation!
        messages = AsyncThrowingStream { k = $0 }
        cont = k
    }

    public func startReading() {
        Task.detached { [connection, cont] in
            var buf = Data()
            do {
                while true {
                    buf.append(try await connection.receive(min: 1, max: 1 << 20))
                    while let json = try ControlFrame.split(&buf) {
                        cont.yield((try ControlFrame.type(of: json), json))
                    }
                }
            } catch { cont.finish(throwing: error) }
        }
    }

    public func send<T: Encodable>(_ m: T) {
        guard let d = try? ControlFrame.encode(m) else { return }
        connection.send(d)
    }

    public func close() { connection.cancel(); cont.finish() }
}
