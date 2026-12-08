// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The licence texts as blocks for display: the little Markdown they use (headings, lists, fenced texts).
import Foundation

public struct LegalText: Equatable, Sendable {
    public enum Block: Equatable, Sendable {
        case heading(Int, String)
        case paragraph(String)
        case bullet(String)
        /// Inside a fence: somebody else's licence, quoted.
        case quote(String)
    }
    public let blocks: [Block]

    public init(_ source: String) {
        var out: [Block] = [], pending: [String] = [], fenced = false, bullet = false
        func flush() {
            let t = pending.joined(separator: " ")
            pending = []
            defer { bullet = false }
            if t.isEmpty { return }
            out.append(fenced ? .quote(t) : bullet ? .bullet(t) : .paragraph(t))
        }
        for raw in source.components(separatedBy: .newlines) {
            let line = raw.trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("```") { flush(); fenced.toggle(); continue }
            if line.isEmpty { flush(); continue }
            if fenced { pending.append(line); continue }
            let level = line.prefix { $0 == "#" }.count
            if (1...6).contains(level), line.dropFirst(level).hasPrefix(" ") {
                flush()
                out.append(.heading(level, String(line.dropFirst(level + 1))))
            } else if line.hasPrefix("- ") {
                flush()
                bullet = true
                pending = [String(line.dropFirst(2))]
            } else if line.hasPrefix("Required Notice:") {
                flush()
                pending = [line]
                flush()
            } else {
                pending.append(line.hasPrefix("> ") ? String(line.dropFirst(2)) : line)
            }
        }
        flush()
        blocks = out
    }

    /// Bold, code and web links; links inside the document become plain text.
    public static func inline(_ s: String) -> AttributedString {
        var a = (try? AttributedString(markdown: s, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(s)
        for r in a.runs where r.link != nil && !["http", "https", "mailto"].contains(r.link?.scheme ?? "") { a[r.range].link = nil }
        return a
    }

    /// The texts in the app bundle (see macos/BUILDING.md).
    public enum Document: String, CaseIterable, Identifiable, Sendable {
        case licence = "License", acknowledgements = "Acknowledgements"
        public var id: String { rawValue }
        public var title: String { self == .licence ? "Licence Agreement" : "Acknowledgements" }
        public var summary: String { self == .licence ? "The terms for using this app" : "Third-party notices and trademarks" }
        public func load(_ bundle: Bundle = .main) -> LegalText? {
            bundle.url(forResource: rawValue, withExtension: "txt").flatMap { try? String(contentsOf: $0, encoding: .utf8) }.map(LegalText.init)
        }
    }
}
