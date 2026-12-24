// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// "Remove Panelin5K…" in Settings: shows what this and earlier versions left on this Mac (Leftovers.scan), removes it
// in one go with at most one password prompt, scans again and reports what is left, then quits. The app itself goes
// to the Trash last.
import AppKit
import Panelin5KFiles
import Panelin5KSenderCore
import Panelin5KSetup
import ServiceManagement
import SwiftUI

@MainActor
final class RemovalModel: ObservableObject {
    enum Phase: Equatable { case confirm, working(String), finished(left: [String], warnings: [String]) }
    @Published private(set) var phase = Phase.confirm
    @Published var keepSettings = false { didSet { scan() } }
    @Published private(set) var found: [String] = []
    private(set) var foundItems: [Leftover] = []
    let home = NSHomeDirectory()

    var addOn: SetupAddOn? { SetupPlan.addOn }
    var kept: [String] {
        ["Files in the drop folder (it is removed only when empty)", "The Thunderbolt Bridge network service (part of macOS)"]
            + (addOn?.keptOnRemoval ?? [])
    }

    private func world() -> Leftovers.World {
        .live(loginItemOn: SMAppService.mainApp.status != .notRegistered && SMAppService.mainApp.status != .notFound,
              dropFolder: FilesSettings.folder.path)
    }

    func scan() {
        foundItems = Leftovers.scan(world(), keepSettings: keepSettings, extraApps: addOn?.appNames ?? [])
        found = foundItems.map { $0.describe(home: home) } + (addOn?.leftovers() ?? [])
    }

    func run() {
        let items = foundItems
        var warnings: [String] = []
        SenderLog.write("removal: start, keep settings \(keepSettings), \(items.count) item(s)")
        phase = .working("Removing the parts macOS only lets the app itself remove…")
        let finishAddOn: @MainActor (String?) -> Void = { [self] w in
            if let w { warnings.append(w) }
            removeRest(items, warnings: warnings)
        }
        if let a = addOn {
            // a system extension's removal can wait for the user; never forever
            var answered = false
            let once: @MainActor (String?) -> Void = { w in if !answered { answered = true; finishAddOn(w) } }
            DispatchQueue.main.asyncAfter(deadline: .now() + 90) { once("A part of this build did not answer in time; run the removal again.") }
            a.removeOwn(done: once)
        } else {
            finishAddOn(nil)
        }
    }

    private func removeRest(_ items: [Leftover], warnings start: [String]) {
        var warnings = start
        let fm = FileManager.default
        let apps = items.compactMap { if case .app(let p) = $0 { return p } else { return nil } }

        // 1. one password prompt: privacy entries in the system database, the build's own system parts, and apps the
        //    user cannot move to the Trash (installed by another account)
        phase = .working("Removing privacy permissions: enter your password in the macOS dialog…")
        // The prompt blocks the main thread: let the window show the new step first, and bring the app to the front
        // so the dialog is not hidden behind other windows (MacBook Air 2026-12-24: it looked stuck on the step before).
        NSApp.activate(ignoringOtherApps: true)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [self] in removeAsRoot(items, apps: apps, warnings: warnings) }
    }

    private func removeAsRoot(_ items: [Leftover], apps: [String], warnings start: [String]) {
        var warnings = start
        let fm = FileManager.default
        // moving a folder needs write access to it as well as to its parent: an app installed by another account goes as root
        let rootApps = apps.filter { !fm.isWritableFile(atPath: ($0 as NSString).deletingLastPathComponent) || !fm.isWritableFile(atPath: $0) }
        switch AdminScript.run(Leftovers.adminCommands(apps: rootApps, addOn: addOn?.removalCommands() ?? []),
                               prompt: "Panelin5K wants to remove its privacy permissions and system parts.") {
        case .success: break
        case .failure(.cancelled):
            warnings.append("The password prompt was cancelled: privacy entries\(rootApps.isEmpty ? "" : " and apps of another account") stay. Remove Panelin5K under System Settings → Privacy & Security yourself.")
        case .failure(.failed(let e)):
            warnings.append("Removing the privacy permissions did not work: \(e)")
        }
        // the user's own privacy database (Desktop folder access and the like) needs no password
        for id in Leftovers.bundleIDs { Self.tool("/usr/bin/tccutil", ["reset", "All", id]) }

        // 2. start at login
        phase = .working("Removing the rest…")
        if items.contains(.loginItem) {
            do { try SMAppService.mainApp.unregister() } catch { warnings.append("Start at login: \(error.localizedDescription). Turn it off in System Settings → General → Login Items.") }
        }

        // 3. keys, files and settings (none of these when "keep settings" is on: scan left them out)
        for case .keychain(let s) in items where !Keychain.remove(service: s) {
            warnings.append("Could not remove the pairing keys (\(s)) from the Keychain.")
        }
        for it in items {
            switch it {
            case .path(let p), .emptyFolder(let p):
                do { try fm.removeItem(atPath: p) } catch { warnings.append("Could not remove \(p): \(error.localizedDescription)") }
            case .preferences(let d):
                if d == Bundle.main.bundleIdentifier { UserDefaults.standard.removePersistentDomain(forName: d) }
                Self.tool("/usr/bin/defaults", ["delete", d])
                try? fm.removeItem(atPath: "\(home)/Library/Preferences/\(d).plist")
            default: break
            }
        }

        // 4. the apps, this one last
        let running = Bundle.main.bundlePath
        let own = apps.filter { !rootApps.contains($0) }
        for a in own.filter({ $0 != running }) + own.filter({ $0 == running }) where fm.fileExists(atPath: a) {
            do { try fm.trashItem(at: URL(fileURLWithPath: a), resultingItemURL: nil) }
            catch { warnings.append("Could not move \(a) to the Trash: \(error.localizedDescription)") }
        }

        // 5. look again. What the app writes while it quits (log, preferences) is swept after it has quit.
        let after = Leftovers.scan(world(), keepSettings: keepSettings, extraApps: addOn?.appNames ?? [])
            .filter { it in
                switch it {
                case .privacy: return false
                case .path(let p): return !sweepPaths.contains(p)
                case .preferences: return false
                case .app(let p): return p != running
                default: return true
                }
            }
        let left = after.map { $0.describe(home: home) } + (addOn?.leftovers() ?? [])
        SenderLog.write("removal: done, left \(left), warnings \(warnings)")
        phase = .finished(left: left, warnings: warnings)
    }

    /// Logs and caches: the quitting app may write them again, so they are removed once more after it has quit.
    private var sweepPaths: [String] {
        let lib = home + "/Library"
        return Leftovers.logFolders.map { "\(lib)/Logs/\($0)" }
            + Leftovers.bundleIDs.flatMap { ["\(lib)/Caches/\($0)", "\(lib)/Saved Application State/\($0).savedState"] }
    }

    func quit() {
        let line = Leftovers.afterQuitSweep(pid: ProcessInfo.processInfo.processIdentifier, paths: sweepPaths,
                                            domains: keepSettings ? [] : Leftovers.bundleIDs)
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", line]
        try? p.run()
        // AppKit refuses to quit while a sheet is open ("App termination blocked by modal sheet", MacBook Air
        // 2026-12-24): close the sheet and the window first, quit on the next turn, and exit if that is refused too.
        if let w = NSApp.windows.first(where: { $0.attachedSheet != nil }), let sheet = w.attachedSheet { w.endSheet(sheet) }
        SetupWindow.closeWithoutSaving()
        DispatchQueue.main.async {
            NSApp.terminate(nil)
            DispatchQueue.main.asyncAfter(deadline: .now() + 2) { exit(0) }
        }
    }

    @discardableResult
    private static func tool(_ path: String, _ args: [String]) -> Int32 {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: path)
        p.arguments = args
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        guard (try? p.run()) != nil else { return -1 }
        p.waitUntilExit()
        return p.terminationStatus
    }
}

struct RemovalView: View {
    @StateObject private var model = RemovalModel()
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            switch model.phase {
            case .confirm: confirm
            case .working(let what):
                Text("Removing Panelin5K").font(.title3.bold())
                HStack(spacing: 10) { ProgressView().controlSize(.small); Text(what).foregroundStyle(.secondary) }
                Spacer(minLength: 0)
            case .finished(let left, let warnings):
                finished(left: left, warnings: warnings)
            }
        }
        .padding(22)
        .frame(width: 520, height: 460, alignment: .topLeading)
        .onAppear { model.scan() }
        .interactiveDismissDisabled(model.phase != .confirm)
    }

    private var confirm: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Remove Panelin5K from this Mac").font(.title3.bold())
            Text("Removes the app, its settings, pairings, permissions and everything earlier versions left behind. Panelin5K then quits; the app goes to the Trash.")
                .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            Text("Found on this Mac:").font(.headline)
            ScrollView {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(model.found, id: \.self) { Label($0, systemImage: "trash").font(.callout) }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: .infinity)
            Toggle("Keep settings and pairings (to install again later)", isOn: $model.keepSettings)
            Text("Stays: " + model.kept.joined(separator: "; ") + ". macOS asks for your password, for some parts twice.")
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("Cancel", action: close).keyboardShortcut(.cancelAction)
                Button("Remove", role: .destructive) { model.run() }
            }
        }
    }

    private func finished(left: [String], warnings: [String]) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(left.isEmpty && warnings.isEmpty ? "Panelin5K is removed" : "Panelin5K is removed, with exceptions",
                  systemImage: left.isEmpty && warnings.isEmpty ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                .font(.title3.bold()).foregroundStyle(left.isEmpty && warnings.isEmpty ? .green : .orange)
            ScrollView {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(warnings, id: \.self) { Text($0).font(.callout).fixedSize(horizontal: false, vertical: true) }
                    if !left.isEmpty {
                        Text("Still there:").font(.headline)
                        ForEach(left, id: \.self) { Text($0).font(.callout) }
                    }
                    if left.isEmpty && warnings.isEmpty {
                        Text("Nothing of Panelin5K is left except what you chose to keep. Empty the Trash to delete the app for good.")
                            .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            HStack { Spacer(); Button("Quit") { model.quit() }.keyboardShortcut(.defaultAction) }
        }
    }
}
