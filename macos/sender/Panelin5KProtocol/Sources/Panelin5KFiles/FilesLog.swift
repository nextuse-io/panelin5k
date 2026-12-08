// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// What the file exchange engine needs from its host app: an error type and a log hook. Sender and receiver
// each point the hook at their own log file.
import Foundation

public struct FilesError: Error, CustomStringConvertible {
    public let description: String
    public init(_ d: String) { description = d }
}

public enum FilesLog {
    nonisolated(unsafe) public static var sink: ((String) -> Void)?
    nonisolated(unsafe) public static var debugSink: ((String) -> Void)?
    public static func write(_ line: String) { sink?(line) }
    public static func debug(_ line: @autoclosure () -> String) { if let d = debugSink { d(line()) } }
}
