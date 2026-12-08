// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Settings → About (P13b-02): version, copyright and the licence texts, each in its own window.
import AppKit
import Panelin5KPanel
import Panelin5KSetup
import SwiftUI

struct AboutView: View {
    var documents = LegalText.Document.allCases.filter { $0.load() != nil }
    var open: (LegalText.Document) -> Void = { LegalWindow.show($0) }

    private var version: String {
        let i = Bundle.main.infoDictionary ?? [:]
        guard let v = i["CFBundleShortVersionString"] as? String else { return "Development build" }
        return "Version \(v) (\(i["CFBundleVersion"] as? String ?? "?"))"
    }

    var body: some View {
        VStack(spacing: 18) {
            VStack(spacing: 6) {
                Image(systemName: "display").font(.system(size: 34, weight: .medium)).foregroundStyle(.white)
                    .frame(width: 76, height: 76)
                    .background(RoundedRectangle(cornerRadius: 17).fill(Color.accentColor.gradient))
                    .padding(.bottom, 4)
                Text(AppInfo.name).font(.title2.bold())
                Text(version).foregroundStyle(.secondary).textSelection(.enabled)
                Text("Copyright © 2026 Joachim Seidl").font(.callout).foregroundStyle(.secondary)
                Link("support@nextuse.io", destination: URL(string: "mailto:support@nextuse.io")!).font(.callout)
            }
            VStack(spacing: 8) { ForEach(documents) { row($0) } }
            Spacer(minLength: 0)
            Text("Panelin5K is an independent project, not affiliated with or endorsed by Apple. Apple, Mac, iMac and macOS are trademarks of Apple Inc.; Thunderbolt is a trademark of Intel Corporation.")
                .font(.caption).foregroundStyle(.secondary).multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity)
        .padding(.top, 8)
    }

    private func row(_ d: LegalText.Document) -> some View {
        HStack(spacing: 12) {
            Image(systemName: d == .licence ? "doc.text" : "person.2").font(.title3).foregroundStyle(.secondary).frame(width: 26)
            VStack(alignment: .leading, spacing: 1) {
                Text(d.title)
                Text(d.summary).font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            Button("Show…") { open(d) }
        }
        .panelCard()
    }
}

/// A licence text to read, in the style of an installer's licence page.
@MainActor
enum LegalWindow {
    private static var windows: [LegalText.Document: NSWindow] = [:]

    static func show(_ d: LegalText.Document) {
        guard let text = d.load() else { return }
        if windows[d] == nil {
            let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 620, height: 640),
                             styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
            w.isReleasedWhenClosed = false
            w.title = d.title
            w.contentMinSize = NSSize(width: 460, height: 360)
            let c = NSHostingController(rootView: LegalView(title: d.title, text: text) { [weak w] in w?.close() })
            c.sizingOptions = []
            w.contentViewController = c
            w.setContentSize(NSSize(width: 620, height: 640))
            w.center()
            windows[d] = w
        }
        windows[d]?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }
}

struct LegalView: View {
    let title: String
    let text: LegalText
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                Image(systemName: "display").font(.system(size: 18, weight: .medium)).foregroundStyle(.white)
                    .frame(width: 40, height: 40)
                    .background(RoundedRectangle(cornerRadius: 9).fill(Color.accentColor.gradient))
                VStack(alignment: .leading, spacing: 1) {
                    Text(title).font(.title3.bold())
                    Text(AppInfo.name).foregroundStyle(.secondary)
                }
            }
            ScrollView {
                LegalBody(text: text).padding(20)
            }
            .background(Color(nsColor: .textBackgroundColor))
            .clipShape(RoundedRectangle(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Color(nsColor: .separatorColor)))
            HStack {
                Spacer()
                Button("Close", action: close).keyboardShortcut(.defaultAction)
            }
        }
        .padding(20)
        .frame(minWidth: 460, maxWidth: .infinity, minHeight: 360, maxHeight: .infinity)
    }
}

struct LegalBody: View {
    let text: LegalText
    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(Array(text.blocks.enumerated()), id: \.offset) { i, b in block(b, first: i == 0) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .textSelection(.enabled)
    }

    @ViewBuilder private func block(_ b: LegalText.Block, first: Bool) -> some View {
        switch b {
        case .heading(let level, let s):
            Text(LegalText.inline(s)).font(level == 1 ? .title3.bold() : .headline).padding(.top, first ? 0 : 8)
        case .paragraph(let s):
            body(s)
        case .bullet(let s):
            HStack(alignment: .firstTextBaseline, spacing: 8) { Text("•").foregroundStyle(.secondary); body(s) }
        case .quote(let s):
            body(s).font(.callout).foregroundStyle(.secondary)
                .padding(.leading, 12)
                .overlay(alignment: .leading) { Rectangle().fill(Color.secondary.opacity(0.3)).frame(width: 2) }
        }
    }
    private func body(_ s: String) -> some View {
        Text(LegalText.inline(s)).lineSpacing(3).fixedSize(horizontal: false, vertical: true)
    }
}
