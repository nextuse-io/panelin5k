// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Live setup state and the action behind each step's button.
import AppKit
import CoreGraphics
import Panelin5KSenderCore
import Panelin5KSetup
import ServiceManagement

@MainActor
final class SetupModel: ObservableObject {
    static let shared = SetupModel()
    @Published private(set) var snapshot = SetupSnapshot()
    @Published private(set) var busy: StepID?
    @Published var message: String?
    @Published private(set) var askedScreenRecording = false
    @Published private(set) var askedAccessibility = false
    /// The step whose button sent the user to System Settings or a macOS prompt. When its check turns green, the
    /// setup window comes back to the front and the guide moves on by itself (`completed`).
    @Published private(set) var awaiting: StepID?
    /// Set once when the awaited step is done; the guide page showing it moves on.
    @Published var completed: StepID?
    private var refreshing = false
    private var lastAccessories: AccessoryState?

    var host: RoleHost { RoleHost.shared }
    var steps: [StepStatus] { SetupPlan.evaluate(role: host.role, snapshot) }

    var interface: String {
        let i = UserDefaults.standard.string(forKey: "interface") ?? "bridge0"
        return i.isEmpty || i == "any" ? "bridge0" : i
    }

    @discardableResult
    func refresh() async -> SetupSnapshot {
        if refreshing { return snapshot }
        refreshing = true
        defer { refreshing = false }
        let probe = SystemProbe(interface: interface)
        let peers = host.peersFound, connected = host.store.everConnected
        let s = await Task.detached { probe.snapshot(peersFound: peers, everConnected: connected) }.value
        snapshot = s
        if s.accessoriesApply, s.accessories != lastAccessories {
            // what the ports said, so a step that stays orange can be explained from the log
            let ports = await Task.detached { AccessoryCheck.ports().filter(\.connected).map(\.summary) }.value
            SenderLog.write("setup: accessories \(s.accessories); ports: \(ports.joined(separator: "; "))")
            lastAccessories = s.accessories
        }
        if let id = awaiting, SetupPlan.evaluate(role: host.role, s).first(where: { $0.id == id })?.state == .done {
            awaiting = nil
            completed = id
            SetupWindow.bringToFront()
        }
        return s
    }

    /// macOS lists an app under Privacy & Security > Accessibility / Screen Recording only after the app has asked once.
    /// So that the user only has to switch the entry on (not add it with "+"), ask here once per build for what is
    /// missing, right after an install or update. Later the step buttons do the asking (and clear stale entries).
    /// Not during the first setup: there the guide asks for each permission on its own page, and two macOS prompts
    /// at launch (before the guide got there) sent people back and forth between the prompts and System Settings.
    func registerPermissionsOnce(role: Role?, setupDone: Bool, _ s: SetupSnapshot) {
        guard let role, setupDone else { return }
        let attrs = try? FileManager.default.attributesOfItem(atPath: Bundle.main.executablePath ?? "")
        let build = "\((attrs?[.size] as? Int) ?? 0)-\(((attrs?[.modificationDate] as? Date)?.timeIntervalSince1970 ?? 0).rounded())-\(Bundle.main.bundlePath)"
        let key = "permissionsRegisteredForBuild"
        guard UserDefaults.standard.string(forKey: key) != build, !s.outsideApplications else { return }
        UserDefaults.standard.set(build, forKey: key)
        if role == .sender, !s.accessibility {
            SenderLog.write("permissions: registering Accessibility for this build")
            _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
        }
        if role == .sender, !s.screenRecording {
            SenderLog.write("permissions: registering Screen Recording for this build")
            _ = CGRequestScreenCaptureAccess()
        }
    }

    // MARK: actions

    /// The button for a step in its current state (nil: nothing to click).
    func actionTitle(_ st: StepStatus) -> String? {
        switch (st.id, st.state) {
        case (_, .unavailable), (.role, _), (.pairing, _): return nil
        case (.moveToApplications, .todo): return "Move to Applications and Reopen"
        case (.accessories, .todo): return "Open Privacy & Security…"
        case (.thunderboltBridge, .todo): return snapshot.bridge == .serviceMissing ? "Add Thunderbolt Bridge…" : "Repair…"
        case (.screenRecording, .todo): return askedScreenRecording ? "Quit & Reopen" : "Allow…"
        case (.accessibility, .optional): return askedAccessibility ? "Open Accessibility Settings…" : "Allow…"
        case (.localNetwork, .waiting): return "Local Network Settings…"
        case (.fileExchange, .optional): return snapshot.filesEnabled ? "Create Drop Folder" : "Turn On File Exchange"
        case (.fileExchange, .done): return "Show Drop Folder"
        case (.loginItem, .optional): return "Start at Login"
        case (.loginItem, .todo): return "Approve in Login Items…"
        case (.loginItem, .done): return "Don't Start at Login"
        default: return SetupPlan.addOn?.actionTitle(st)
        }
    }

    /// A second, smaller button: the way to System Settings when macOS did not show its own prompt.
    func secondaryTitle(_ st: StepStatus) -> String? {
        st.id == .screenRecording && st.state == .todo && askedScreenRecording ? "Open Screen Recording Settings…" : nil
    }

    func performSecondary(_ st: StepStatus) {
        if st.id == .screenRecording { openPrivacy("Privacy_ScreenCapture") }
    }

    func perform(_ st: StepStatus) {
        message = nil
        let builtIn: [StepID] = [.role, .moveToApplications, .thunderboltBridge, .pairing, .fileExchange]
        if st.state != .done, !builtIn.contains(st.id) { awaiting = st.id }      // the rest send the user to macOS
        switch st.id {
        case .role, .pairing:
            break
        case .moveToApplications:
            moveToApplications()
        case .accessories:
            NSWorkspace.shared.open(AccessoryCheck.settingsURL)
        case .thunderboltBridge:
            busy = .thunderboltBridge
            let iface = interface
            Task {
                let p = await Task.detached { Bridge.probe(device: iface) }.value
                let cmds = Bridge.repairCommands(p.status, hardwarePort: p.hardwarePort, service: p.service)
                report(AdminScript.run(cmds, prompt: "Panelin5K wants to set up the Thunderbolt Bridge network service."), ok: "Thunderbolt Bridge is set up.")
                busy = nil
                await refresh()
            }
        case .screenRecording:
            if askedScreenRecording { RoleHost.relaunch(); return }
            askedScreenRecording = true
            // Still missing: any entry in the list is off or belongs to a differently signed copy.
            // macOS shows its own prompt with "Open System Settings"; opening Settings as well put two windows in
            // front of the user at once. The second button opens Settings if no prompt came.
            PrivacyPermission.screenRecording.reset()
            _ = CGRequestScreenCaptureAccess()
        case .accessibility:
            // Same: the first click gets macOS's prompt, a later one goes straight to the list.
            if askedAccessibility { NSWorkspace.shared.open(InputInjector.settingsURL) }
            else { askedAccessibility = true; _ = InputInjector.requestTrust() }
        case .localNetwork:
            openPrivacy("Privacy_LocalNetwork")
        case .fileExchange:
            let existed = FilesSettings.folderExists
            FilesSettings.enabled = true
            if !FilesSettings.ensureFolder() {
                message = "Could not create \(FilesSettings.folder.path). Allow Panelin5K to use your Desktop in System Settings → Privacy & Security → Files and Folders."
            } else if existed { FilesSettings.showFolder() }
        case .loginItem:
            do {
                switch snapshot.loginItem {
                case .enabled: try SMAppService.mainApp.unregister()
                case .requiresApproval: SMAppService.openSystemSettingsLoginItems()
                case .off: try SMAppService.mainApp.register()
                }
            } catch { message = "Could not change it: \(error.localizedDescription). Use System Settings → General → Login Items." }
        default:
            busy = st.id
            SetupPlan.addOn?.perform(st) { [self] msg in
                message = msg
                busy = nil
                Task { await refresh() }
            }
        }
        Task { await refresh() }
    }

    private func report(_ r: Result<Void, AdminScript.Failure>, ok: String) {
        switch r {
        case .success: message = ok
        case .failure(.cancelled): message = nil
        case .failure(.failed(let e)): message = "That did not work: \(e)"
        }
    }

    private func openPrivacy(_ anchor: String) {
        if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?\(anchor)") { NSWorkspace.shared.open(u) }
    }

    /// Copies the app (from the disk image or a translocated copy) to /Applications, opens that copy and quits.
    private func moveToApplications() {
        let src = Bundle.main.bundleURL
        let dst = URL(fileURLWithPath: "/Applications").appendingPathComponent(src.lastPathComponent)
        let fm = FileManager.default
        do {
            if fm.fileExists(atPath: dst.path) { try fm.trashItem(at: dst, resultingItemURL: nil) }
            try fm.copyItem(at: src, to: dst)
            // Gatekeeper already checked this copy; without the flag macOS would translocate it again.
            let x = Process()
            x.executableURL = URL(fileURLWithPath: "/usr/bin/xattr")
            x.arguments = ["-dr", "com.apple.quarantine", dst.path]
            try? x.run(); x.waitUntilExit()
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/bin/sh")
            p.arguments = ["-c", "sleep 1; /usr/bin/open \"$0\"", dst.path]
            try p.run()
            NSApp.terminate(nil)
        } catch {
            message = "Could not copy it (\(error.localizedDescription)). Drag Panelin5K into Applications yourself."
            NSWorkspace.shared.open(URL(fileURLWithPath: "/Applications"))
        }
    }
}
