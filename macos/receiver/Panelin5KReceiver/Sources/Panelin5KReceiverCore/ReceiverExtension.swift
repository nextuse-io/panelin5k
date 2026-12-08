// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Hook for builds that add to a running session: own capabilities, control messages and channels.
import Foundation
import Network
import Panelin5KProtocol

/// The connected sender, as an extension sees it. Use it only on `queue`.
public struct ReceiverPeer {
    public let id: String
    public let name: String
    public let sessionKey: Data
    public let queue: DispatchQueue
    let control: NWConnection
    public func send<T: Encodable>(_ m: T) {
        if let d = try? ControlFrame.encode(m) { control.send(content: d, completion: .idempotent) }
    }
}

/// Everything but `caps` is called on the server's queue, for authenticated senders only.
public protocol ReceiverExtension: AnyObject {
    /// Added to the `hello_ack` capabilities.
    var caps: [String] { get }
    /// Control messages the receiver itself does not handle.
    func received(_ peer: ReceiverPeer, type: String, json: Data) throws
    /// A channel on the audio port that is not audio; returns false to reject it. The extension checks the token.
    func accept(_ peer: ReceiverPeer, hello: ChannelHello, connection: NWConnection) -> Bool
    /// Twice a second while a session runs.
    func tick(_ peer: ReceiverPeer)
    func sessionEnded()
    /// The user removed this sender's pairing (nil: every sender's).
    func forgot(_ id: String?)
}
