// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Hook for builds that add to a running session: own capabilities, control messages and connections.
import Foundation
import Network
import Panelin5KProtocol

/// What an extension may use of one session.
public struct SenderLink {
    public let info: SessionInfo
    public let host: NWEndpoint.Host
    public let interface: NWInterface?
    /// The receiver's audio port, which also takes further channels (PROTOCOL.md).
    public let port: UInt16
    let control: ControlChannel
    public func send<T: Encodable>(_ m: T) { control.send(m) }
}

public protocol SenderExtension: AnyObject {
    func sessionStarted(_ link: SenderLink)
    /// Control messages the sender itself does not handle; called on the session's queue.
    func received(type: String, json: Data)
    func sessionEnded()
}

public enum SenderExtensions {
    /// Added to the sender's `hello` capabilities.
    nonisolated(unsafe) public static var caps: [String] = []
    /// Makes the extension of one session.
    nonisolated(unsafe) public static var make: (() -> SenderExtension)?
}
