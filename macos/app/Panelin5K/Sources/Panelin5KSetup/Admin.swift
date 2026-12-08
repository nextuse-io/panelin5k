// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// One admin prompt for the few things that need root: repairing
// the Thunderbolt Bridge service. Uses the standard macOS password dialog ("do shell script … with
// administrator privileges"); no privileged helper stays installed.
import Foundation

public enum AdminScript {
    /// Shell single-quoting: safe for any path or service name.
    public static func quote(_ s: String) -> String { "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'" }

    /// Commands joined with `&&`, each argument quoted.
    public static func shell(_ commands: [[String]]) -> String {
        commands.map { $0.map(quote).joined(separator: " ") }.joined(separator: " && ")
    }

    /// The AppleScript source that runs `shell` as root after the password dialog.
    public static func appleScript(_ shell: String, prompt: String) -> String {
        func esc(_ s: String) -> String { s.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "\"", with: "\\\"") }
        return "do shell script \"\(esc(shell))\" with prompt \"\(esc(prompt))\" with administrator privileges"
    }

    public enum Failure: Error, Equatable { case cancelled, failed(String) }

    /// Runs `commands` as root. Blocks until the user answered the dialog; call from the main thread (AppleScript).
    public static func run(_ commands: [[String]], prompt: String) -> Result<Void, Failure> {
        guard !commands.isEmpty else { return .success(()) }
        var err: NSDictionary?
        _ = NSAppleScript(source: appleScript(shell(commands), prompt: prompt))?.executeAndReturnError(&err)
        guard let err else { return .success(()) }
        if (err[NSAppleScript.errorNumber] as? Int) == -128 { return .failure(.cancelled) }
        return .failure(.failed(err[NSAppleScript.errorMessage] as? String ?? "unknown error"))
    }
}
