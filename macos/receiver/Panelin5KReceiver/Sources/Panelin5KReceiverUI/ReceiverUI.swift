// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Panelin5K receiver for macOS: the menu bar control panel (counterpart of the GTK "Panelin5K Control") plus the
// full-screen receiver window, hosted by Panelin5K.app when the role is Receiver. Settings are UserDefaults; for
// development they can be given on the command line, e.g.  Panelin5KReceiver -bindHost ::1 -advertise NO
// (listen on loopback, no Bonjour).
//   -interface bridge0|any   -name "Studio iMac"   -dumpCanvas /tmp/c.png -dumpAfter 8   -quitAfter 20
//   -windowed YES (a small window instead of full screen)   -sasFile PATH   -supportDir PATH (tests)
import AppKit
import Combine
import IOKit.pwr_mgt
import Metal
import Panelin5KFiles
import Panelin5KProtocol
import Panelin5KPanel
import Panelin5KReceiverCore
import ServiceManagement
import SwiftUI

extension NSScreen {
    var displayID: CGDirectDisplayID { (deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value ?? CGMainDisplayID() }
    var stableID: String {
        guard let u = CGDisplayCreateUUIDFromDisplayID(displayID)?.takeRetainedValue() else { return "\(displayID)" }
        return CFUUIDCreateString(nil, u) as String
    }
}

/// What a build that extends the receiver adds to the panel (ReceiverModel.addOn).
public struct ReceiverAddOn {
    public let ext: ReceiverExtension
    /// Shown below the status, connected or not.
    public let panel: AnyView
    /// Replaces the menu bar icon when not nil.
    public let menuIcon: @MainActor () -> String?
    public let changes: AnyPublisher<Void, Never>
    public init(ext: ReceiverExtension, panel: AnyView, menuIcon: @escaping @MainActor () -> String?, changes: AnyPublisher<Void, Never>) {
        self.ext = ext; self.panel = panel; self.menuIcon = menuIcon; self.changes = changes
    }
}

@MainActor
public final class ReceiverModel: ObservableObject {
    /// Set before the model is created.
    public static var addOn: ReceiverAddOn?
    private var addOnChanges: AnyCancellable?
    @Published var status = ReceiverStatus()
    @Published var overlay = UserDefaults.standard.bool(forKey: "overlay") { didSet { UserDefaults.standard.set(overlay, forKey: "overlay") } }
    @Published var stripVisible = false
    @Published var gpuMs = 0.0
    @Published var receiving = true
    @Published var screenID: String
    @Published var brightness: Double?
    @Published var volume: Double?
    @Published var muted = false
    @Published var loginItem = SMAppService.mainApp.status == .enabled
    @Published var cover = UserDefaults.standard.bool(forKey: "coverScreen")
    /// "Control this Mac": the iMac's keyboard and mouse drive the sender while the receiver window is in front
    ///. On by default; the sender must also allow it.
    @Published var controlEnabled = UserDefaults.standard.object(forKey: "inputControl") as? Bool ?? true {
        didSet {
            UserDefaults.standard.set(controlEnabled, forKey: "inputControl")
            input?.update()
            if controlEnabled { window.ensureFullScreen() }   // the sender's screen fills this one while it is driven
        }
    }
    /// "File exchange" (docs/file-exchange.md): applies from the next connection, like on Linux. Shared with the sender
    /// role's switch (same app, same setting).
    @Published var filesEnabled = FilesSettings.enabled { didSet { FilesSettings.enabled = filesEnabled } }
    @Published var filesFolderPath = FilesSettings.folder.path
    private var input: InputForwarder?
    private var inputWatch: AnyCancellable?
    var isForwardingInput: Bool { input?.active ?? false }
    var stripSticky = false
    let name: String
    /// Opens the app's setup and settings window (set by the app).
    public var openSetup: (() -> Void)?
    public var isConnected: Bool { if case .connected = status.state { return true }; return false }

    private(set) var server: ReceiverServer!
    private(set) var canvas: MetalCanvas!
    private let controls: MacControls
    private let audio = AudioPlayer()
    private let window = DisplayWindowController()
    private var assertion: IOPMAssertionID = 0
    private var stripTimer: Timer?
    private var lastState: ReceiverState = .off
    public private(set) var listening = false

    /// Starts the server (advertising, pairing, sessions). Safe to call more than once.
    public func startListening() {
        guard !listening else { return }
        listening = true
        ReceiverLog.write("listening for senders")
        server.start()
    }
    private var displayInfo: DisplayInfo

    /// `showWindowAtStart: false` (first run, while the setup guide is open): the full-screen window appears only
    /// once a computer pairs or connects. `listen: false` also waits with the server until `startListening()`, so
    /// no sender can pair (and take the screen) before the guide gets to its connection steps.
    public init(showWindowAtStart: Bool = true, listen: Bool = true) {
        let d = UserDefaults.standard
        if let dir = d.string(forKey: "supportDir") { ReceiverPaths.override = URL(fileURLWithPath: dir) }
        let rid: UUID
        if let s = d.string(forKey: "receiverID"), let u = UUID(uuidString: s) { rid = u } else { rid = UUID(); d.set(rid.uuidString, forKey: "receiverID") }
        name = d.string(forKey: "name") ?? "\(Host.current().localizedName ?? "Mac") (Panelin5K)"
        let screen = Self.pickScreen(d.string(forKey: "screen"))
        screenID = screen.stableID
        displayInfo = Self.displayInfo(screen)
        controls = MacControls(displayID: screen.displayID)

        var cfg = ReceiverConfig(receiverID: rid, name: name)
        let iface = d.string(forKey: "interface") ?? "bridge0"
        cfg.interfaceName = iface == "any" ? nil : iface
        cfg.bindHost = d.string(forKey: "bindHost")
        cfg.sasFile = d.string(forKey: "sasFile")
        if d.object(forKey: "advertise") != nil { cfg.advertise = d.bool(forKey: "advertise") }

        let dev = CGDirectDisplayCopyCurrentMetalDevice(screen.displayID) ?? MTLCreateSystemDefaultDevice()!
        guard let c = MetalCanvas(device: dev, display: displayInfo, screenIsP3: screen.canRepresent(.p3)) else { fatalError("Metal is not available") }
        canvas = c
        canvas.startDisplayLink(displayID: screen.displayID)
        server = ReceiverServer(config: cfg, sink: canvas)
        server.controls = controls
        server.ext = Self.addOn?.ext
        addOnChanges = Self.addOn?.changes.sink { [weak self] in self?.objectWillChange.send() }
        server.audioOutput = audio
        server.onStatus = { [weak self] st in self?.statusChanged(st) }
        server.onFilesReceived = { peer, urls in FilesNotifier.arrived(from: peer, urls: urls) }
        ReceiverLog.write("Panelin5K Receiver \(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "dev") as \"\(name)\" on \(screen.localizedName): \(displayInfo.w)x\(displayInfo.h) @ \(displayInfo.hz) Hz, \(displayInfo.ppi) ppi, GPU \(dev.name)")
        if listen { startListening() }

        // While it forwards, the local shortcuts below (o, F1, Esc) stand back: `key` checks `input.active`. Relying on
        // the order of the two monitors did not hold (2026-12-24: typing "youtube" on the iMac's keyboard toggled the
        // stats overlay at every "o" instead of typing it on the Mac).
        input = InputForwarder(
            send: { [weak self] m in self?.server.sendInput(m) },
            window: { [weak self] in self?.window.window },
            wanted: { [weak self] in
                guard let self else { return false }
                return self.isConnected && self.status.inputAllowed && self.controlEnabled
            },
            relative: { [weak self] in self?.status.inputRel ?? false },
            toggle: { [weak self] in self?.controlEnabled.toggle() })
        inputWatch = objectWillChange.receive(on: DispatchQueue.main).sink { [weak self] _ in self?.input?.update() }
        NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] e in self?.key(e) == true ? nil : e }
        NotificationCenter.default.addObserver(forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.screensChanged() }
        }
        Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in MainActor.assumeIsolated { self?.poll() } }
        DispatchQueue.main.async { [weak self] in if showWindowAtStart { self?.showWindow() }; self?.debugHooks() }
    }

    // MARK: screens

    static func pickScreen(_ id: String?) -> NSScreen {
        if let id, let s = NSScreen.screens.first(where: { $0.stableID == id }) { return s }
        return NSScreen.screens.first { $0 != NSScreen.main } ?? NSScreen.main ?? NSScreen.screens[0]
    }

    static func displayInfo(_ s: NSScreen) -> DisplayInfo {
        let scale = s.backingScaleFactor
        let w = Int(s.frame.width * scale) & ~1, h = Int(s.frame.height * scale) & ~1
        let hz = min(60, s.maximumFramesPerSecond > 0 ? s.maximumFramesPerSecond : 60)
        let mm = CGDisplayScreenSize(s.displayID)
        let ppi = mm.width > 0 ? Int((Double(w) / (mm.width / 25.4)).rounded()) : 218
        return DisplayInfo(w: w, h: h, hz: hz, ppi: ppi)
    }

    var screen: NSScreen { Self.pickScreen(screenID) }
    var screens: [NSScreen] { NSScreen.screens }

    func chooseScreen(_ id: String) {
        screenID = id
        UserDefaults.standard.set(id, forKey: "screen")
        applyScreen()
    }

    private func screensChanged() { applyScreen() }

    private func applyScreen() {
        let s = screen
        let info = Self.displayInfo(s)
        controls.displayID = s.displayID
        canvas.startDisplayLink(displayID: s.displayID)
        if info != displayInfo {
            ReceiverLog.write("display is now \(s.localizedName): \(info.w)x\(info.h) @ \(info.hz) Hz; the sender reconnects with the new size")
            displayInfo = info
            canvas.resize(to: info)
            server.dropSession("the receiving display changed")
        } else {
            server.requestFull()
        }
        if window.isVisible { showWindow(reveal: false) }      // a screen change must not pull the user back to this Space
    }

    func setCover(_ on: Bool) {
        cover = on
        UserDefaults.standard.set(on, forKey: "coverScreen")
        if window.isVisible { window.close(); showWindow() }      // the user just clicked the switch in the panel
    }

    // MARK: window

    func showWindow(reveal: Bool = true) { window.show(on: screen, canvas: canvas, model: self, cover: cover, windowed: UserDefaults.standard.bool(forKey: "windowed"), reveal: reveal) }
    func hideWindow() { hideStrip(); window.close() }
    var windowVisible: Bool { window.isVisible }

    func showStrip(sticky: Bool) {
        stripTimer?.invalidate()
        stripSticky = sticky
        stripVisible = true
        if !sticky { stripHideSoon() }
    }
    func stripHideSoon() {
        stripTimer?.invalidate()
        stripTimer = Timer.scheduledTimer(withTimeInterval: 2.5, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { if self?.stripSticky == false { self?.stripVisible = false } }
        }
    }
    func stripHover(_ inside: Bool) { if inside { stripTimer?.invalidate() } else if !stripSticky { stripHideSoon() } }
    func hideStrip() { stripTimer?.invalidate(); stripSticky = false; stripVisible = false }

    private func key(_ e: NSEvent) -> Bool {
        guard e.window === window.window, input?.active != true else { return false }
        switch e.keyCode {
        case 122: if stripVisible && stripSticky { hideStrip() } else { showStrip(sticky: true) }; return true   // F1
        case 53: if stripVisible { hideStrip(); return true }; return false                                       // Esc
        default:
            if e.charactersIgnoringModifiers?.lowercased() == "o", e.modifierFlags.intersection(.deviceIndependentFlagsMask).isEmpty {
                overlay.toggle(); return true
            }
            return false
        }
    }

    // MARK: status

    private func statusChanged(_ st: ReceiverStatus) {
        let was = lastState
        status = st
        lastState = st.state
        switch st.state {
        case .connected:
            if case .connected = was {} else { preventSleep(true); showWindow() }   // like hypr::reveal on Linux
        case .pairing:
            // Once, when pairing starts: this method runs on every status update, and showing the window each time
            // would drag the user back to the sender's Space.
            if case .pairing = was {} else { showWindow() }
        default:
            if case .connected = was { preventSleep(false) }
        }
        receiving = st.state != .off
        // A files-only session is paired and signed in: the pairing code goes away and the screen stays as it was.
        if st.filesOnly != nil, !isConnected, window.isVisible { hideWindow() }
    }

    private func preventSleep(_ on: Bool) {
        if on, assertion == 0 {
            IOPMAssertionCreateWithName(kIOPMAssertionTypePreventUserIdleDisplaySleep as CFString, IOPMAssertionLevel(kIOPMAssertionLevelOn),
                                        "Panelin5K: a Mac is using this display" as CFString, &assertion)
        } else if !on, assertion != 0 {
            IOPMAssertionRelease(assertion); assertion = 0
        }
    }

    private func poll() {
        gpuMs = canvas.lastGPUms
        brightness = controls.brightness
        if let v = controls.volume { volume = v.value; muted = v.muted } else { volume = nil }
        loginItem = SMAppService.mainApp.status == .enabled
    }

    var stateColor: Color {
        if status.filesOnly != nil { return .blue }
        switch status.state {
        case .connected: return .green
        case .pairing: return .orange
        case .waiting: return .gray
        case .off: return .red
        }
    }
    public var menuIcon: String {
        if let i = Self.addOn?.menuIcon() { return i }
        if status.filesOnly != nil { return "folder" }
        switch status.state {
        case .connected: return "display"
        case .pairing: return "number.square"
        case .waiting: return "rectangle.dashed"
        case .off: return "display.slash"
        }
    }
    /// Why the Mac does not take this keyboard and mouse (its `input_state` reason).
    var inputHint: String {
        switch status.inputWhy ?? "" {
        case "accessibility": return "On the Mac: allow Panelin5K under Privacy & Security > Accessibility."
        case "disabled": return "On the Mac: \"Allow remote input\" is off in the Panelin5K menu."
        case "secure": return "The Mac is in secure input (a password field); try again in a moment."
        case "": return "The Mac has not accepted keyboard and mouse yet."
        case let w: return "The Mac does not accept keyboard and mouse (\(w))."
        }
    }

    var statusLine: String {
        if let f = status.filesOnly { return "\(f) · files only" }
        switch status.state {
        case .off: return "Receiving is off"
        case .waiting: return status.listening.hasPrefix("listening") ? "Waiting for a Mac" : status.listening
        case .pairing(let s, _): return "Pairing with \(s)"
        case .connected(let s):
            let x = status.stats
            let line = String(format: "%@ · %.2f Hz · %.0f updates/s · %.0f ms", s, x.refreshHz, x.updatesPerS, x.p50)
            return isForwardingInput ? line + " · keyboard and mouse" : line
        }
    }

    // MARK: actions

    func setReceiving(_ on: Bool) { receiving = on; server.setReceivingAsync(on) }
    func disconnect() { server.disconnect() }
    func forget(_ id: String?) { server.forget(id) }
    func setBrightness(_ v: Double) { brightness = v; controls.setBrightness(v) }
    func setVolume(_ v: Double) { volume = v; controls.setVolume(v, muted: muted) }
    func toggleMute() { muted.toggle(); controls.setVolume(volume ?? 0.5, muted: muted) }
    func showDropFolder() { FilesSettings.showFolder() }
    func chooseFilesFolder() { FilesSettings.chooseFolder(); filesFolderPath = FilesSettings.folder.path }
    func useDefaultFilesFolder() { FilesSettings.folder = FilesSettings.defaultFolder; filesFolderPath = FilesSettings.folder.path }
    func openLog() { NSWorkspace.shared.open(ReceiverLog.url) }
    func setLogin(_ on: Bool) {
        do { if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() } }
        catch { ReceiverLog.write("login item: \(error.localizedDescription)") }
        loginItem = SMAppService.mainApp.status == .enabled
    }

    // MARK: development hooks

    private func debugHooks() {
        let d = UserDefaults.standard
        if let path = d.string(forKey: "dumpCanvas") {
            let after = d.double(forKey: "dumpAfter") > 0 ? d.double(forKey: "dumpAfter") : 8
            DispatchQueue.main.asyncAfter(deadline: .now() + after) { [weak self] in
                self?.canvas.readCanvas { data, w, h in CanvasPNG.write(data, w, h, to: path) }
            }
        }
        if d.double(forKey: "quitAfter") > 0 {
            DispatchQueue.main.asyncAfter(deadline: .now() + d.double(forKey: "quitAfter")) { [weak self] in
                self?.server.disconnect()
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { NSApp.terminate(nil) }
            }
        }
    }
}

enum CanvasPNG {
    /// Writes RGBA8 canvas bytes as a PNG (P3-tagged, like the canvas).
    static func write(_ data: Data, _ w: Int, _ h: Int, to path: String) {
        var d = data
        let img: CGImage? = d.withUnsafeMutableBytes { p in
            CGContext(data: p.baseAddress, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                      space: CGColorSpace(name: CGColorSpace.displayP3)!, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)?.makeImage()
        }
        guard let img, let dst = CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, "public.png" as CFString, 1, nil) else { return }
        CGImageDestinationAddImage(dst, img, nil)
        CGImageDestinationFinalize(dst)
        ReceiverLog.write("canvas written to \(path)")
    }
}

// MARK: control panel (menu bar)

public struct ControlPanel: View {
    @EnvironmentObject var model: ReceiverModel
    public init() {}

    private var actions: [PanelAction] {
        var a: [PanelAction] = []
        if let open = model.openSetup { a.append(PanelAction("Settings", symbol: "gearshape", help: "Open Settings") { open() }) }
        a.append(PanelAction("Log", symbol: "doc.plaintext", help: "Open the log") { model.openLog() })
        a.append(PanelAction("Quit", symbol: "power", help: "Quit \(AppInfo.name)") { NSApp.terminate(nil) })
        return a
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("\(AppInfo.name) Receiver").font(.headline)
                Spacer()
                Circle().fill(model.stateColor).frame(width: 9, height: 9)
            }
            Text(model.statusLine).font(.callout)
            if case .connected = model.status.state {
                let s = model.status.stats
                Text(String(format: "%.2f Gbit/s · p95 %.0f ms · %llu late · audio ~%.0f ms", s.gbitS, s.p95, s.totalLate, model.status.audio.delayMs))
                    .font(.caption).foregroundStyle(.secondary)
                Button(role: .destructive) { model.disconnect() } label: { Text("Disconnect").frame(maxWidth: .infinity) }
            }
            if let a = ReceiverModel.addOn { a.panel }
            if model.status.files != nil || model.status.filesOnly != nil {
                FilesProgress(status: model.status.files)
                if model.status.filesOnly != nil {
                    Button(role: .destructive) { model.disconnect() } label: { Text("Disconnect").frame(maxWidth: .infinity) }
                }
            }
            Divider()
            Toggle("Receiving", isOn: Binding(get: { model.receiving }, set: { model.setReceiving($0) }))
            Toggle("Stats overlay", isOn: $model.overlay)
            Toggle("Control the Mac with this keyboard and mouse", isOn: $model.controlEnabled)
                .help("While the Mac's screen is in front. Ctrl+Option+Shift+Esc switches it on and off.")
            if model.isConnected, model.controlEnabled, !model.status.inputAllowed {
                Text(model.inputHint).font(.caption).foregroundStyle(.secondary)
            }
            VStack(alignment: .leading, spacing: 6) {
                Toggle("File exchange", isOn: $model.filesEnabled)
                    .help("Files you drop in the Panelin5K Drop folder appear on the other computer, and the other way round. Applies from the next connection.")
                if model.filesEnabled {
                    HStack {
                        Button("Show drop folder") { model.showDropFolder() }.panelSmallButton()
                        Button("Change…") { model.chooseFilesFolder() }.panelSmallButton()
                        if model.filesFolderPath != FilesSettings.defaultFolder.path { Button("Default") { model.useDefaultFilesFolder() }.panelSmallButton() }
                    }
                }
            }
            Picker("Display", selection: Binding(get: { model.screenID }, set: { model.chooseScreen($0) })) {
                ForEach(model.screens, id: \.stableID) { s in Text(s.localizedName).tag(s.stableID) }
            }
            Toggle("Cover the screen (no separate Space)", isOn: Binding(get: { model.cover }, set: { model.setCover($0) }))
            Button {
                if model.windowVisible { model.hideWindow() } else { model.showWindow() }
            } label: { Text(model.windowVisible ? "Show Desktop" : "Show Mac Screen").frame(maxWidth: .infinity) }
            if model.brightness != nil || model.volume != nil {
                Divider()
                if let b = model.brightness {
                    HStack { Image(systemName: "sun.max").foregroundStyle(.secondary).frame(width: 18); Slider(value: Binding(get: { b }, set: { model.setBrightness($0) }), in: 0...1) }
                }
                if let v = model.volume {
                    HStack {
                        Button { model.toggleMute() } label: { Image(systemName: model.muted ? "speaker.slash" : "speaker.wave.2").frame(width: 18) }.buttonStyle(.borderless)
                        Slider(value: Binding(get: { v }, set: { model.setVolume($0) }), in: 0...1)
                    }
                }
            }
            Divider()
            Text("Paired computers").font(.subheadline).foregroundStyle(.secondary)
            if model.status.peers.isEmpty {
                Text("None yet. Pair from Panelin5K on the other Mac.").font(.caption).foregroundStyle(.secondary)
            } else {
                ForEach(model.status.peers, id: \.id) { p in
                    HStack {
                        VStack(alignment: .leading) {
                            Text(p.name)
                            if let d = p.lastSeen { Text("last seen \(d.formatted(.relative(presentation: .named)))").font(.caption).foregroundStyle(.secondary) }
                        }
                        Spacer()
                        Button("Forget") { model.forget(p.id) }.panelSmallButton()
                    }
                }
            }
            Divider()
            Text(model.status.listening).font(.caption).foregroundStyle(.secondary).lineLimit(2)
            Toggle("Open at login", isOn: Binding(get: { model.loginItem }, set: { model.setLogin($0) }))
            Divider()
            PanelFooter(actions)
            DonationNote()
        }
        .font(.callout)
        .padding(14)
        .frame(width: 380)
    }
}
