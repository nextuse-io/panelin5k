// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Plain-text sender log: ~/Library/Logs/Panelin5K/sender.log (rotated at 5 MB to sender.log.1).
// Session events and one stats line per active second, so runs can be compared afterwards
// and users can attach it to bug reports.
// Debug mode (`SenderDebug`) adds ~/Library/Logs/Panelin5K/sender-debug.log with the measurements in ms.
import Foundation

/// Appends timestamped lines to one log file, rotating it at 5 MB.
final class LogFile {
    private let q = DispatchQueue(label: "panelin5k.senderlog", qos: .utility)
    let url: URL
    private var handle: FileHandle?
    private static let fmt: ISO8601DateFormatter = {
        let f = ISO8601DateFormatter(); f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]; return f
    }()

    init(_ name: String) {
        url = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/Panelin5K/\(name)")
    }

    func write(_ line: String) {
        let text = "[\(Self.fmt.string(from: Date()))] \(line)\n"
        q.async { [self] in
            if handle == nil {
                let fm = FileManager.default
                try? fm.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                if let size = (try? fm.attributesOfItem(atPath: url.path))?[.size] as? Int, size > 5_000_000 {
                    let old = url.appendingPathExtension("1")
                    try? fm.removeItem(at: old); try? fm.moveItem(at: url, to: old)
                }
                if !fm.fileExists(atPath: url.path) { fm.createFile(atPath: url.path, contents: nil) }
                handle = try? FileHandle(forWritingTo: url)
                _ = try? handle?.seekToEnd()
            }
            handle?.write(Data(text.utf8))
        }
    }
}

public enum SenderLog {
    private static let file = LogFile("sender.log")
    private static let debugFile = LogFile("sender-debug.log")
    public static var url: URL { file.url }
    public static var debugURL: URL { debugFile.url }
    public static func write(_ line: String) { file.write(line) }
    /// Only written in debug mode; never costs anything otherwise.
    public static func debug(_ line: @autoclosure () -> String) {
        if SenderDebug.enabled { debugFile.write(line()) }
    }
}

/// Debug mode, decided once at launch: `PL_DEBUG=1`, the `--debug` argument, or
/// `defaults write app.panelin5k.Panelin5K debugMode -bool true` (the key sits in the app's own defaults).
/// Normal operation shows latency in frames only; debug mode also shows milliseconds and writes sender-debug.log.
public enum SenderDebug {
    public static let enabled: Bool = {
        let env = ProcessInfo.processInfo.environment["PL_DEBUG"]?.lowercased()
        return env == "1" || env == "true" || CommandLine.arguments.contains("--debug")
            || UserDefaults.standard.bool(forKey: "debugMode")
    }()

    /// Written once per session start: everything somebody (or an AI agent) needs to read the numbers that follow.
    public static func logEnvironment(receiver: String, detail: String) {
        guard enabled else { return }
        let info = ProcessInfo.processInfo
        let bundle = Bundle.main.infoDictionary
        SenderLog.debug("=== debug session: receiver \(receiver) | \(detail)")
        SenderLog.debug("app \(bundle?["CFBundleShortVersionString"] as? String ?? "?") (\(bundle?["CFBundleVersion"] as? String ?? "?")) | macOS \(info.operatingSystemVersionString) | \(info.processorCount) cores | \(info.physicalMemory >> 30) GB | thermal \(info.thermalState.rawValue) | low power \(info.isLowPowerModeEnabled)")
        SenderLog.debug("legend: lat = capture->presented on the receiver (ms, via the fitted clock offset); fr = lat / 16.667 ms; applied = capture->applied; rtt = best clock-sync round trip; inflight = frames sent but not yet applied (max in this second); paced = frames held for the vblank; rolling-min = lowest per-second median of the last 10 s, updated every second, the figure the panel shows")
    }
}

/// Latency in frames of a 60 Hz display: shown instead of milliseconds so the figure
/// does not look worse than it is. One frame = 16.667 ms, rounded to 0.1.
public enum LatencyFrames {
    public static let frameMs = 1000.0 / 60.0
    public static func frames(ms: Double) -> Double { (ms / frameMs * 10).rounded() / 10 }
    /// "2 frames", "2,4 frames" (decimal separator of the locale), "1 frame".
    public static func text(ms: Double, locale: Locale = .current) -> String {
        let f = frames(ms: ms)
        let n = NumberFormatter()
        n.locale = locale; n.minimumFractionDigits = 0; n.maximumFractionDigits = 1; n.numberStyle = .decimal
        return "\(n.string(from: NSNumber(value: f)) ?? String(f)) \(f == 1 ? "frame" : "frames")"
    }
}
