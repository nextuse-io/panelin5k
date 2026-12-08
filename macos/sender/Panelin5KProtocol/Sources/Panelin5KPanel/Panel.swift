// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// What the sender's and the receiver's menu bar panels share: the app's name and the row of actions at the bottom.
import SwiftUI

public enum AppInfo {
    /// The name in Finder and in System Settings' lists; each build sets its own (`CFBundleDisplayName`, see macos/BUILDING.md).
    public static let name = Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String ?? "Panelin5K"
    /// The free edition asks for donations; other editions (`P5KEdition` in Info.plist, see macos/BUILDING.md) do not.
    nonisolated(unsafe) public static var asksForDonation = (Bundle.main.object(forInfoDictionaryKey: "P5KEdition") as? String ?? "free") == "free"
    public static let donationURL = URL(string: "https://ko-fi.com/nextuse")!
}

/// Small blue text at the bottom of the panel; the last line opens the donation page. Empty in other editions.
public struct DonationNote: View {
    let shown: Bool
    public init(shown: Bool = AppInfo.asksForDonation) { self.shown = shown }
    public var body: some View {
        if shown {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: "heart").font(.system(size: 14)).frame(width: 18).padding(.top, 1)
                VStack(alignment: .leading, spacing: 6) {
                    Text("Panelin5K is free for personal use. If you like what you see and enjoy using it, please consider supporting me with a voluntary donation. Every contribution, big or small, keeps me going and helps make Panelin5K even better. Thank you!")
                        .lineSpacing(2)
                        .fixedSize(horizontal: false, vertical: true)
                    Link(destination: AppInfo.donationURL) { Text("Support me on Ko-fi").underline() }
                        .help(AppInfo.donationURL.absoluteString)
                }
                Spacer(minLength: 0)
            }
            .font(.caption)
            .foregroundStyle(Color(nsColor: .linkColor))
            .padding(10)
            .background(RoundedRectangle(cornerRadius: 10).fill(Color.secondary.opacity(0.08)))
        }
    }
}

public struct PanelAction: Identifiable {
    public let title: String, symbol: String, help: String
    let run: () -> Void
    public var id: String { title }
    public init(_ title: String, symbol: String, help: String, run: @escaping () -> Void) {
        self.title = title; self.symbol = symbol; self.help = help; self.run = run
    }
}

/// Equal-width icon buttons with a small label, in the panel's own colours.
public struct PanelFooter: View {
    let actions: [PanelAction]
    public init(_ actions: [PanelAction]) { self.actions = actions }
    public var body: some View {
        HStack(spacing: 4) { ForEach(actions) { PanelTile(action: $0) } }
    }
}

struct PanelTile: View {
    let action: PanelAction
    @State private var hover = false
    var body: some View {
        Button(action: action.run) {
            VStack(spacing: 3) {
                Image(systemName: action.symbol).font(.system(size: 14)).frame(height: 18)
                Text(action.title).font(.caption2).lineLimit(1)
            }
            .foregroundStyle(hover ? .primary : .secondary)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 6).fill(Color.secondary.opacity(hover ? 0.15 : 0)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .help(action.help)
    }
}

extension View {
    /// The rounded background that groups related things in a panel.
    public func panelCard() -> some View {
        padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 10).fill(Color.secondary.opacity(0.08)))
    }
    /// A secondary action inside a card.
    public func panelSmallButton() -> some View { buttonStyle(.bordered).controlSize(.small) }
}
