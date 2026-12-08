// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Per-frame payload decision.
// Input: which 64x64 tiles changed. Output: rectangles and a format for each:
//   - small change            -> BGRA rects (lossless; text stays pixel-exact)
//   - large change            -> NV12 rects (4:2:0, lossy)
//   - most of the frame       -> one NV12 FULL frame (10.6 Gbit/s at 60 fps)
//   - nothing changed         -> REFINE: re-send previously lossy tiles as BGRA, within a byte budget
import Panelin5KProtocol

public struct PlannedRect: Equatable {
    public var x, y, w, h: Int
    public var format: RectDesc.Format
    public var byteCount: Int { Int(RectDesc.expectedLen(w: UInt16(w), h: UInt16(h), format: format)) }
}

public struct FramePlan: Equatable {
    public var rects: [PlannedRect]
    public var flags: FrameHeader.Flags
    public var needsNV12: Bool { rects.contains { $0.format == .nv12 } }
    public var byteCount: Int { rects.reduce(0) { $0 + $1.byteCount } }
}

public struct PlannerConfig {
    /// Max BGRA bytes per frame before switching changed tiles to NV12.
    public var bgraBudgetBytes = 4 << 20
    /// Fraction of changed tiles at which a single FULL NV12 frame is sent.
    public var fullThreshold = 0.5
    /// Max BGRA bytes per refinement frame.
    public var refineBudgetBytes = 8 << 20
    public init() {}
}

public final class RectPlanner {
    public let width, height, tile: Int
    public let tilesX, tilesY: Int
    public var config: PlannerConfig
    /// Tiles whose receiver content is currently lossy (NV12) and not yet refined.
    public private(set) var lossy: [Bool]

    public init(width: Int, height: Int, tile: Int = 64, config: PlannerConfig = PlannerConfig()) {
        precondition(width % 2 == 0 && height % 2 == 0 && tile % 2 == 0)
        self.width = width; self.height = height; self.tile = tile; self.config = config
        tilesX = (width + tile - 1) / tile
        tilesY = (height + tile - 1) / tile
        lossy = [Bool](repeating: false, count: tilesX * tilesY)
    }

    public var tileCount: Int { tilesX * tilesY }
    public var hasLossyTiles: Bool { lossy.contains(true) }

    /// Marks tiles intersecting pixel rectangles (e.g. ScreenCaptureKit dirty rects).
    public func candidates(for rects: [(x: Int, y: Int, w: Int, h: Int)]) -> [Bool] {
        var m = [Bool](repeating: false, count: tileCount)
        for r in rects {
            let x0 = max(0, r.x) / tile, y0 = max(0, r.y) / tile
            let x1 = min(width, r.x + r.w), y1 = min(height, r.y + r.h)
            guard x1 > 0, y1 > 0, x1 > r.x, y1 > r.y else { continue }
            for ty in y0...((y1 - 1) / tile) { for tx in x0...((x1 - 1) / tile) { m[ty * tilesX + tx] = true } }
        }
        return m
    }

    /// Plans the frame for `changed` tiles. Returns nil if there is nothing to send.
    public func plan(changed: [Bool], forceFull: Bool = false) -> FramePlan? {
        precondition(changed.count == tileCount)
        if forceFull {
            lossy = [Bool](repeating: true, count: tileCount)
            return FramePlan(rects: [PlannedRect(x: 0, y: 0, w: width, h: height, format: .nv12)], flags: .full)
        }
        let n = changed.lazy.filter { $0 }.count
        if n == 0 { return refinePlan() }

        let bgraBytes = changedBytes(changed, bytesPerPixel: 4)
        if bgraBytes <= config.bgraBudgetBytes {
            for i in 0..<tileCount where changed[i] { lossy[i] = false }
            return FramePlan(rects: mergeTiles(changed, format: .bgra8), flags: [])
        }
        if Double(n) / Double(tileCount) >= config.fullThreshold {
            lossy = [Bool](repeating: true, count: tileCount)
            return FramePlan(rects: [PlannedRect(x: 0, y: 0, w: width, h: height, format: .nv12)], flags: .full)
        }
        for i in 0..<tileCount where changed[i] { lossy[i] = true }
        return FramePlan(rects: mergeTiles(changed, format: .nv12), flags: [])
    }

    /// Lossless refinement of lossy tiles, top to bottom, within the budget.
    func refinePlan() -> FramePlan? {
        guard hasLossyTiles else { return nil }
        var pick = [Bool](repeating: false, count: tileCount)
        var budget = config.refineBudgetBytes
        for i in 0..<tileCount where lossy[i] {
            let b = tileRect(i).w * tileRect(i).h * 4
            if b > budget { break }
            budget -= b
            pick[i] = true
            lossy[i] = false
        }
        return FramePlan(rects: mergeTiles(pick, format: .bgra8), flags: .refine)
    }

    func tileRect(_ i: Int) -> (x: Int, y: Int, w: Int, h: Int) {
        let tx = i % tilesX, ty = i / tilesX
        let x = tx * tile, y = ty * tile
        return (x, y, min(tile, width - x), min(tile, height - y))
    }

    func changedBytes(_ m: [Bool], bytesPerPixel: Int) -> Int {
        var s = 0
        for i in 0..<tileCount where m[i] { let r = tileRect(i); s += r.w * r.h * bytesPerPixel }
        return s
    }

    /// Merges a tile mask into non-overlapping rectangles: horizontal runs per tile row,
    /// extended downward while the run repeats exactly.
    public func mergeTiles(_ m: [Bool], format: RectDesc.Format) -> [PlannedRect] {
        struct Open { var tx0, tx1, ty0, ty1: Int }
        var open: [Int: Open] = [:]   // key: tx0 << 16 | tx1
        var done: [Open] = []
        for ty in 0..<tilesY {
            var runs: [(Int, Int)] = []
            var tx = 0
            while tx < tilesX {
                if m[ty * tilesX + tx] {
                    let s = tx
                    while tx < tilesX && m[ty * tilesX + tx] { tx += 1 }
                    runs.append((s, tx))
                } else { tx += 1 }
            }
            var next: [Int: Open] = [:]
            for (a, b) in runs {
                let k = a << 16 | b
                if var o = open.removeValue(forKey: k) { o.ty1 = ty + 1; next[k] = o }
                else { next[k] = Open(tx0: a, tx1: b, ty0: ty, ty1: ty + 1) }
            }
            done.append(contentsOf: open.values)
            open = next
        }
        done.append(contentsOf: open.values)
        return done
            .map { o in
                let x = o.tx0 * tile, y = o.ty0 * tile
                return PlannedRect(x: x, y: y, w: min(o.tx1 * tile, width) - x, h: min(o.ty1 * tile, height) - y, format: format)
            }
            .sorted { ($0.y, $0.x) < ($1.y, $1.x) }
    }
}
