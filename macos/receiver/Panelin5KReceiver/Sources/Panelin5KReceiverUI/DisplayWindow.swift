// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The receiver window: the Metal layer filling one screen, with SwiftUI on top for the idle screen, the
// full-screen pairing code, the stats overlay (O) and the control strip (top edge or F1), like linux/receiver.
// Default: its own full-screen Space (swipe between this Mac's desktop and the sender's screen, the macOS
// counterpart of the Omarchy workspace); "cover" mode: a borderless window over the whole screen.
import AppKit
import Combine
import Panelin5KReceiverCore
import SwiftUI

final class CanvasView: NSView {
    var onMouse: ((NSPoint) -> Void)?
    init(layer metal: CAMetalLayer) {
        super.init(frame: .zero)
        layer = metal
        wantsLayer = true
        layerContentsRedrawPolicy = .never
    }
    required init?(coder: NSCoder) { nil }
    override var acceptsFirstResponder: Bool { true }
    override func updateTrackingAreas() {
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseMoved, .activeAlways, .inVisibleRect], owner: self))
    }
    override func mouseMoved(with e: NSEvent) { onMouse?(convert(e.locationInWindow, from: nil)) }
    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        layer?.contentsScale = window?.backingScaleFactor ?? 2
    }
}

/// The receiver window. Full screen is left only when the user asks for it explicitly (the green button, the View
/// menu, Ctrl+Cmd+F); Esc never takes it out, so the keyboard-and-mouse chord (Ctrl+Option+Shift+Esc) cannot either.
final class DisplayWindow: NSWindow {
    /// When the user last toggled full screen with a control (button or menu item).
    private(set) var userToggleAt: Date?

    override func toggleFullScreen(_ sender: Any?) {
        if sender is NSControl || sender is NSMenuItem {
            userToggleAt = Date()
            ReceiverLog.write("window: full screen toggled by the user (\(type(of: sender!)))")
        }
        super.toggleFullScreen(sender)
    }

    override func cancelOperation(_ sender: Any?) {
        if styleMask.contains(.fullScreen) { return }   // Esc: never leave full screen
        super.cancelOperation(sender)
    }

    /// The last explicit toggle was a moment ago (the exit it started is the one that just ended).
    var userAskedRecently: Bool { userToggleAt.map { Date().timeIntervalSince($0) < 5 } ?? false }
}

@MainActor
final class DisplayWindowController: NSObject, NSWindowDelegate {
    private(set) var window: NSWindow?
    private var hideCursorTimer: Timer?
    private var lastMove = Date()
    private weak var model: ReceiverModel?
    private var overlayWatch: AnyCancellable?
    /// The window should be in its own full-screen Space (not cover mode, not the windowed development mode).
    private var wantsFullScreen = false
    private var fullScreenTransition = false

    var isVisible: Bool { window?.isVisible ?? false }

    /// `reveal: true` is for something the user should see now (a computer pairs or connects, "Show Mac Screen"): the
    /// window comes to the front and macOS switches to its Space. `reveal: false` only keeps an existing window
    /// right (screen or cover mode changed): it never activates the app or changes the Space, so the user can
    /// swipe or Ctrl+arrow to another Space and work on this Mac as usual.
    func show(on screen: NSScreen, canvas: MetalCanvas, model: ReceiverModel, cover: Bool, windowed: Bool = false, reveal: Bool = true) {
        self.model = model
        if let w = window, w.screen == screen, w.isVisible {
            if reveal { w.makeKeyAndOrderFront(nil); NSApp.activate(ignoringOtherApps: true) }
            return
        }
        // Another Space is in front and nothing asked for attention: do not pull the user back. The window is
        // created at the next reveal.
        if !reveal, let w = window, !w.isOnActiveSpace { close(); return }
        close()
        let style: NSWindow.StyleMask = cover ? [.borderless] : [.titled, .closable, .resizable, .fullSizeContentView]
        // Windowed (development): a quarter-size window, the canvas scaled into it.
        let rect = windowed ? NSRect(x: screen.frame.midX - screen.frame.width / 4, y: screen.frame.midY - screen.frame.height / 4,
                                     width: screen.frame.width / 2, height: screen.frame.height / 2) : screen.frame
        let w = DisplayWindow(contentRect: rect, styleMask: windowed ? [.titled, .closable, .resizable] : style, backing: .buffered, defer: false, screen: screen)
        w.title = "Panelin5K"
        w.isReleasedWhenClosed = false
        w.backgroundColor = .black
        w.titlebarAppearsTransparent = true
        w.titleVisibility = .hidden
        w.collectionBehavior = cover ? [.canJoinAllSpaces, .stationary] : [.fullScreenPrimary, .managed]
        if cover && !windowed { w.level = .mainMenu + 1 }
        w.delegate = self

        let root = NSView(frame: NSRect(origin: .zero, size: rect.size))
        root.autoresizingMask = [.width, .height]
        let cv = CanvasView(layer: canvas.layer)
        cv.frame = root.bounds; cv.autoresizingMask = [.width, .height]
        cv.onMouse = { [weak self] p in self?.mouseMoved(p, height: cv.bounds.height) }
        root.addSubview(cv)
        let overlay = NSHostingView(rootView: ScreenOverlay().environmentObject(model))
        overlay.frame = root.bounds; overlay.autoresizingMask = [.width, .height]
        root.addSubview(overlay)
        // while streaming with nothing on top, take the SwiftUI view out of the layer tree, so the window
        // server can show the Metal layer directly instead of compositing it (a frame of latency).
        let update = { [weak overlay, weak model] in
            guard let overlay, let model else { return }
            var streaming = false
            if case .connected = model.status.state { streaming = true }
            let hide = streaming && !model.overlay && !model.stripVisible
            if overlay.isHidden != hide { overlay.isHidden = hide }
        }
        overlayWatch = model.objectWillChange.receive(on: DispatchQueue.main).sink { _ in update() }
        update()
        w.contentView = root
        w.setFrame(rect, display: true)
        w.makeKeyAndOrderFront(nil)
        w.makeFirstResponder(cv)
        NSApp.activate(ignoringOtherApps: true)
        window = w
        wantsFullScreen = !cover && !windowed
        DispatchQueue.main.async { [weak self] in self?.ensureFullScreen() }
        hideCursorTimer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.cursorTick() }
        }
    }

    func close() {
        hideCursorTimer?.invalidate(); hideCursorTimer = nil
        overlayWatch = nil
        if let w = window { w.delegate = nil; w.orderOut(nil); w.close() }
        window = nil
    }

    /// Puts the window into its full-screen Space if it should be there and is not (or is not on its way there).
    /// `toggleFullScreen` toggles, so it is only ever called from here, after checking.
    func ensureFullScreen() {
        guard wantsFullScreen, let w = window, w.isVisible, !fullScreenTransition, !w.styleMask.contains(.fullScreen) else { return }
        ReceiverLog.write("window: entering full screen")
        w.toggleFullScreen(nil)
    }

    func windowWillEnterFullScreen(_ notification: Notification) { fullScreenTransition = true }
    func windowDidEnterFullScreen(_ notification: Notification) { fullScreenTransition = false }
    func windowDidFailToEnterFullScreen(_ window: NSWindow) { fullScreenTransition = false; ReceiverLog.write("window: could not enter full screen") }
    func windowWillExitFullScreen(_ notification: Notification) { fullScreenTransition = true }
    func windowDidExitFullScreen(_ notification: Notification) {
        fullScreenTransition = false
        // The receiver is a window only when the user explicitly asked for one; anything else that took it out of
        // full screen (Esc handling in AppKit, the input chord) is undone at once.
        if let w = window as? DisplayWindow, w.userAskedRecently {
            ReceiverLog.write("window: left full screen (asked for by the user)")
            return
        }
        ReceiverLog.write("window: left full screen without being asked; going back")
        DispatchQueue.main.async { [weak self] in self?.ensureFullScreen() }
    }

    private func mouseMoved(_ p: NSPoint, height: CGFloat) {
        lastMove = Date()
        // The counterpart of setHiddenUntilMouseMoves(true) in cursorTick. Not NSCursor.unhide(): unbalanced unhide
        // calls on every move would cancel the hide() the input forwarder relies on.
        NSCursor.setHiddenUntilMouseMoves(false)
        guard let m = model else { return }
        if p.y >= height - 6 { m.showStrip(sticky: false) }
        else if m.stripVisible, !m.stripSticky, p.y < height - 64 { m.stripHideSoon() }
    }

    private func cursorTick() {
        guard let w = window, w.isKeyWindow, let m = model, !m.stripVisible, !m.isForwardingInput else { return }
        if Date().timeIntervalSince(lastMove) > 2.5 { NSCursor.setHiddenUntilMouseMoves(true) }
    }

    func windowWillClose(_ notification: Notification) { hideCursorTimer?.invalidate(); window = nil; fullScreenTransition = false }
}

// MARK: SwiftUI screens

struct ScreenOverlay: View {
    @EnvironmentObject var model: ReceiverModel

    var body: some View {
        GeometryReader { g in
            ZStack(alignment: .top) {
                switch model.status.state {
                case .pairing(let sender, let code):
                    PairingScreen(sender: sender, code: code, height: g.size.height)
                case .connected:
                    if model.overlay { StatsOverlay().padding(24).frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading) }
                default:
                    IdleScreen(height: g.size.height)
                }
                if model.stripVisible { ControlStrip().transition(.move(edge: .top)) }
            }
            .animation(.easeOut(duration: 0.18), value: model.stripVisible)
        }
        .ignoresSafeArea()
    }
}

struct IdleScreen: View {
    @EnvironmentObject var model: ReceiverModel
    let height: CGFloat
    var body: some View {
        ZStack {
            Color.black
            VStack(spacing: height * 0.02) {
                Image(systemName: "display").font(.system(size: height * 0.08, weight: .thin)).foregroundStyle(.white.opacity(0.5))
                Text(model.name).font(.system(size: height * 0.035, weight: .semibold)).foregroundStyle(.white.opacity(0.85))
                Text(model.status.state == .off ? "Receiving is off" : "Waiting for a Mac")
                    .font(.system(size: height * 0.022)).foregroundStyle(.white.opacity(0.6))
                Text(model.status.linkHint ?? "Connect a Thunderbolt cable and choose this Mac in Panelin5K on the other Mac.")
                    .font(.system(size: height * 0.016)).foregroundStyle(.white.opacity(0.4))
                    .multilineTextAlignment(.center).frame(maxWidth: height * 1.2)
            }
        }
    }
}

struct PairingScreen: View {
    let sender: String, code: String, height: CGFloat
    var body: some View {
        ZStack {
            Color.black
            VStack(spacing: height * 0.03) {
                Text("Pairing with \(sender)").font(.system(size: height * 0.035, weight: .medium)).foregroundStyle(.white.opacity(0.8))
                Text(code.map(String.init).joined(separator: " "))
                    .font(.system(size: height * 0.22, weight: .bold, design: .monospaced)).foregroundStyle(.white)
                    .minimumScaleFactor(0.3).lineLimit(1)
                Text("Type this code on the Mac to connect it.").font(.system(size: height * 0.022)).foregroundStyle(.white.opacity(0.6))
            }
            .padding(height * 0.05)
        }
    }
}

struct StatsOverlay: View {
    @EnvironmentObject var model: ReceiverModel
    var body: some View {
        let s = model.status.stats, a = model.status.audio
        VStack(alignment: .leading, spacing: 4) {
            Text(String(format: "DISPLAY %.2f HZ   UPDATES %.1f/S   APPLIED %.1f/S", s.refreshHz, s.updatesPerS, s.appliedFps))
            Text(String(format: "RECV→PRESENT %.1f / %.1f MS (P50/P95)   %.2f GBIT/S", s.p50, s.p95, s.gbitS))
            Text("APPLIED \(s.totalApplied)  PRESENTED \(s.totalPresented)  SUPERSEDED \(s.totalSuperseded)  LATE \(s.totalLate)")
            Text(String(format: "AUDIO DELAY ~%.0f MS (QUEUE %.0f)  UNDERRUNS %llu  DROPS %llu  GAPS %llu", a.delayMs, a.queueMs, a.underruns, a.drops, a.gaps))
            Text(String(format: "GPU %.2f MS   SESSION %.0f S (ACTIVE %.0f S)", model.gpuMs, s.sessionS, s.activeS))
        }
        .font(.system(size: 15, weight: .medium, design: .monospaced))
        .foregroundStyle(.white)
        .padding(12)
        .background(.black.opacity(0.6), in: RoundedRectangle(cornerRadius: 8))
    }
}

struct ControlStrip: View {
    @EnvironmentObject var model: ReceiverModel
    var body: some View {
        HStack(spacing: 14) {
            Circle().fill(model.stateColor).frame(width: 9, height: 9)
            Text(model.statusLine).lineLimit(1)
            Spacer()
            Button(model.overlay ? "Hide Stats" : "Show Stats") { model.overlay.toggle() }
            if case .connected = model.status.state, model.status.inputAllowed {
                Button(model.controlEnabled ? "Keyboard & Mouse: On" : "Keyboard & Mouse: Off") { model.controlEnabled.toggle() }
                    .help("Ctrl+Option+Shift+Esc")
            }
            if case .connected = model.status.state { Button("Disconnect") { model.disconnect() } }
            Button("Show Desktop") { model.hideWindow() }
            Button("Hide") { model.hideStrip() }
        }
        .font(.system(size: 13))
        .padding(.horizontal, 16).padding(.vertical, 9)
        .background(.regularMaterial)
        .onHover { model.stripHover($0) }
    }
}
