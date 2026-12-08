// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The sender's menu bar content: discovery list, pairing, connect/disconnect, live stats.
// Hosted by Panelin5K.app (macos/app/Panelin5K) when the role is Sender.
import AppKit
import Network
import Panelin5KFiles
import Panelin5KPanel
import Panelin5KProtocol
import Panelin5KSenderCore
import SwiftUI
import UserNotifications

// MARK: model

/// One iMac: its own controller (virtual display, capture, streams) and everything the menu shows for it.
@MainActor
final class SessionModel: ObservableObject, Identifiable {
    let id: String
    let name: String
    let controller = SenderController()
    @Published var state: SenderController.State = .idle
    @Published var stats: StreamStats?
    /// Latency for the panel: the lowest of the per-second medians of the last 10 s (a rolling minimum, refreshed every
    /// second), so the figure does not flicker with the phase between the two displays' refresh (user request).
    /// Shown in frames (`LatencyFrames`); milliseconds only in debug mode. Kept when the screen is static.
    @Published var lastLatencyMs: Double?
    private var latencyWindow: [(t: Date, ms: Double)] = []
    static let latencyWindowSeconds: TimeInterval = 10
    @Published var refreshHz: Double?
    @Published var code = ""
    @Published var brightness = 0.8
    @Published var volume = 0.5
    @Published var muted = false
    /// The receiver reports `brightness` / `volume` only if it can apply them; until then the sliders stay hidden.
    @Published var brightnessSupported = false
    @Published var volumeSupported = false
    @Published var modeOptions: [DisplayModeOption] = []
    @Published var modeID: String = ""
    @Published var arrangement: DisplayArrangement = .right
    @Published var inputOffered = false
    @Published var inputBlocked: String?
    @Published var inputActive = false
    @Published var allowRemoteInput = true { didSet { if controller.allowRemoteInput != allowRemoteInput { controller.allowRemoteInput = allowRemoteInput } } }
    /// File exchange progress ("↑ 2 files · 45%"); nil while idle or when the exchange is off.
    @Published var files: FilesStatus?
    @Published var filesRunning = false
    private var codeContinuation: CheckedContinuation<String?, Never>?
    private var lastSent = Date.distantPast
    private weak var app: AppModel?

    var isActive: Bool { controller.isActive }

    /// One per-second median in; the panel gets the lowest value of the last 10 s.
    private func addLatency(_ ms: Double, now: Date = Date()) {
        latencyWindow.append((now, ms))
        latencyWindow.removeAll { now.timeIntervalSince($0.t) > Self.latencyWindowSeconds }
        lastLatencyMs = latencyWindow.map(\.ms).min()
        SenderLog.debug("rolling-min \(Int(Self.latencyWindowSeconds)) s: \(lastLatencyMs.map { String(format: "%.1f ms = %@", $0, LatencyFrames.text(ms: $0)) } ?? "-") (this second's median \(String(format: "%.1f", ms)) ms)")
    }

    init(id: String, name: String, app: AppModel) {
        self.id = id; self.name = name; self.app = app
        controller.onState = { [weak self] s in
            guard let self else { return }
            self.state = s
            if case .streaming = s {} else {
                self.files = nil; self.filesRunning = false
                self.stats = nil; self.lastLatencyMs = nil; self.refreshHz = nil
                self.latencyWindow = []
                self.brightnessSupported = false; self.volumeSupported = false
            }
            self.app?.objectWillChange.send()
            if case .idle = s { self.app?.sessionEnded(self) }
        }
        controller.onStats = { [weak self] s in
            self?.stats = s
            if !s.latencyMs.isEmpty { self?.addLatency(s.latencyMs.sorted()[s.latencyMs.count / 2]) }
            if s.refreshHz.isFinite { self?.refreshHz = s.refreshHz }
        }
        controller.onDisplay = { [weak self] in self?.refreshDisplay() }
        controller.onFiles = { [weak self] in
            guard let self else { return }
            self.files = self.controller.filesStatus
            self.filesRunning = self.controller.filesActive
        }
        controller.onFilesReceived = { peer, urls in FilesNotifier.arrived(from: peer, urls: urls) }
        allowRemoteInput = controller.allowRemoteInput
        controller.onInput = { [weak self] in
            guard let self else { return }
            self.inputOffered = self.controller.receiverOffersInput
            self.inputBlocked = self.controller.inputBlockedReason
            self.inputActive = self.controller.remoteInputActive
        }
        controller.onBrightness = { [weak self] v in self?.brightness = v; self?.brightnessSupported = true }
        controller.onVolume = { [weak self] v, m in self?.volume = v; self?.muted = m; self?.volumeSupported = true }
        controller.pairingCode = { [weak self] _ in
            await withCheckedContinuation { c in
                Task { @MainActor in self?.code = ""; self?.codeContinuation = c }
            }
        }
    }

    /// Slider changes, throttled to about 20 per second (the final value is always sent).
    func brightnessChanged(final: Bool = false) {
        if final || Date().timeIntervalSince(lastSent) > 0.05 { lastSent = Date(); controller.setBrightness(brightness) }
    }
    func volumeChanged(final: Bool = false) {
        if final || Date().timeIntervalSince(lastSent) > 0.05 { lastSent = Date(); controller.setVolume(volume, muted: muted) }
    }

    func refreshDisplay() {
        modeOptions = controller.displayOptions
        modeID = controller.currentMode?.id ?? modeOptions.first?.id ?? ""
        arrangement = controller.arrangement ?? .right
    }
    func chooseMode(_ id: String) {
        if let o = modeOptions.first(where: { $0.id == id }) { controller.selectMode(o) }
    }
    func chooseArrangement(_ a: DisplayArrangement) { controller.setArrangement(a) }

    func submitCode() { codeContinuation?.resume(returning: code); codeContinuation = nil }
    func cancelPairing() { codeContinuation?.resume(returning: nil); codeContinuation = nil }
}

@MainActor
public final class AppModel: ObservableObject {
    @Published var receivers: [DiscoveredReceiver] = []
    @Published var browsing = false
    /// One entry per iMac that is connecting, pairing, streaming or failed; idle ones are removed.
    @Published var sessions: [SessionModel] = []
    /// Accessory security (Mac laptops only; always `.allowed` elsewhere): checked while no receiver is found.
    @Published var accessories: AccessoryState = .unknown
    @AppStorage("interface") var interfaceName = "bridge0"
    @AppStorage("manualHost") var manualHost = ""
    /// The "File exchange" switch (default on); takes effect with the next session.
    @Published var filesEnabled = FilesSettings.enabled { didSet { FilesSettings.enabled = filesEnabled } }
    @Published var filesFolderName = FilesSettings.folder.path
    /// Connect by itself to a paired receiver that shows up (default on).
    @AppStorage("autoConnect") var autoConnect = true
    /// Disconnected by hand: no auto-connect to it again until the user connects it by hand (or the app is restarted).
    /// Not cleared when the receiver's advert drops out for a moment, which it does right after a disconnect.
    private var suppressedIDs = Set<String>()
    private var lastAutoAttempt = Date.distantPast
    private var browseTask: Task<Void, Never>?
    private var discovery: DiscoveryWatcher?
    /// Opens the app's setup and settings window (set by the app).
    public var openSetup: (() -> Void)?
    /// Asked before every new session; `byUser` is false for auto-connect. Returns false to refuse. Nil: always allowed.
    public var mayStartSession: ((_ byUser: Bool) -> Bool)?
    /// An extra view at the top of the menu and one below the receivers, supplied by the app.
    public var panelBanner: AnyView?
    public var panelSection: AnyView?
    /// An extra footer button supplied by the app.
    public var appAction: (title: String, symbol: String, run: () -> Void)?

    public init() {
        startBrowsing()
    }

    /// Names of the receivers found on the cable (the setup guide shows them).
    public var receiverNames: [String] { receivers.map(\.name) }
    public var isStreaming: Bool { sessions.contains { if case .streaming = $0.state { return true }; return false } }
    /// Names of the receivers this Mac is sending to.
    public var connectedNames: [String] { sessions.filter { if case .streaming = $0.state { return true }; return false }.map(\.name) }
    var anyActive: Bool { sessions.contains { $0.isActive } }

    /// The state shown in the header dot: the best of all sessions.
    var overall: SenderController.State {
        if let s = sessions.first(where: { if case .streaming = $0.state { return true }; return false }) { return s.state }
        if let s = sessions.first(where: { $0.isActive }) { return s.state }
        if let s = sessions.first(where: { if case .failed = $0.state { return true }; return false }) { return s.state }
        return .idle
    }

    func sessionEnded(_ s: SessionModel) { sessions.removeAll { $0 === s } }

    func startBrowsing() {
        browseTask?.cancel()
        let watcher = DiscoveryWatcher { [weak self] found in
            Task { @MainActor in
                guard let self else { return }
                self.receivers = found.sorted { $0.name < $1.name }
                self.browsing = found.isEmpty
                self.autoConnectIfNeeded()
            }
        }
        discovery = watcher
        var watched = interfaceName
        watcher.start(interfaceName: watched)
        browsing = true
        browseTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self else { return }
                self.autoConnectIfNeeded()
                if self.interfaceName != watched { watched = self.interfaceName; watcher.start(interfaceName: watched) }
                if !self.anyActive {
                    let acc = self.receivers.isEmpty ? await Task.detached { AccessoryCheck.current() }.value : AccessoryState.allowed
                    if acc != self.accessories, case .blocked(let port) = acc {
                        SenderLog.write("accessories: \(port) waits for approval, no Thunderbolt (Allow accessories to connect)")
                    }
                    self.accessories = acc
                }
                try? await Task.sleep(nanoseconds: 3_000_000_000)
            }
        }
    }

    static func id(of r: DiscoveredReceiver) -> String { r.txt["id"] ?? r.endpoint.debugDescription }

    /// A receiver that is already paired, free, not connected here, not disconnected by hand since the app started and not failed
    /// (a failure, a pairing problem or a `bye` from the iMac needs the user). Several iMacs connect one after another.
    func autoConnectIfNeeded() {
        guard autoConnect, Date().timeIntervalSince(lastAutoAttempt) > 5, PrivacyPermission.screenRecordingAllowed,
              let r = receivers.first(where: { r in
                  guard !r.busy, let id = r.txt["id"] else { return false }
                  return !suppressedIDs.contains(id) && PeerStore.psk(for: id) != nil && !sessions.contains { $0.id == id }
              }) else { return }
        if let gate = mayStartSession, !gate(false) { return }
        lastAutoAttempt = Date()
        SenderLog.write("auto-connect to \(r.name)")
        connect(r, byUser: false)
    }

    func connect(_ r: DiscoveredReceiver, byUser: Bool = true) {
        let id = Self.id(of: r)
        if byUser { suppressedIDs.remove(id) }   // only a manual connect lifts the block
        start(id: id, name: r.name, endpoint: r.endpoint, videoPort: r.videoPort, audioPort: r.audioPort, byUser: byUser)
    }

    private func start(id: String, name: String, endpoint: NWEndpoint, videoPort: UInt16, audioPort: UInt16, byUser: Bool = true) {
        let s: SessionModel
        if let e = sessions.first(where: { $0.id == id }) {
            if e.isActive { return }
        }
        if let gate = mayStartSession, !gate(byUser) { return }
        if let e = sessions.first(where: { $0.id == id }) {
            s = e
        } else {
            s = SessionModel(id: id, name: name, app: self)
            sessions.append(s)
        }
        s.controller.interfaceName = interfaceName.isEmpty ? nil : interfaceName
        Task { await s.controller.connect(to: endpoint, videoPort: videoPort, audioPort: audioPort, label: name) }
    }

    /// A session just to exchange files: the iMac stays out of full screen.
    func connectFilesOnly(_ r: DiscoveredReceiver) {
        let id = Self.id(of: r)
        suppressedIDs.remove(id)
        if sessions.first(where: { $0.id == id })?.isActive == true { return }
        if let gate = mayStartSession, !gate(true) { return }
        let s: SessionModel
        if let e = sessions.first(where: { $0.id == id }) { s = e } else { s = SessionModel(id: id, name: r.name, app: self); sessions.append(s) }
        s.controller.interfaceName = interfaceName.isEmpty ? nil : interfaceName
        Task { await s.controller.connectFilesOnly(to: r.endpoint, label: r.name) }
    }

    func chooseFilesFolder() { FilesSettings.chooseFolder(); filesFolderName = FilesSettings.folder.path }
    func useDefaultFilesFolder() { FilesSettings.folder = FilesSettings.defaultFolder; filesFolderName = FilesSettings.folder.path }

    /// Development: connect to `host`, `host:port`, `[v6]:port` or a bare IPv6 address (video = control port + 1).
    func connectManual() {
        let t = manualHost.trimmingCharacters(in: .whitespaces)
        var host = t, port = PL.portControl
        if t.hasPrefix("["), let close = t.firstIndex(of: "]") {
            host = String(t[t.index(after: t.startIndex)..<close])
            if let c = t[close...].firstIndex(of: ":") { port = UInt16(t[t.index(after: c)...]) ?? port }
        } else if t.filter({ $0 == ":" }).count == 1, let c = t.firstIndex(of: ":") {
            host = String(t[..<c]); port = UInt16(t[t.index(after: c)...]) ?? port
        }
        let ep = NWEndpoint.hostPort(host: NWEndpoint.Host(host), port: NWEndpoint.Port(rawValue: port)!)
        start(id: "manual:\(host):\(port)", name: host, endpoint: ep, videoPort: port + 1, audioPort: port + 2)
    }

    func disconnect(_ s: SessionModel) {
        if s.id.hasPrefix("manual:") == false { suppressedIDs.insert(s.id) }
        s.cancelPairing()
        Task { await s.controller.disconnect(); if case .failed = s.state { sessionEnded(s) } }
    }
    /// Removes a failed session so the receiver shows in the list again.
    func dismiss(_ s: SessionModel) { sessionEnded(s) }
}

// MARK: views

public struct MenuView: View {
    @EnvironmentObject var model: AppModel
    @State private var advanced = false
    public init() {}

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(AppInfo.name).font(.headline)
                Spacer()
                StatusDot(state: model.overall)
            }
            if let b = model.panelBanner { b }
            content
            if let s = model.panelSection { s }
            Divider()
            FilesSection()
            Divider()
            DisclosureGroup("Advanced", isExpanded: $advanced) {
                VStack(alignment: .leading, spacing: 6) {
                    LabeledContent("Interface") {
                        TextField("bridge0", text: $model.interfaceName).textFieldStyle(.roundedBorder).frame(width: 140)
                    }
                    HStack {
                        TextField("host[:port] (development)", text: $model.manualHost).textFieldStyle(.roundedBorder)
                        Button("Connect") { model.connectManual() }.disabled(model.manualHost.isEmpty)
                    }
                }
                .padding(.top, 4)
            }
            .font(.callout)
            Divider()
            PanelFooter(actions)
            DonationNote()
        }
        .padding(14)
        .frame(width: 380)
    }

    private var actions: [PanelAction] {
        var a = [PanelAction("Settings", symbol: "gearshape", help: "Open Settings") { model.openSetup?() }]
        if let x = model.appAction { a.append(PanelAction(x.title, symbol: x.symbol, help: x.title, run: x.run)) }
        a.append(PanelAction("Quit", symbol: "power", help: "Quit \(AppInfo.name)") { NSApp.terminate(nil) })
        return a
    }

    @ViewBuilder var content: some View {
        if !PrivacyPermission.screenRecordingAllowed {
            VStack(alignment: .leading, spacing: 6) {
                Text("Screen Recording is not allowed yet, so this Mac cannot send its picture.")
                    .font(.callout).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
                Button("Fix in Settings…") { model.openSetup?() }.panelSmallButton()
            }
        }
        ForEach(model.sessions) { SessionCard(session: $0) }
        ReceiverList()
    }
}

struct SessionCard: View {
    @EnvironmentObject var model: AppModel
    @ObservedObject var session: SessionModel
    var body: some View {
        switch session.state {
        case .idle:
            EmptyView()
        case .failed(let msg):
            VStack(alignment: .leading, spacing: 6) {
                Text("\(session.name): \(msg)").font(.caption).foregroundStyle(.red).lineLimit(4)
                Button("Dismiss") { model.dismiss(session) }.panelSmallButton()
            }
        case .connecting(let name):
            HStack(spacing: 8) { ProgressView().controlSize(.small); Text("Connecting to \(name)…") }
            Button("Cancel") { model.disconnect(session) }
        case .pairing(let name):
            PairingView(session: session, receiver: name)
        case .streaming(let name, let w, let h, let hz):
            StreamingCard(session: session, receiver: name, w: w, h: h, hz: hz)
        case .filesOnly(let name):
            FilesOnlyCard(session: session, receiver: name)
        }
    }
}

struct StatusDot: View {
    let state: SenderController.State
    var body: some View {
        let (color, label): (Color, String) = {
            switch state {
            case .streaming: return (.green, "Connected")
            case .filesOnly: return (.blue, "Files only")
            case .connecting, .pairing: return (.orange, "Connecting")
            case .failed: return (.red, "Error")
            case .idle: return (.secondary, "Not connected")
            }
        }()
        return HStack(spacing: 5) {
            Circle().fill(color).frame(width: 8, height: 8)
            Text(label).font(.caption).foregroundStyle(.secondary)
        }
    }
}

struct ReceiverList: View {
    @EnvironmentObject var model: AppModel
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("Receivers").font(.subheadline).foregroundStyle(.secondary)
                Spacer()
                if model.browsing { ProgressView().controlSize(.mini) }
            }
            Toggle("Connect automatically", isOn: $model.autoConnect).toggleStyle(.checkbox).font(.caption)
            if model.receivers.isEmpty {
                if case .blocked = model.accessories {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("macOS is blocking the Thunderbolt cable. Set \"Allow accessories to connect\" to \"Always\", then replug the cable.")
                            .font(.caption).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
                        Button("Open Privacy & Security…") { NSWorkspace.shared.open(AccessoryCheck.settingsURL) }
                            .panelSmallButton()
                    }
                } else {
                    Text("No iMac found. Connect the Thunderbolt cable and start the receiver.")
                        .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }
            ForEach(model.receivers.filter { r in !model.sessions.contains { $0.id == AppModel.id(of: r) } }, id: \.endpoint.debugDescription) { r in
                HStack {
                    Image(systemName: "display").foregroundStyle(.secondary)
                    VStack(alignment: .leading) {
                        Text(r.name)
                        Text("\(r.txt["w"] ?? "?")×\(r.txt["h"] ?? "?") @ \(r.txt["hz"] ?? "?") Hz")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer()
                    if model.filesEnabled {
                        Button("Files only") { model.connectFilesOnly(r) }.disabled(r.busy)
                            .help("Exchange files without using the iMac as a display")
                    }
                    Button(r.busy ? "Busy" : "Connect") { model.connect(r) }.disabled(r.busy)
                }
                .padding(8)
                .background(RoundedRectangle(cornerRadius: 8).fill(Color.secondary.opacity(0.08)))
            }
        }
    }
}

struct PairingView: View {
    @ObservedObject var session: SessionModel
    let receiver: String
    @FocusState private var focused: Bool
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Pair with \(receiver)").font(.subheadline.weight(.semibold))
            Text("Type the 6-digit code shown on the iMac.").font(.caption).foregroundStyle(.secondary)
            TextField("000000", text: $session.code)
                .font(.system(size: 28, weight: .semibold, design: .monospaced))
                .multilineTextAlignment(.center)
                .textFieldStyle(.roundedBorder)
                .focused($focused)
                .onSubmit { if session.code.filter(\.isNumber).count == 6 { session.submitCode() } }
            HStack {
                Button("Cancel") { session.cancelPairing() }
                Spacer()
                Button("Pair") { session.submitCode() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(session.code.filter(\.isNumber).count != 6)
            }
        }
        .onAppear { focused = true }
    }
}

struct StreamingCard: View {
    @EnvironmentObject var app: AppModel
    @ObservedObject var session: SessionModel
    let receiver: String, w: Int, h: Int, hz: Int
    var stats: StreamStats? { session.stats }

    func pct(_ a: [Double], _ p: Double) -> String {
        guard !a.isEmpty else { return "–" }
        let s = a.sorted(); return String(format: "%.0f", s[min(s.count - 1, Int(Double(s.count - 1) * p))])
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Image(systemName: "laptopcomputer").font(.title2)
                Rectangle().fill(.green).frame(height: 3).clipShape(Capsule())
                Image(systemName: "display").font(.title2)
            }
            .foregroundStyle(.primary)
            VStack(alignment: .leading, spacing: 2) {
                Text(receiver).font(.subheadline.weight(.semibold))
                Text(verbatim: "\(w)×\(h) @ \(hz) Hz · Thunderbolt").font(.caption).foregroundStyle(.secondary)
            }
            HStack(spacing: 8) {
                // The display refreshes at a steady rate; "updates" only counts frames whose content changed,
                // so it is low on a static screen by design.
                Badge(title: "refresh", value: session.refreshHz.map { String(format: "%.0f Hz", $0) } ?? "\(hz) Hz")
                Badge(title: "updates/s", value: stats.map { "\($0.sent)" } ?? "–")
                Badge(title: "latency", value: session.lastLatencyMs.map { LatencyFrames.text(ms: $0) } ?? "–")
                if SenderDebug.enabled {   // debug mode only: the measured milliseconds
                    Badge(title: "latency ms", value: session.lastLatencyMs.map { String(format: "%.1f ms", $0) } ?? "–")
                }
                Badge(title: "link", value: stats.map { String(format: "%.1f Gb/s", Double($0.bytes) * 8 / 1e9) } ?? "–")
            }
            DisplaySetup(session: session)
            if session.brightnessSupported {
                ControlSlider(symbol: "sun.max", value: $session.brightness) { session.brightnessChanged(final: $0) }
            }
            if session.volumeSupported { HStack(spacing: 6) {
                Button { session.muted.toggle(); session.volumeChanged(final: true) } label: {
                    Image(systemName: session.muted ? "speaker.slash" : "speaker.wave.2").frame(width: 18)
                }.buttonStyle(.plain)
                Slider(value: $session.volume, in: 0...1) { editing in session.volumeChanged(final: !editing) }
                    .onChange(of: session.volume) { _ in session.volumeChanged() }
            } }
            if session.inputOffered { RemoteInputRow(session: session) }
            if session.filesRunning { FilesProgress(status: session.files) }
            Button(role: .destructive) { app.disconnect(session) } label: { Text("Disconnect").frame(maxWidth: .infinity) }
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.secondary.opacity(0.08)))
    }
}

/// Keyboard and mouse of the iMac controlling this Mac: the switch, the Accessibility permission and the live indicator.
struct RemoteInputRow: View {
    @ObservedObject var session: SessionModel
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Toggle("Use the iMac's keyboard and mouse", isOn: $session.allowRemoteInput).toggleStyle(.checkbox).font(.caption)
            if session.allowRemoteInput, session.inputBlocked == "accessibility" {
                Text("macOS needs your permission: Privacy & Security > Accessibility > \(AppInfo.name).")
                    .font(.caption).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
                Button("Grant access…") {
                    if !InputInjector.requestTrust() { NSWorkspace.shared.open(InputInjector.settingsURL) }
                }.panelSmallButton()
            } else if session.inputActive {
                Label("The iMac's keyboard and mouse are controlling this Mac", systemImage: "keyboard")
                    .font(.caption).foregroundStyle(.green).fixedSize(horizontal: false, vertical: true)
            } else if session.allowRemoteInput {
                Text("On the iMac, press Ctrl+Alt+Shift+Esc to take control.")
                    .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// Resolution and position of the iMac display, remembered per receiver.
struct DisplaySetup: View {
    @ObservedObject var session: SessionModel
    private func row(_ label: String, @ViewBuilder _ control: () -> some View) -> some View {
        HStack(spacing: 8) {
            Text(label).frame(width: 64, alignment: .leading)
            control()
            Spacer(minLength: 0)
        }
    }
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Group {
                row("Resolution") {
                    Picker("Resolution", selection: Binding(get: { session.modeID }, set: { session.chooseMode($0) })) {
                        ForEach(session.modeOptions) { o in Text(o.label).tag(o.id) }
                    }
                }
                row("Position") {
                    Picker("Position", selection: Binding(get: { session.arrangement }, set: { session.chooseArrangement($0) })) {
                        ForEach(DisplayArrangement.allCases) { a in Text(a.label).tag(a) }
                    }
                }
                row("") { Button("Displays Settings…") { session.controller.openDisplaySettings() }.panelSmallButton() }
            }
            .labelsHidden()
            .controlSize(.small)
        }
        .font(.callout)
        .pickerStyle(.menu)
    }
}

struct ControlSlider: View {
    let symbol: String
    @Binding var value: Double
    let changed: (Bool) -> Void
    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: symbol).frame(width: 18).foregroundStyle(.secondary)
            Slider(value: $value, in: 0...1) { editing in changed(!editing) }
                .onChange(of: value) { _ in changed(false) }
        }
    }
}

struct Badge: View {
    let title: String, value: String
    var body: some View {
        VStack(spacing: 1) {
            Text(value).font(.system(.callout, design: .rounded).weight(.semibold)).monospacedDigit()
            Text(title).font(.caption2).foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 6)
        .background(RoundedRectangle(cornerRadius: 6).fill(Color.secondary.opacity(0.1)))
    }
}

// MARK: file exchange

/// The global file exchange switch and the drop folder.
struct FilesSection: View {
    @EnvironmentObject var model: AppModel
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Toggle("File exchange", isOn: $model.filesEnabled).toggleStyle(.checkbox)
            if model.filesEnabled {
                Text("Files you drop in the Panelin5K Drop folder appear in the iMac's, and the other way round.")
                    .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                HStack {
                    Button("Show drop folder") { FilesSettings.showFolder() }.panelSmallButton()
                    Button("Change…") { model.chooseFilesFolder() }.panelSmallButton()
                    if !FilesSettings.isDefaultFolder { Button("Default") { model.useDefaultFilesFolder() }.panelSmallButton() }
                }
            }
        }
        .font(.callout)
    }
}

/// A session that only exchanges files.
struct FilesOnlyCard: View {
    @EnvironmentObject var app: AppModel
    @ObservedObject var session: SessionModel
    let receiver: String
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Image(systemName: "laptopcomputer").font(.title2)
                Rectangle().fill(.blue).frame(height: 3).clipShape(Capsule())
                Image(systemName: "folder").font(.title2)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text(receiver).font(.subheadline.weight(.semibold))
                Text("Files only · the iMac keeps its own screen").font(.caption).foregroundStyle(.secondary)
            }
            FilesProgress(status: session.files)
            Button("Show drop folder") { FilesSettings.showFolder() }.panelSmallButton()
            Button(role: .destructive) { app.disconnect(session) } label: { Text("Disconnect").frame(maxWidth: .infinity) }
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: 10).fill(Color.secondary.opacity(0.08)))
    }
}
