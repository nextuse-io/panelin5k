// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Panelin5K.app: one menu bar app for both roles. RoleHost starts the sender (Panelin5KSenderUI) or the
// receiver (Panelin5KReceiverUI) and opens the setup window on first run or when something essential is missing.
import AppKit
import Combine
import Panelin5KPanel
import Panelin5KSenderCore
import Panelin5KReceiverUI
import Panelin5KSenderUI
import Panelin5KSetup
import ServiceManagement
import SwiftUI

/// The whole app as a library; the `Panelin5K` executable only calls `run()`.
public enum Panelin5KApp {
    /// Called once when the sender role starts, before its first connection. Builds that add to the app set it
    /// before `run()`.
    @MainActor public static var senderDidStart: ((AppModel) -> Void)?

    @MainActor public static func run() {
        // For uninstall tools: only the app itself can remove its "Open at login" entry, so they start it with this
        // flag before deleting it. It removes the entry and quits without showing anything.
        if CommandLine.arguments.contains("--unregister-login-item") {
            try? SMAppService.mainApp.unregister()
            exit(0)
        }
        Panelin5KScene.main()
    }
}

struct Panelin5KScene: App {
    @StateObject private var host = RoleHost.shared

    var body: some Scene {
        MenuBarExtra {
            RoleMenu().environmentObject(host)
        } label: {
            Image(systemName: host.menuIcon)
        }
        .menuBarExtraStyle(.window)
    }
}

@MainActor
final class RoleHost: ObservableObject {
    static let shared = RoleHost()
    let store = RoleStore()
    @Published private(set) var role: Role?
    @Published private(set) var sender: AppModel?
    @Published private(set) var receiver: ReceiverModel?
    private var forward: Any?
    private var timer: Timer?

    private init() {
        if store.role == nil, let r = store.migratedRole() {
            store.role = r
            store.setupDone = true      // the old sender app finished its own guide
        }
        role = store.role
        // Deferred so the menu bar item exists first.
        DispatchQueue.main.async { [weak self] in self?.launch() }
    }

    var osMajor: Int { ProcessInfo.processInfo.operatingSystemVersion.majorVersion }

    /// One copy at a time: a copy opened from the disk image (or anywhere else) next to a running one made two menu
    /// bar icons and two senders competing for the iMac. The copy started last wins; the others are asked to quit.
    private func quitOtherCopies() {
        guard let id = Bundle.main.bundleIdentifier else { return }
        let me = ProcessInfo.processInfo.processIdentifier
        for app in NSRunningApplication.runningApplications(withBundleIdentifier: id) where app.processIdentifier != me {
            SenderLog.write("launch: asking the other copy at \(app.bundleURL?.path ?? "?") (pid \(app.processIdentifier)) to quit")
            app.terminate()
            DispatchQueue.main.asyncAfter(deadline: .now() + 3) { if !app.isTerminated { app.forceTerminate() } }
        }
    }

    private func launch() {
        quitOtherCopies()
        if let role, role.isSupported(osMajor: osMajor) { start(role) }
        SetupPlan.addOn?.launched()
        timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.noteConnection() }
        }
        Task {
            let s = await SetupModel.shared.refresh()
            SetupModel.shared.registerPermissionsOnce(role: role, setupDone: store.setupDone, s)
            if !store.setupDone || SetupPlan.needsAttention(role: role, s) { SetupWindow.show(guide: !store.setupDone) }
        }
    }

    private func start(_ role: Role) {
        switch role {
        case .sender:
            guard sender == nil else { return }
            let m = AppModel()
            m.openSetup = { SetupWindow.show(guide: false) }
            Panelin5KApp.senderDidStart?(m)
            forward = m.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
            sender = m
        case .receiver:
            guard receiver == nil else { return }
            store.importLegacyReceiverSettings(from: UserDefaults(suiteName: "app.panelin5k.receiver"))
            let m = ReceiverModel(showWindowAtStart: store.setupDone, listen: store.setupDone)
            m.openSetup = { SetupWindow.show(guide: false) }
            forward = m.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
            receiver = m
        }
    }

    /// First run: the role is chosen in the guide and starts at once. Later: switching restarts the app.
    func choose(_ new: Role) {
        guard new.isSupported(osMajor: osMajor), new != role else { return }
        let first = role == nil
        store.role = new
        role = new
        if first { start(new) } else { store.everConnected = false; Self.relaunch() }
    }

    var menuIcon: String {
        if let r = receiver { return r.menuIcon }
        if let s = sender { return s.isStreaming ? "display" : "display.2" }
        return "display.2"
    }

    var peersFound: Bool {
        if let s = sender { return !s.receiverNames.isEmpty }
        return receiver?.isConnected ?? false
    }

    private func noteConnection() {
        if !store.everConnected, sender?.isStreaming == true || receiver?.isConnected == true { store.everConnected = true }
        // A receiver held back during first setup listens once the guide is done or closed some other way.
        if let r = receiver, !r.listening, store.setupDone || !SetupWindow.isOpen { r.startListening() }
        // Paired at the end of the first setup: that was the last step, so the guide is finished.
        if let r = receiver, r.isConnected, !store.setupDone, SetupWindow.isOpen { SetupWindow.close() }
    }

    /// Some permissions (Screen Recording) and a role switch take effect only in a fresh process.
    static func relaunch() {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        // Wait until this process is really gone (up to 20 s): `open` on a still-running copy only activates it,
        // and the app quitting a moment later then leaves nothing running.
        p.arguments = ["-c", "i=0; while kill -0 \"$1\" 2>/dev/null && [ $i -lt 100 ]; do sleep 0.2; i=$((i+1)); done; /usr/bin/open \"$0\"",
                       Bundle.main.bundlePath, String(ProcessInfo.processInfo.processIdentifier)]
        try? p.run()
        NSApp.terminate(nil)
    }
}

struct RoleMenu: View {
    @EnvironmentObject var host: RoleHost

    var body: some View {
        if let s = host.sender {
            MenuView().environmentObject(s)
        } else if let r = host.receiver {
            ControlPanel().environmentObject(r)
        } else {
            VStack(alignment: .leading, spacing: 10) {
                Text(AppInfo.name).font(.headline)
                Text("Choose what this Mac should do: use an iMac as a display, or be the display.")
                    .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                Button("Set Up Panelin5K…") { SetupWindow.show(guide: true) }.keyboardShortcut(.defaultAction)
                Divider()
                PanelFooter([PanelAction("Quit", symbol: "power", help: "Quit \(AppInfo.name)") { NSApp.terminate(nil) }])
            }
            .padding(14)
            .frame(width: 300)
        }
    }
}
