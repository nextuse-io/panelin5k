// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Injects the receiver's keyboard and mouse (PROTOCOL.md §5.5) into this Mac with CGEvent.
// Needs the Accessibility permission. Keys arrive as USB HID usages and are mapped to macOS virtual key
// codes, which name physical keys, so the Mac's own keyboard layout decides what is typed.
import ApplicationServices
import AppKit
import Foundation
import Panelin5KProtocol

public final class InputInjector {
    public let displayID: CGDirectDisplayID
    private let q = DispatchQueue(label: "panelin5k.input", qos: .userInteractive)
    private let source = CGEventSource(stateID: .combinedSessionState)

    // q only
    private var enabled = false
    private var active = false
    private var pressedKeys = Set<CGKeyCode>()
    private var pressedModifiers = Set<CGKeyCode>()
    private var pressedMedia = Set<Int>()
    private var buttons = Set<Int>()
    private var last = CGPoint.zero
    private var click = (button: 0, count: 0, at: CGPoint.zero, time: TimeInterval(0))
    private var scrollRemainder = (x: 0.0, y: 0.0)

    /// The receiver started or stopped forwarding (for an indicator in the panel).
    public var onActive: ((Bool) -> Void)?

    public init(displayID: CGDirectDisplayID) {
        self.displayID = displayID
        source?.localEventsSuppressionInterval = 0
    }

    public static var trusted: Bool { AXIsProcessTrusted() }
    /// Shows the system prompt that leads to Privacy & Security > Accessibility. An entry that does not apply to
    /// this build (see PrivacyPermission) is removed first.
    @discardableResult
    public static func requestTrust() -> Bool {
        if trusted { return true }
        PrivacyPermission.accessibility.reset()
        return AXIsProcessTrustedWithOptions(["AXTrustedCheckOptionPrompt": true] as CFDictionary)
    }
    public static let settingsURL = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")!

    /// Whether events are injected at all (permission granted and allowed by the user). Turning it off releases everything.
    public func setEnabled(_ on: Bool) {
        q.async { [self] in
            enabled = on
            if !on { releaseAllLocked() }
        }
    }

    public func releaseAll() { q.async { [self] in releaseAllLocked() } }

    /// Handles one `input_*` control message.
    public func handle(type: String, json: Data) {
        q.async { [self] in
            switch type {
            case "input_active":
                guard let m = try? ControlFrame.decode(InputActive.self, json) else { return }
                if !m.on { releaseAllLocked() }
                if active != m.on { active = m.on; let a = m.on; DispatchQueue.main.async { self.onActive?(a) } }
            case "input_release": releaseAllLocked()
            case "input_ptr":
                guard enabled, let m = try? ControlFrame.decode(InputPtr.self, json) else { return }
                movePointer(x: m.x, y: m.y)
            case "input_rel":
                guard enabled, let m = try? ControlFrame.decode(InputRel.self, json) else { return }
                moveRelative(dx: m.dx, dy: m.dy)
            case "input_btn":
                guard enabled, let m = try? ControlFrame.decode(InputBtn.self, json) else { return }
                button(m.b, down: m.d)
            case "input_scroll":
                guard enabled, let m = try? ControlFrame.decode(InputScroll.self, json) else { return }
                scroll(dx: m.dx, dy: m.dy)
            case "input_key":
                guard enabled, let m = try? ControlFrame.decode(InputKey.self, json) else { return }
                key(usage: m.u, page: m.p, down: m.d)
            default: break
            }
        }
    }

    // MARK: pointer

    private func point(x: Int, y: Int) -> CGPoint {
        let b = CGDisplayBounds(displayID)
        return CGPoint(x: b.minX + Double(min(max(x, 0), 65535)) / 65535 * (b.width - 1),
                       y: b.minY + Double(min(max(y, 0), 65535)) / 65535 * (b.height - 1))
    }

    private func mouseType(_ b: Int, down: Bool?) -> (CGEventType, CGMouseButton) {
        switch (b, down) {
        case (1, true): return (.leftMouseDown, .left)
        case (1, false): return (.leftMouseUp, .left)
        case (1, nil): return (.leftMouseDragged, .left)
        case (2, true): return (.rightMouseDown, .right)
        case (2, false): return (.rightMouseUp, .right)
        case (2, nil): return (.rightMouseDragged, .right)
        case (_, true): return (.otherMouseDown, .center)
        case (_, false): return (.otherMouseUp, .center)
        default: return (.otherMouseDragged, .center)
        }
    }

    private func movePointer(x: Int, y: Int) {
        let p = point(x: x, y: y)
        let held = buttons.min()
        let (type, btn) = held.map { mouseType($0, down: nil) } ?? (.mouseMoved, .left)
        guard let e = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: p, mouseButton: btn) else { return }
        e.setIntegerValueField(.mouseEventDeltaX, value: Int64((p.x - last.x).rounded()))
        e.setIntegerValueField(.mouseEventDeltaY, value: Int64((p.y - last.y).rounded()))
        last = p
        e.flags = currentFlags()
        e.post(tap: .cghidEventTap)
    }

    private var relRemainder = (x: 0.0, y: 0.0)

    /// Moves from where the cursor is now, so the pointer can leave the virtual display and travel across every
    /// screen of this Mac, like the trackpad. Deltas are fractions of the virtual display, so the speed matches
    /// the absolute mapping.
    private func moveRelative(dx: Int, dy: Int) {
        let b = CGDisplayBounds(displayID)
        relRemainder.x += Double(dx) / 65535 * b.width
        relRemainder.y += Double(dy) / 65535 * b.height
        let mx = relRemainder.x.rounded(.towardZero), my = relRemainder.y.rounded(.towardZero)
        guard mx != 0 || my != 0 else { return }
        relRemainder.x -= mx; relRemainder.y -= my
        let cur = CGEvent(source: nil)?.location ?? last
        let p = clampToDisplays(from: cur, to: CGPoint(x: cur.x + mx, y: cur.y + my))
        // Warping moves the cursor across display edges reliably; a posted move alone sticks at the edge of a screen.
        CGWarpMouseCursorPosition(p)
        let held = buttons.min()
        let (type, btn) = held.map { mouseType($0, down: nil) } ?? (.mouseMoved, .left)
        guard let e = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: p, mouseButton: btn) else { return }
        e.setIntegerValueField(.mouseEventDeltaX, value: Int64(mx))
        e.setIntegerValueField(.mouseEventDeltaY, value: Int64(my))
        last = p
        e.flags = currentFlags()
        e.post(tap: .cghidEventTap)
    }

    /// The target if it lies on a display; else slide along the edge; else stay on the display it is on.
    private func clampToDisplays(from cur: CGPoint, to t: CGPoint) -> CGPoint {
        var ids = [CGDirectDisplayID](repeating: 0, count: 16)
        var n: UInt32 = 0
        CGGetActiveDisplayList(16, &ids, &n)
        let rects = ids.prefix(Int(n)).map { CGDisplayBounds($0) }
        func inside(_ p: CGPoint) -> Bool { rects.contains { $0.contains(p) } }
        if inside(t) { return t }
        let sx = CGPoint(x: t.x, y: cur.y), sy = CGPoint(x: cur.x, y: t.y)
        if inside(sx) { return sx }
        if inside(sy) { return sy }
        guard let r = rects.first(where: { $0.contains(cur) }) ?? rects.first else { return t }
        return CGPoint(x: min(max(t.x, r.minX), r.maxX - 1), y: min(max(t.y, r.minY), r.maxY - 1))
    }

    private func button(_ b: Int, down: Bool) {
        guard (1...5).contains(b), buttons.contains(b) != down else { return }
        let (type, btn) = mouseType(b, down: down)
        guard let e = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: last, mouseButton: btn) else { return }
        if b > 2 { e.setIntegerValueField(.mouseEventButtonNumber, value: Int64(b == 3 ? 2 : b - 1)) }
        if down {
            buttons.insert(b)
            let now = ProcessInfo.processInfo.systemUptime
            let near = hypot(last.x - click.at.x, last.y - click.at.y) < 5
            click = (b, click.button == b && near && now - click.time < NSEvent.doubleClickInterval ? click.count + 1 : 1, last, now)
        } else { buttons.remove(b) }
        e.setIntegerValueField(.mouseEventClickState, value: Int64(click.count))
        e.flags = currentFlags()
        e.post(tap: .cghidEventTap)
    }

    /// 1/120 notch units; a notch is about 40 px. CGEvent wheel values are positive for up and for left.
    private func scroll(dx: Int, dy: Int) {
        scrollRemainder.x += Double(dx) / 120 * 40
        scrollRemainder.y += Double(dy) / 120 * 40
        let px = Int32(scrollRemainder.x.rounded(.towardZero)), py = Int32(scrollRemainder.y.rounded(.towardZero))
        guard px != 0 || py != 0 else { return }
        scrollRemainder.x -= Double(px); scrollRemainder.y -= Double(py)
        guard let e = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2, wheel1: -py, wheel2: -px, wheel3: 0) else { return }
        e.flags = currentFlags()
        e.post(tap: .cghidEventTap)
    }

    // MARK: keyboard

    private func currentFlags() -> CGEventFlags {
        var f = CGEventFlags()
        for k in pressedModifiers {
            switch k {
            case 56, 60: f.insert(.maskShift)
            case 59, 62: f.insert(.maskControl)
            case 58, 61: f.insert(.maskAlternate)
            case 55, 54: f.insert(.maskCommand)
            default: break
            }
        }
        return f
    }

    private func key(usage: Int, page: Int, down: Bool) {
        if page == 12 { return media(usage: usage, down: down) }
        guard page == 7, let vk = Self.macKey(forHID: usage) else { return }
        let isModifier = (0xE0...0xE7).contains(usage)
        if isModifier { if down { pressedModifiers.insert(vk) } else { pressedModifiers.remove(vk) } }
        else { if down { pressedKeys.insert(vk) } else { pressedKeys.remove(vk) } }
        post(vk, down: down, modifier: isModifier)
        if !isModifier {
            if down { startRepeat(vk) } else if repeatKey == vk { stopRepeat() }
        }
    }

    // Like a USB keyboard, the receiver sends only press and release. macOS creates key repeat in its HID
    // driver, which injected events bypass, so the last held key is repeated here with the Mac's own
    // "Delay until repeat" and "Key repeat rate".
    private var repeatTimer: DispatchSourceTimer?
    private var repeatKey: CGKeyCode?

    private func startRepeat(_ vk: CGKeyCode) {
        stopRepeat()
        let delay = max(NSEvent.keyRepeatDelay, 0.1), interval = max(NSEvent.keyRepeatInterval, 0.015)
        let t = DispatchSource.makeTimerSource(queue: q)
        t.schedule(deadline: .now() + delay, repeating: interval, leeway: .milliseconds(2))
        t.setEventHandler { [weak self] in
            guard let self, self.enabled, self.pressedKeys.contains(vk) else { self?.stopRepeat(); return }
            self.post(vk, down: true, modifier: false, autorepeat: true)
        }
        repeatKey = vk
        repeatTimer = t
        t.resume()
    }

    private func stopRepeat() {
        repeatTimer?.cancel()
        repeatTimer = nil
        repeatKey = nil
    }

    private func post(_ vk: CGKeyCode, down: Bool, modifier: Bool, autorepeat: Bool = false) {
        guard let e = CGEvent(keyboardEventSource: source, virtualKey: vk, keyDown: down) else { return }
        if modifier { e.type = .flagsChanged }
        if autorepeat { e.setIntegerValueField(.keyboardEventAutorepeat, value: 1) }
        e.flags = currentFlags()
        e.post(tap: .cghidEventTap)
    }

    /// Consumer page: volume, mute and transport keys travel as system-defined events.
    private func media(usage: Int, down: Bool) {
        let code: Int
        switch usage {
        case 0xE9: code = 0     // volume up
        case 0xEA: code = 1     // volume down
        case 0xE2: code = 7     // mute
        case 0xCD: code = 16    // play/pause
        case 0xB5: code = 17    // next
        case 0xB6: code = 18    // previous
        case 0x6F: code = 2     // brightness up
        case 0x70: code = 3     // brightness down
        default: return
        }
        if down { pressedMedia.insert(code) } else { pressedMedia.remove(code) }
        let data1 = (code << 16) | ((down ? 0xA : 0xB) << 8)
        NSEvent.otherEvent(with: .systemDefined, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
                           context: nil, subtype: 8, data1: data1, data2: -1)?.cgEvent?.post(tap: .cghidEventTap)
    }

    private func releaseAllLocked() {
        stopRepeat()
        for vk in pressedKeys { post(vk, down: false, modifier: false) }
        pressedKeys.removeAll()
        for vk in pressedModifiers { pressedModifiers.remove(vk); post(vk, down: false, modifier: true) }
        for code in pressedMedia { media(usage: Self.mediaUsage(code), down: false) }
        pressedMedia.removeAll()
        for b in buttons { button(b, down: false) }
        scrollRemainder = (0, 0)
    }

    private static func mediaUsage(_ code: Int) -> Int {
        [0: 0xE9, 1: 0xEA, 7: 0xE2, 16: 0xCD, 17: 0xB5, 18: 0xB6, 2: 0x6F, 3: 0x70][code] ?? 0
    }

    /// USB HID keyboard usage (page 7) to a macOS virtual key code (kVK_*); the table is shared with the receiver.
    static func macKey(forHID u: Int) -> CGKeyCode? { HIDKeys.hidToMac[u] }
}
