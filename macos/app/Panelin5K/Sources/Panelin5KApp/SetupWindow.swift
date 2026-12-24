// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The setup window. Guide mode (first run): one step per page, each with a live check and the button that
// does it or opens the right System Settings pane. Settings mode: the role and every step at once, with a
// "Fix" button wherever a check fails later (for example after a macOS update reset a permission).
import AppKit
import Combine
import Panelin5KSetup
import SwiftUI

@MainActor
enum SetupWindow {
    private static var window: NSWindow?
    static var isOpen: Bool { window?.isVisible == true }

    static func show(guide: Bool) {
        let root = SetupView(startInGuide: guide)
            .environmentObject(SetupModel.shared).environmentObject(RoleHost.shared)
        if let w = window {
            w.contentViewController = NSHostingController(rootView: root)
        } else {
            let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 560, height: 520),
                             styleMask: [.titled, .closable], backing: .buffered, defer: false)
            w.isReleasedWhenClosed = false
            w.contentViewController = NSHostingController(rootView: root)
            w.center()
            window = w
        }
        window?.title = guide ? "Set Up Panelin5K" : "Panelin5K Settings"
        window?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    /// The guide page last shown, so that a relaunch in the middle of the guide (Screen Recording needs one) comes
    /// back to the same step instead of the first. Cleared when the guide is finished.
    static let resumeKey = "setupGuideStep"

    /// Back in front of System Settings once the step the user went there for is done. Since macOS 14 an app in the
    /// background may not take the focus, so the window is ordered front without it as well.
    static func bringToFront() {
        guard let w = window, w.isVisible else { return }
        w.orderFrontRegardless()
        NSApp.activate(ignoringOtherApps: true)
    }

    /// After a complete removal: nothing may write the settings again (closing the guide would).
    static func closeWithoutSaving() { window?.close() }

    static func close() {
        if RoleHost.shared.role != nil { RoleHost.shared.store.setupDone = true }
        UserDefaults.standard.removeObject(forKey: resumeKey)
        window?.close()
    }
}

enum SettingsTab: String, CaseIterable { case general = "General", about = "About" }

struct SetupView: View {
    @EnvironmentObject var setup: SetupModel
    @EnvironmentObject var host: RoleHost
    @State var guide: Bool
    @State private var page = 0
    @State private var confirmRole: Role?
    @State private var tab = SettingsTab.general
    @State private var ticks = 0
    @State private var removing = false
    /// Every second while the user is in System Settings for a step (so it turns green at once), else every 2 s.
    private let tick = Timer.publish(every: 1, on: .main, in: .common).autoconnect()

    init(startInGuide: Bool) { _guide = State(initialValue: startInGuide) }

    var body: some View {
        Group { if guide { guideBody } else { settingsBody } }
            .padding(24)
            .frame(width: 560)
            .onReceive(tick) { _ in
                ticks += 1
                if setup.awaiting != nil || ticks % 2 == 0 { Task { await setup.refresh() } }
            }
            .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
                Task { await setup.refresh() }
            }
            .onReceive(setup.$completed) { id in
                // the step the user went to System Settings for is done: show the green tick, then move on
                guard let id else { return }
                setup.completed = nil
                guard guide else { return }
                let pages = pages, i = min(page, pages.count - 1)
                guard pages[i].id == id, i + 1 < pages.count else { return }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { if page == i { page = i + 1 } }
            }
            .sheet(isPresented: $removing) { RemovalView(close: { removing = false }) }
            .task {
                await setup.refresh()
                // back to the step where the guide was left (the page list is only right after the first check);
                // if that step is done now (Screen Recording after Quit & Reopen), on to the next one
                if guide, let id = UserDefaults.standard.string(forKey: SetupWindow.resumeKey) {
                    page = SetupPlan.resumePage(pages, savedStep: id)
                }
                if guide { listenIfConnecting(pages, at: page) }
            }
            .onChange(of: page) { p in
                guard guide else { return }
                let pages = pages
                let id = pages[min(p, pages.count - 1)].id
                UserDefaults.standard.set(id.rawValue, forKey: SetupWindow.resumeKey)
                listenIfConnecting(pages, at: p)
            }
    }

    // MARK: guide

    /// The receiver starts listening once the guide reaches its connection steps (or a page after them).
    private func listenIfConnecting(_ pages: [StepStatus], at p: Int) {
        guard let r = host.receiver, !r.listening,
              let from = pages.firstIndex(where: { $0.id == SetupPlan.receiverListensFrom }), p >= from else { return }
        r.startListening()
    }

    /// Pages: the role, then the role's steps; "Move to Applications" only when needed.
    private var pages: [StepStatus] {
        setup.steps.filter { $0.id != .moveToApplications || $0.state != .done }
    }

    private var guideBody: some View {
        let pages = pages
        let i = min(page, pages.count - 1)
        let st = pages[i]
        return VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text("Set up Panelin5K").font(.title2.bold())
                Spacer()
                if host.role != nil { Text("Step \(i + 1) of \(pages.count)").foregroundStyle(.secondary) }
            }
            if st.id == .role {
                RolePicker(selected: host.role) { host.choose($0) }
            } else {
                StepRow(status: st, large: true)
            }
            if let m = setup.message { Text(m).font(.callout).foregroundStyle(.orange) }
            Spacer(minLength: 0)
            HStack {
                if i > 0 { Button("Back") { page = i - 1; setup.message = nil } }
                // like the Windows setup: a clean start, or a way out, right on the first page
                if i == 0 { Button("Remove Panelin5K…") { removing = true }.buttonStyle(.link) }
                Spacer()
                if i == pages.count - 1 {
                    Button("Done") { SetupWindow.close() }.keyboardShortcut(.defaultAction).disabled(host.role == nil)
                } else {
                    Button(SetupPlan.forwardTitle(st)) { page = i + 1; setup.message = nil }
                        .keyboardShortcut(.defaultAction)
                        .disabled(host.role == nil)
                }
            }
        }
        .frame(minHeight: 380)
    }

    // MARK: settings

    private var settingsBody: some View {
        VStack(spacing: 18) {
            Picker("", selection: $tab) { ForEach(SettingsTab.allCases, id: \.self) { Text($0.rawValue).tag($0) } }
                .pickerStyle(.segmented).labelsHidden().frame(width: 220)
            switch tab {
            case .general: generalTab
            case .about:
                AboutView()
                HStack { Spacer(); Button("Close") { SetupWindow.close() }.keyboardShortcut(.defaultAction) }
            }
        }
        .frame(height: 520)
    }

    private var generalTab: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("This Mac").font(.headline)
                Picker("", selection: Binding(get: { host.role ?? .receiver }, set: { r in if r != host.role { confirmRole = r } })) {
                    ForEach(Role.allCases, id: \.self) { r in
                        Text(r == .sender ? "Sends to an iMac" : "Is the display").tag(r)
                    }
                }
                .pickerStyle(.segmented)
                .frame(width: 300)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    ForEach(setup.steps.filter { $0.id != .role && !($0.id == .moveToApplications && $0.state == .done) }) {
                        StepRow(status: $0, large: false)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: .infinity)
            if let m = setup.message { Text(m).font(.callout).foregroundStyle(.orange) }
            HStack {
                Button("Open Setup Guide") { page = 0; guide = true }
                Button("Remove Panelin5K…") { removing = true }
                Spacer()
                Button("Close") { SetupWindow.close() }.keyboardShortcut(.defaultAction)
            }
        }
        .alert(item: $confirmRole) { r in
            if let why = r.unsupportedReason, !r.isSupported(osMajor: host.osMajor) {
                return Alert(title: Text("Not available on this Mac"), message: Text(why))
            }
            return Alert(title: Text(r == .sender ? "Use this Mac with an iMac display?" : "Make this Mac a display?"),
                         message: Text("Panelin5K restarts in the new role. Pairings are kept."),
                         primaryButton: .default(Text("Switch and Restart")) { host.choose(r) },
                         secondaryButton: .cancel())
        }
    }
}

extension Role: Identifiable { public var id: String { rawValue } }

struct RolePicker: View {
    let selected: Role?
    let choose: (Role) -> Void
    private let os = ProcessInfo.processInfo.operatingSystemVersion.majorVersion

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(StepText.title(.role, role: selected)).font(.headline)
            ForEach(Role.allCases, id: \.self) { r in
                let ok = r.isSupported(osMajor: os)
                Button { choose(r) } label: {
                    HStack(alignment: .top, spacing: 12) {
                        Image(systemName: r == .sender ? "laptopcomputer.and.arrow.down" : "display")
                            .font(.title).frame(width: 36)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(r.title).font(.headline)
                            Text(ok ? r.summary : (r.unsupportedReason ?? "")).foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                        }
                        Spacer()
                        if selected == r { Image(systemName: "checkmark.circle.fill").foregroundStyle(.green).font(.title2) }
                    }
                    .padding(12)
                    .contentShape(Rectangle())
                    .background(RoundedRectangle(cornerRadius: 10).strokeBorder(selected == r ? Color.accentColor : Color.secondary.opacity(0.3)))
                }
                .buttonStyle(.plain)
                .disabled(!ok)
                .opacity(ok ? 1 : 0.5)
            }
            Text("You can change this later in Settings.").font(.caption).foregroundStyle(.secondary)
        }
    }
}

struct StepRow: View {
    @EnvironmentObject var setup: SetupModel
    @EnvironmentObject var host: RoleHost
    let status: StepStatus
    let large: Bool

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: icon).font(large ? .largeTitle : .title2).foregroundStyle(color).frame(width: large ? 44 : 26)
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text(StepText.title(status.id, role: host.role)).font(large ? .title3.bold() : .headline)
                    if !large, status.needsAttention { Text("Needs attention").font(.caption.bold()).foregroundStyle(.orange) }
                }
                Text(StepText.detail(status, role: host.role, setup.snapshot))
                    .fixedSize(horizontal: false, vertical: true).foregroundStyle(.secondary)
                HStack {
                    if let title = setup.actionTitle(status) {
                        Button(!large && status.needsAttention ? "Fix: \(title)" : title) { setup.perform(status) }
                            .disabled(setup.busy != nil)
                    }
                    if let second = setup.secondaryTitle(status) {
                        Button(second) { setup.performSecondary(status) }.disabled(setup.busy != nil)
                    }
                    if setup.busy == status.id { ProgressView().controlSize(.small) }
                }
            }
        }
    }

    private var icon: String {
        switch status.state {
        case .done: return "checkmark.circle.fill"
        case .todo: return "exclamationmark.circle"
        case .optional: return "circle"
        case .waiting: return "clock"
        case .unavailable: return "minus.circle"
        }
    }
    private var color: Color {
        switch status.state {
        case .done: return .green
        case .todo: return .orange
        default: return .secondary
        }
    }
}
