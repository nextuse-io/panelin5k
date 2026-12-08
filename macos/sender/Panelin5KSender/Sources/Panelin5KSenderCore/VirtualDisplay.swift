// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Virtual display. Wraps the private CGVirtualDisplay API.
// Findings from capture measurements:
//   - register LOGICAL modes with hiDPI=1; a logical w×h mode gets a 2w×2h px HiDPI mode (and a 1× twin);
//   - "more space" HiDPI modes (2880×1620, 3200×1800 for a 5K panel) need maxPixels above the panel size
//     (their backing is 5760×3240 / 6400×3600); capture still delivers panel-sized frames (scaled);
//   - modes only appear while the NSApplication event loop runs, so creation happens inside a running app.
import AppKit
import CGVirtualDisplayPrivate

/// A user-facing resolution choice for the receiver's panel.
public struct DisplayModeOption: Hashable, Identifiable {
    public enum Kind: String { case retina, moreSpace, native }
    public let kind: Kind
    public let pointWidth: Int, pointHeight: Int      // "looks like"
    public let pixelWidth: Int, pixelHeight: Int      // backing store
    public var id: String { "\(pointWidth)x\(pointHeight)@\(pixelWidth)x\(pixelHeight)" }
    public var label: String {
        switch kind {
        case .retina: return "Default (sharpest): looks like \(pointWidth)×\(pointHeight)"
        case .moreSpace: return "More space: looks like \(pointWidth)×\(pointHeight)"
        case .native: return "Native 1×: \(pointWidth)×\(pointHeight) (tiny text)"
        }
    }
}

/// Where the receiver's display sits relative to the Mac's main display.
public enum DisplayArrangement: String, CaseIterable, Identifiable {
    case right, left, above, below, mirror
    public var id: String { rawValue }
    public var label: String {
        switch self {
        case .right: return "Right of this Mac's display"
        case .left: return "Left of this Mac's display"
        case .above: return "Above this Mac's display"
        case .below: return "Below this Mac's display"
        case .mirror: return "Mirror this Mac's display"
        }
    }
}

@MainActor
public final class VirtualDisplay {
    public let displayID: CGDirectDisplayID
    /// Panel size (what is captured and sent), e.g. 5120×2880.
    public let pixelWidth: Int, pixelHeight: Int
    private let display: CGVirtualDisplay

    public struct Failure: Error, CustomStringConvertible { public let description: String }

    /// Logical sizes registered for a panel: the Retina default plus two "more space" steps (12.5 %, 25 %).
    nonisolated static func logicalModes(pixelWidth w: Int, pixelHeight h: Int) -> [(Int, Int)] {
        let base = (w / 2, h / 2)
        func scaled(_ f: Double) -> (Int, Int) { (Int(Double(base.0) * f) & ~1, Int(Double(base.1) * f) & ~1) }
        return [base, scaled(1.125), scaled(1.25)]
    }

    /// Refresh rate of the mode in use, as macOS reports it (0 if unknown).
    public var currentRefreshHz: Double { CGDisplayCopyDisplayMode(displayID)?.refreshRate ?? 0 }

    /// Creates the display and selects `preferred` (default: Retina). Requires a running NSApplication.
    public static func create(name: String, pixelWidth: Int, pixelHeight: Int, refreshRate: Double,
                              ppi: Double, serial: UInt32, preferred: String? = nil) async throws -> VirtualDisplay {
        let modes = logicalModes(pixelWidth: pixelWidth, pixelHeight: pixelHeight)
        let maxLogical = modes.map(\.0).max()!, maxLogicalH = modes.map(\.1).max()!
        let d = CGVirtualDisplayDescriptor()
        d.queue = .main
        d.name = name
        d.maxPixelsWide = UInt32(maxLogical * 2)
        d.maxPixelsHigh = UInt32(maxLogicalH * 2)
        d.sizeInMillimeters = CGSize(width: Double(pixelWidth) / ppi * 25.4, height: Double(pixelHeight) / ppi * 25.4)
        // Display P3: the DCI-P3 primaries (SMPTE RP 431-2) with the D65 white point (CIE 15).
        d.redPrimary = CGPoint(x: 0.680, y: 0.320)
        d.greenPrimary = CGPoint(x: 0.265, y: 0.690)
        d.bluePrimary = CGPoint(x: 0.150, y: 0.060)
        d.whitePoint = CGPoint(x: 0.3127, y: 0.3290)
        d.vendorID = 0x504C          // "PL"
        d.productID = 0x5000
        d.serialNum = serial
        d.terminationHandler = { NSLog("Panelin5K: virtual display terminated by WindowServer") }
        guard let vd = CGVirtualDisplay(descriptor: d) else { throw Failure(description: "CGVirtualDisplay init failed") }
        let s = CGVirtualDisplaySettings()
        s.hiDPI = 1
        s.modes = modes.map { CGVirtualDisplayMode(width: UInt32($0.0), height: UInt32($0.1), refreshRate: refreshRate) }
        guard vd.apply(s), vd.displayID != kCGNullDirectDisplay else { throw Failure(description: "applySettings failed") }

        let v = VirtualDisplay(display: vd, id: vd.displayID, w: pixelWidth, h: pixelHeight)
        for _ in 0..<100 {   // up to 5 s for WindowServer to publish the modes
            let opts = v.options()
            if let want = opts.first(where: { $0.id == preferred }) ?? opts.first(where: { $0.kind == .retina }), v.select(want) {
                return v
            }
            try await Task.sleep(nanoseconds: 50_000_000)
        }
        throw Failure(description: "HiDPI \(pixelWidth)x\(pixelHeight) mode did not appear (is the NSApplication event loop running?)")
    }

    /// Display serial derived from the receiver id (FNV-1a). macOS remembers arrangement, resolution and
    /// colour settings per vendor/product/serial, so this must be identical on every connection.
    /// (Swift's `hashValue` is randomised per process and must not be used here.)
    public nonisolated static func stableSerial(for receiverID: String) -> UInt32 {
        var h: UInt32 = 2166136261
        for b in receiverID.lowercased().utf8 { h = (h ^ UInt32(b)) &* 16777619 }
        return h == 0 ? 1 : h
    }

    private init(display: CGVirtualDisplay, id: CGDirectDisplayID, w: Int, h: Int) {
        self.display = display; displayID = id; pixelWidth = w; pixelHeight = h
    }

    /// The NSScreen of this display, once AppKit knows about it.
    public var screen: NSScreen? {
        NSScreen.screens.first { ($0.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value == displayID }
    }

    private func cgModes() -> [CGDisplayMode] {
        let opts = [kCGDisplayShowDuplicateLowResolutionModes: kCFBooleanTrue] as CFDictionary
        return (CGDisplayCopyAllDisplayModes(displayID, opts) as? [CGDisplayMode]) ?? []
    }

    /// The resolution choices offered to the user, in order.
    public func options() -> [DisplayModeOption] {
        let all = cgModes()
        var out: [DisplayModeOption] = []
        for (i, m) in Self.logicalModes(pixelWidth: pixelWidth, pixelHeight: pixelHeight).enumerated()
        where all.contains(where: { $0.width == m.0 && $0.height == m.1 && $0.pixelWidth == m.0 * 2 }) {
            out.append(DisplayModeOption(kind: i == 0 ? .retina : .moreSpace, pointWidth: m.0, pointHeight: m.1,
                                         pixelWidth: m.0 * 2, pixelHeight: m.1 * 2))
        }
        if all.contains(where: { $0.width == pixelWidth && $0.pixelWidth == pixelWidth }) {
            out.append(DisplayModeOption(kind: .native, pointWidth: pixelWidth, pointHeight: pixelHeight,
                                         pixelWidth: pixelWidth, pixelHeight: pixelHeight))
        }
        return out
    }

    /// The option currently active, if it is one of ours.
    public var current: DisplayModeOption? {
        guard let m = CGDisplayCopyDisplayMode(displayID) else { return nil }
        return options().first { $0.pointWidth == m.width && $0.pointHeight == m.height && $0.pixelWidth == m.pixelWidth }
    }

    /// True when the backing store equals the captured panel size (ScreenCaptureKit dirty rects then map 1:1).
    public var backingMatchesPanel: Bool { current.map { $0.pixelWidth == pixelWidth } ?? true }

    @discardableResult
    public func select(_ o: DisplayModeOption) -> Bool {
        guard let m = cgModes().first(where: { $0.width == o.pointWidth && $0.height == o.pointHeight && $0.pixelWidth == o.pixelWidth }) else { return false }
        return CGDisplaySetDisplayMode(displayID, m, nil) == .success
    }

    /// Places this display relative to the main display, or mirrors the main display.
    @discardableResult
    public func arrange(_ a: DisplayArrangement) -> Bool {
        let main = CGMainDisplayID()
        guard main != displayID else { return false }
        var cfg: CGDisplayConfigRef?
        guard CGBeginDisplayConfiguration(&cfg) == .success, let cfg else { return false }
        if a == .mirror {
            CGConfigureDisplayMirrorOfDisplay(cfg, displayID, main)
        } else {
            CGConfigureDisplayMirrorOfDisplay(cfg, displayID, kCGNullDirectDisplay)
            let mb = CGDisplayBounds(main), vb = CGDisplayBounds(displayID)
            let (x, y): (Double, Double) = {
                switch a {
                case .right: return (mb.maxX, mb.minY)
                case .left: return (mb.minX - vb.width, mb.minY)
                case .above: return (mb.minX + (mb.width - vb.width) / 2, mb.minY - vb.height)
                case .below: return (mb.minX + (mb.width - vb.width) / 2, mb.maxY)
                case .mirror: return (0, 0)
                }
            }()
            CGConfigureDisplayOrigin(cfg, displayID, Int32(x.rounded()), Int32(y.rounded()))
        }
        return CGCompleteDisplayConfiguration(cfg, .permanently) == .success
    }

    /// Opens System Settings → Displays (macOS has no deep link to the arrangement sheet itself).
    public static func openDisplaySettings() {
        if let u = URL(string: "x-apple.systempreferences:com.apple.Displays-Settings.extension") { NSWorkspace.shared.open(u) }
    }
}
