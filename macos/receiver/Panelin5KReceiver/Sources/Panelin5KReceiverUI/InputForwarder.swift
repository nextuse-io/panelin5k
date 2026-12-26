// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The iMac's keyboard and mouse drive the sender (PROTOCOL.md §5.5), the macOS counterpart of
// linux/receiver's forwarding. While control is on, the sender accepts input and the receiver window is the
// key window, every key, button, move and scroll in that window goes to the sender instead of this Mac: the local
// cursor hides (the sender draws its own into the picture). Ctrl+Option+Shift+Esc switches control on and off.
// Pointer: when the sender understands relative motion (`input_state` rel, the macOS sender does), the local cursor
// is locked in place and only the motion is sent (`input_rel`), so the pointer can leave the sender's virtual
// display and reach its other screens; otherwise absolute positions on the canvas.
// Leaving the window (Cmd+Tab, another Space, the session ending) releases everything on the sender.
// Keyboard: while forwarding, a keyboard event tap takes the keys before macOS acts on its own shortcuts, so every
// shortcut (Cmd+Space, Cmd+Tab, Cmd+Q, …) goes to the system on the screen. Only Ctrl+Left and Ctrl+Right stay here
// (KeyRouting): they switch this Mac's Spaces. The tap needs Accessibility; without it, keys come from the window as
// before and macOS keeps the shortcuts it handles before an app sees them (Spotlight, Cmd+Tab, Mission Control).
// Not forwarded: the media keys (the iMac's volume and brightness already sync with the sender).
import AppKit
import Panelin5KProtocol
import Panelin5KReceiverCore

@MainActor
final class InputForwarder {
    /// Sends one input message to the sender (dropped by the server unless the sender accepts input).
    private let send: (any Encodable) -> Void
    /// The receiver window and whether forwarding is wanted right now (control on, connected, sender accepts).
    private let window: () -> NSWindow?
    private let wanted: () -> Bool
    /// The sender understands `input_rel`.
    private let relative: () -> Bool
    /// The release chord was pressed.
    private let toggle: () -> Void
    private(set) var active = false
    private var monitor: Any?
    /// The keyboard tap while forwarding (nil without Accessibility), and the keys it left to this Mac.
    private var tap: CFMachPort?
    private var tapSource: CFRunLoopSource?
    private var localKeys = Set<UInt16>()
    /// Asked macOS for Accessibility once in this run.
    private static var askedTrust = false
    private var observers: [NSObjectProtocol] = []
    private var pressedKeys = Set<UInt16>()
    private var pressedButtons = Set<Int>()
    private var pendingPtr: (x: Int, y: Int)?
    private var lastPtrSent = 0.0
    private var flushScheduled = false
    private var cursorHidden = false
    private var scrollRemainder = (x: 0.0, y: 0.0)
    /// Relative mode for this stretch of forwarding (cursor locked), and the motion not sent yet (1/65535 units).
    private var rel = false
    private var relRemainder = (x: 0.0, y: 0.0)
    private var pendingRel = (x: 0.0, y: 0.0)
    /// At most one pointer message per 4 ms (PROTOCOL.md §5.5).
    static let pointerInterval = 0.004

    init(send: @escaping (any Encodable) -> Void, window: @escaping () -> NSWindow?, wanted: @escaping () -> Bool,
         relative: @escaping () -> Bool, toggle: @escaping () -> Void) {
        self.send = send; self.window = window; self.wanted = wanted; self.relative = relative; self.toggle = toggle
        let mask: NSEvent.EventTypeMask = [.keyDown, .keyUp, .flagsChanged, .mouseMoved, .scrollWheel,
                                           .leftMouseDown, .leftMouseUp, .leftMouseDragged,
                                           .rightMouseDown, .rightMouseUp, .rightMouseDragged,
                                           .otherMouseDown, .otherMouseUp, .otherMouseDragged]
        monitor = NSEvent.addLocalMonitorForEvents(matching: mask) { [weak self] e in
            MainActor.assumeIsolated { self?.handle(e) ?? e }
        }
        let nc = NotificationCenter.default
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification,
                     NSApplication.didBecomeActiveNotification, NSApplication.didResignActiveNotification] {
            observers.append(nc.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.update() }
            })
        }
    }

    /// Starts or stops forwarding to match the state; call whenever it may have changed.
    func update() {
        let w = window()
        let want = wanted() && NSApp.isActive && (w?.isKeyWindow ?? false) && (w?.isVisible ?? false)
        if want && !active { begin() } else if !want && active { end() }
        if !active, cursorHidden, !wanted() { showCursor() }   // hidden by the chord, but forwarding never started
    }

    private func begin() {
        active = true
        pressedKeys = []; pressedButtons = []; scrollRemainder = (0, 0)
        // Hide this Mac's pointer first (the sender draws its own into the picture). CGDisplayHideCursor keeps its own
        // count, so nothing else in the app that shows or hides the cursor can undo it while forwarding.
        hideCursor()
        localKeys = []
        startTap()
        send(InputActive(on: true))
        if let w = window() { pointer(w.mouseLocationOutsideOfEventStream, in: w, now: true) }   // one absolute first
        rel = relative()
        relRemainder = (0, 0); pendingRel = (0, 0)
        if rel, let w = window() {
            // Park the hidden cursor in the middle of the window, so clicks land here, and freeze it there:
            // the mouse still reports its motion.
            let c = w.convertPoint(toScreen: NSPoint(x: w.frame.width / 2, y: w.frame.height / 2))
            let top = NSScreen.screens.first?.frame.maxY ?? 0
            CGWarpMouseCursorPosition(CGPoint(x: c.x, y: top - c.y))
            CGAssociateMouseAndMouseCursorPosition(0)
        }
        ReceiverLog.write("keyboard and mouse: forwarding to the Mac")
    }

    private func end() {
        flushPointer()
        active = false
        stopTap()
        pressedKeys = []; pressedButtons = []
        send(InputRelease())
        send(InputActive(on: false))
        if rel { CGAssociateMouseAndMouseCursorPosition(1); rel = false }
        showCursor()
        ReceiverLog.write("keyboard and mouse: back to this Mac")
    }

    private func hideCursor() {
        guard !cursorHidden else { return }
        cursorHidden = true
        NSCursor.setHiddenUntilMouseMoves(false)
        CGDisplayHideCursor(CGMainDisplayID())
    }

    private func showCursor() {
        guard cursorHidden else { return }
        cursorHidden = false
        CGDisplayShowCursor(CGMainDisplayID())
    }

    // MARK: events

    private func handle(_ e: NSEvent) -> NSEvent? {
        guard let w = window(), e.window === w else { return e }
        // The chord works whether or not control is on (like linux/receiver).
        if e.type == .keyDown, e.keyCode == 53 {
            let f = e.modifierFlags.intersection(.deviceIndependentFlagsMask)
            if f.contains([.control, .option, .shift]), !f.contains(.command) {
                if !e.isARepeat {
                    toggle(); update()
                    // Control was switched on but cannot start yet (the window is not key, or the sender has not
                    // said it accepts input): still take the pointer away right now, as the chord asks.
                    if !active, wanted() { hideCursor() } else if !active { showCursor() }
                }
                return nil
            }
        }
        guard active else { return e }
        // The tap has already sent the keys; what still arrives here is what it left to this Mac.
        if tap != nil, [.keyDown, .keyUp, .flagsChanged].contains(e.type) { return e }
        switch e.type {
        case .keyDown:
            if e.isARepeat { return nil }            // the sender repeats by itself
            key(e.keyCode, down: true)
        case .keyUp:
            key(e.keyCode, down: false)
        case .flagsChanged:
            modifier(e.keyCode, flags: e.modifierFlags.rawValue)
        case .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged:
            if rel { motion(e, in: w) } else { pointer(e.locationInWindow, in: w, now: false) }
        case .leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp, .otherMouseDown, .otherMouseUp:
            if rel { flushPointer() } else { pointer(e.locationInWindow, in: w, now: true) }
            button(e)
        case .scrollWheel:
            scroll(e)
        default:
            return e
        }
        return nil
    }

    /// Sends the key; false if it was not sent (no HID usage, or released but pressed before control began).
    @discardableResult
    private func key(_ code: UInt16, down: Bool) -> Bool {
        guard let u = HIDKeys.macToHID[code] else { return false }
        if down { pressedKeys.insert(code) } else if pressedKeys.remove(code) == nil { return false }
        flushPointer()
        send(InputKey(u: u, p: HIDKeys.pageKeyboard, d: down))
        return true
    }

    /// Modifiers arrive as flagsChanged; the device-dependent bits tell left from right and up from down.
    private func modifier(_ code: UInt16, flags: UInt) {
        if code == 57 {   // Caps Lock: one press per change
            key(code, down: true); key(code, down: false); return
        }
        guard let bit = HIDKeys.modifierBits[code] else { return }
        let down = flags & bit != 0
        if down != pressedKeys.contains(code) { key(code, down: down) }
    }

    // MARK: keyboard tap

    private func startTap() {
        guard tap == nil else { return }
        let mask = (1 << CGEventType.keyDown.rawValue) | (1 << CGEventType.keyUp.rawValue)
            | (1 << CGEventType.flagsChanged.rawValue)
        guard let t = CGEvent.tapCreate(tap: .cgSessionEventTap, place: .headInsertEventTap, options: .defaultTap,
                                        eventsOfInterest: CGEventMask(mask), callback: inputForwarderTap,
                                        userInfo: Unmanaged.passUnretained(self).toOpaque()) else {
            ReceiverLog.write("keyboard: no Accessibility permission, so this Mac keeps its own shortcuts (Cmd+Space, Cmd+Tab)")
            if !Self.askedTrust {
                Self.askedTrust = true
                _ = AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
            }
            return
        }
        let src = CFMachPortCreateRunLoopSource(nil, t, 0)
        CFRunLoopAddSource(CFRunLoopGetMain(), src, .commonModes)
        tap = t; tapSource = src
    }

    private func stopTap() {
        guard let t = tap else { return }
        CGEvent.tapEnable(tap: t, enable: false)
        if let s = tapSource { CFRunLoopRemoveSource(CFRunLoopGetMain(), s, .commonModes) }
        CFMachPortInvalidate(t)
        tap = nil; tapSource = nil
    }

    /// One keyboard event from the tap: nil swallows it (sent to the sender), the event itself leaves it to this Mac.
    fileprivate func tapped(_ type: CGEventType, _ ev: CGEvent) -> Unmanaged<CGEvent>? {
        let pass = Unmanaged.passUnretained(ev)
        if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
            if let tap { CGEvent.tapEnable(tap: tap, enable: true) }
            return pass
        }
        guard active else { return pass }
        let code = UInt16(truncatingIfNeeded: ev.getIntegerValueField(.keyboardEventKeycode))
        let f = ev.flags
        switch type {
        case .flagsChanged:
            modifier(code, flags: UInt(f.rawValue))
            return pass                       // a modifier alone does nothing here, and Ctrl must count for Ctrl+arrow
        case .keyDown:
            if code == 53, f.contains([.maskControl, .maskAlternate, .maskShift]), !f.contains(.maskCommand) {
                // The release chord: switch control off after this event (it ends the tap).
                if ev.getIntegerValueField(.keyboardEventAutorepeat) == 0 {
                    DispatchQueue.main.async { [weak self] in self?.toggle(); self?.update() }
                }
                return nil
            }
            if KeyRouting.staysLocal(keyCode: code, control: f.contains(.maskControl),
                                     command: f.contains(.maskCommand), option: f.contains(.maskAlternate)) {
                localKeys.insert(code)
                return pass
            }
            if ev.getIntegerValueField(.keyboardEventAutorepeat) != 0 {   // the sender repeats by itself
                return pressedKeys.contains(code) ? nil : pass
            }
            return key(code, down: true) ? nil : pass
        case .keyUp:
            if localKeys.remove(code) != nil { return pass }
            if code == 53, !pressedKeys.contains(code) { return nil }      // the chord's Esc
            return key(code, down: false) ? nil : pass
        default:
            return pass
        }
    }

    private func button(_ e: NSEvent) {
        let b: Int
        switch e.type {
        case .leftMouseDown, .leftMouseUp: b = 1
        case .rightMouseDown, .rightMouseUp: b = 2
        default:
            switch e.buttonNumber { case 2: b = 3; case 3: b = 4; case 4: b = 5; default: return }
        }
        let down = [.leftMouseDown, .rightMouseDown, .otherMouseDown].contains(e.type)
        if down { pressedButtons.insert(b) } else if pressedButtons.remove(b) == nil { return }
        send(InputBtn(b: b, d: down))
    }

    /// AppKit deltas move the content (positive y: towards the top, with this Mac's natural-scrolling setting
    /// applied); the protocol counts 1/120 notch, positive = scroll down. Trackpad pixels: 3 units each (the sender
    /// turns 120 units into 40 px).
    private func scroll(_ e: NSEvent) {
        let scale = e.hasPreciseScrollingDeltas ? 3.0 : 120.0
        scrollRemainder.x -= e.scrollingDeltaX * scale
        scrollRemainder.y -= e.scrollingDeltaY * scale
        let dx = Int(scrollRemainder.x.rounded(.towardZero)), dy = Int(scrollRemainder.y.rounded(.towardZero))
        guard dx != 0 || dy != 0 else { return }
        scrollRemainder.x -= Double(dx); scrollRemainder.y -= Double(dy)
        flushPointer()
        send(InputScroll(dx: dx, dy: dy))
    }

    // MARK: pointer

    /// Window point to 0...65535 across the canvas (the window's content is the canvas, top-left origin).
    private func pointer(_ p: NSPoint, in w: NSWindow, now: Bool) {
        guard let v = w.contentView, v.bounds.width > 0, v.bounds.height > 0 else { return }
        let q = v.convert(p, from: nil)
        func norm(_ a: Double, _ size: Double) -> Int { Int((min(max(a / size, 0), 1) * 65535).rounded()) }
        pendingPtr = (norm(q.x, v.bounds.width), norm(v.bounds.height - q.y, v.bounds.height))
        let t = CACurrentMediaTime()
        if now || t - lastPtrSent >= Self.pointerInterval { flushPointer(); return }
        if !flushScheduled {
            flushScheduled = true
            DispatchQueue.main.asyncAfter(deadline: .now() + Self.pointerInterval - (t - lastPtrSent)) { [weak self] in
                MainActor.assumeIsolated { self?.flushScheduled = false; self?.flushPointer() }
            }
        }
    }

    /// Relative mode: the mouse's motion in points, as a fraction of the canvas, so the speed matches the absolute
    /// mapping (one iMac point moves the sender's cursor by one point of its virtual display).
    private func motion(_ e: NSEvent, in w: NSWindow) {
        guard let v = w.contentView, v.bounds.width > 0, v.bounds.height > 0 else { return }
        relRemainder.x += e.deltaX / v.bounds.width * 65535
        relRemainder.y += e.deltaY / v.bounds.height * 65535      // deltaY is positive downwards
        let dx = relRemainder.x.rounded(.towardZero), dy = relRemainder.y.rounded(.towardZero)
        relRemainder.x -= dx; relRemainder.y -= dy
        pendingRel.x += dx; pendingRel.y += dy
        let t = CACurrentMediaTime()
        if t - lastPtrSent >= Self.pointerInterval { flushPointer(); return }
        if !flushScheduled {
            flushScheduled = true
            DispatchQueue.main.asyncAfter(deadline: .now() + Self.pointerInterval - (t - lastPtrSent)) { [weak self] in
                MainActor.assumeIsolated { self?.flushScheduled = false; self?.flushPointer() }
            }
        }
    }

    private func flushPointer() {
        if pendingRel.x != 0 || pendingRel.y != 0 {
            let d = pendingRel
            pendingRel = (0, 0)
            lastPtrSent = CACurrentMediaTime()
            send(InputRel(dx: Int(d.x), dy: Int(d.y)))
        }
        guard let p = pendingPtr else { return }
        pendingPtr = nil
        lastPtrSent = CACurrentMediaTime()
        send(InputPtr(x: p.x, y: p.y))
    }
}

/// The tap's C callback; it runs on the main run loop, where the tap's source is added.
private func inputForwarderTap(_ proxy: CGEventTapProxy, _ type: CGEventType, _ event: CGEvent,
                               _ info: UnsafeMutableRawPointer?) -> Unmanaged<CGEvent>? {
    guard let info else { return Unmanaged.passUnretained(event) }
    let me = Unmanaged<InputForwarder>.fromOpaque(info).takeUnretainedValue()
    return MainActor.assumeIsolated { me.tapped(type, event) }
}
