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
    private var refreshing = false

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
        return s
    }

    /// macOS lists an app under Privacy & Security > Accessibility / Screen Recording only after the app has asked once.
    /// So that the user only has to switch the entry on (not add it with "+"), ask here once per build for what is
    /// missing, right after an install or update. Later the step buttons do the asking (and clear stale entries).
    func registerPermissionsOnce(role: Role?, _ s: SetupSnapshot) {
        guard let role else { return }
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
        case (.accessibility, .optional): return "Allow…"
        case (.localNetwork, .waiting): return "Local Network Settings…"
        case (.fileExchange, .optional): return snapshot.filesEnabled ? "Create Drop Folder" : "Turn On File Exchange"
        case (.fileExchange, .done): return "Show Drop Folder"
        case (.loginItem, .optional): return "Start at Login"
        case (.loginItem, .todo): return "Approve in Login Items…"
        case (.loginItem, .done): return "Don't Start at Login"
        default: return SetupPlan.addOn?.actionTitle(st)
        }
    }

    func perform(_ st: StepStatus) {
        message = nil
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
            PrivacyPermission.screenRecording.reset()
            if !CGRequestScreenCaptureAccess() { openPrivacy("Privacy_ScreenCapture") }
        case .accessibility:
            if !InputInjector.requestTrust() { NSWorkspace.shared.open(InputInjector.settingsURL) }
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
