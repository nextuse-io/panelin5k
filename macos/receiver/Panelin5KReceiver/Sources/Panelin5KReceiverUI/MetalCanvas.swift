// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The Metal display side (counterpart of linux/receiver/src/render): a persistent canvas texture the size of the
// receiving screen; every rect of a frame is drawn into it by one compute kernel (BGRA swizzle, or NV12 -> RGB,
// BT.709 full range, luma per pixel, chroma bilinear at the centre-sited position clamped to the rect, as on
// Linux); the canvas is then drawn to the CAMetalLayer and presented at once (newest wins). Presented
// timestamps (CLOCK_UPTIME_RAW, the protocol clock) become frame_presented; a CVDisplayLink reports vblank.
// Payloads are received straight into shared-storage MTLBuffers from a pool, so applying copies nothing.
import AppKit
import CoreVideo
import Metal
import Panelin5KProtocol
import Panelin5KReceiverCore
import QuartzCore

final class MetalBufferPool: PayloadAllocator, @unchecked Sendable {
    let device: MTLDevice
    private var free: [Int: [MTLBuffer]] = [:]
    private let lock = NSLock()
    init(device: MTLDevice) { self.device = device }

    func allocate(_ length: Int) -> PayloadBuffer {
        let cls = max(1 << 16, 1 << Int(ceil(log2(Double(max(length, 1))))))
        lock.lock()
        let b = free[cls]?.popLast()
        lock.unlock()
        // Not write-combined: the parser reads the rect descriptors back on the CPU.
        guard let buf = b ?? device.makeBuffer(length: cls, options: [.storageModeShared]) else {
            return .heap(length)
        }
        return PayloadBuffer(bytes: buf.contents(), capacity: cls, backing: buf, onRelease: { [weak self] in
            guard let self else { return }
            self.lock.lock(); defer { self.lock.unlock() }
            if (self.free[cls]?.count ?? 0) < 8 { self.free[cls, default: []].append(buf) }
        })
    }
}

private let shaderSource = """
#include <metal_stdlib>
using namespace metal;
struct RectP { uint x; uint y; uint w; uint h; uint fmt; uint off; };

kernel void put_rect(device const uchar *buf [[buffer(0)]], constant RectP &r [[buffer(1)]],
                     texture2d<half, access::write> canvas [[texture(0)]], uint2 g [[thread_position_in_grid]]) {
    if (g.x >= r.w || g.y >= r.h) return;
    half4 c;
    if (r.fmt == 2) {                       // BGRA8, alpha ignored
        device const uchar *p = buf + r.off + (g.y * r.w + g.x) * 4;
        c = half4(half(p[2]), half(p[1]), half(p[0]), 255.0h) / 255.0h;
    } else {                                // NV12, BT.709 full range
        float Y = float(buf[r.off + g.y * r.w + g.x]) / 255.0;
        uint cw = r.w / 2, ch = r.h / 2;
        device const uchar *uv = buf + r.off + r.w * r.h;
        float fx = clamp((float(g.x) + 0.5) * 0.5 - 0.5, 0.0, float(cw - 1));
        float fy = clamp((float(g.y) + 0.5) * 0.5 - 0.5, 0.0, float(ch - 1));
        uint x0 = uint(fx), y0 = uint(fy), x1 = min(x0 + 1, cw - 1), y1 = min(y0 + 1, ch - 1);
        float ax = fx - float(x0), ay = fy - float(y0);
        float2 c00 = float2(uv[(y0 * cw + x0) * 2], uv[(y0 * cw + x0) * 2 + 1]);
        float2 c10 = float2(uv[(y0 * cw + x1) * 2], uv[(y0 * cw + x1) * 2 + 1]);
        float2 c01 = float2(uv[(y1 * cw + x0) * 2], uv[(y1 * cw + x0) * 2 + 1]);
        float2 c11 = float2(uv[(y1 * cw + x1) * 2], uv[(y1 * cw + x1) * 2 + 1]);
        float2 cc = mix(mix(c00, c10, ax), mix(c01, c11, ax), ay);
        float cb = (cc.x - 128.0) / 255.0, cr = (cc.y - 128.0) / 255.0;
        float3 rgb = float3(Y + 1.5748 * cr, Y - 0.1873 * cb - 0.4681 * cr, Y + 1.8556 * cb);
        c = half4(half3(saturate(rgb)), 1.0h);
    }
    canvas.write(c, uint2(r.x + g.x, r.y + g.y));
}

struct VOut { float4 pos [[position]]; float2 uv; };
vertex VOut fs_vertex(uint vid [[vertex_id]]) {
    float2 p = float2((vid << 1) & 2, vid & 2);
    VOut o; o.pos = float4(p * 2.0 - 1.0, 0.0, 1.0); o.uv = float2(p.x, 1.0 - p.y);
    return o;
}
fragment half4 fs_canvas(VOut in [[stage_in]], texture2d<half> canvas [[texture(0)]], constant uint &linear [[buffer(0)]]) {
    constexpr sampler sn(filter::nearest, address::clamp_to_edge);
    constexpr sampler sl(filter::linear, address::clamp_to_edge);
    return linear != 0 ? canvas.sample(sl, in.uv) : canvas.sample(sn, in.uv);
}
"""

final class MetalCanvas: FrameSink, @unchecked Sendable {
    let device: MTLDevice
    let layer: CAMetalLayer
    private let queue: MTLCommandQueue
    private let putRect: MTLComputePipelineState
    private let present: MTLRenderPipelineState
    private let pool: MetalBufferPool
    private var canvas: MTLTexture
    private let rq = DispatchQueue(label: "panelin5k.render", qos: .userInteractive)
    private var inFlight = 0
    private var pendingSeq: UInt64?
    private var displayLink: CVDisplayLink?
    private let displayLock = NSLock()
    private var _display: DisplayInfo

    var onPresented: ((UInt64, UInt64) -> Void)?
    var onDiscarded: ((UInt64) -> Void)?
    var onVBlank: ((UInt64, UInt64) -> Void)?
    /// Per-session render timings for the overlay (GPU ms of the last frame).
    private(set) var lastGPUms = 0.0
    /// Render counters for the session's `render summary` log line.
    private var nCommitted = 0, nPresented = 0, nDiscarded = 0, nNoDrawable = 0, nCoalesced = 0
    /// Per-interval render timings for the stats log line: present commit -> on the glass, wait for a
    /// drawable, GPU time of the canvas update.
    private var iCommitToGlass: [Double] = [], iDrawableWait: [Double] = [], iGPU: [Double] = []
    private var iCommitted = 0, iCoalesced = 0, iNoDrawable = 0, iDiscarded = 0
    /// Latency tuning, from the defaults so they can be compared without a rebuild:
    /// `drawables` (2 or 3, CAMetalLayer.maximumDrawableCount), `presentsInFlight` (1 or 2, presents queued before a
    /// newer frame replaces the waiting one), `layerColorspace` ("p3": colour-matched by the window server; "none":
    /// pixels as sent; default: "none" on a P3 screen). Measured 2026-12-02 on iMac19,1 (macOS 15.8.1), 60 fps video
    /// from a Mac sender: with colour matching the window server composites (present -> glass always 2 frames,
    /// 32.9 ms); without it the layer goes to the display directly (8-22 ms, phase-dependent). 3 drawables: no wait
    /// for a drawable (2 drawables: a full frame, 15.4 ms).
    let drawables: Int, presentsInFlight: Int
    /// `presentGate` "glass" (default): a present counts as in flight until it is on the glass (or dropped), so no
    /// frame queues behind another in the display pipeline; "gpu": until its GPU work completes.
    let gateOnGlass: Bool
    private let counterLock = NSLock()
    private func count(_ f: () -> Void) { counterLock.lock(); f(); counterLock.unlock() }

    var display: DisplayInfo { displayLock.lock(); defer { displayLock.unlock() }; return _display }
    var allocator: PayloadAllocator { pool }

    init?(device: MTLDevice, display: DisplayInfo, screenIsP3: Bool = false) {
        guard let q = device.makeCommandQueue(), let lib = try? device.makeLibrary(source: shaderSource, options: nil),
              let k = lib.makeFunction(name: "put_rect"), let cp = try? device.makeComputePipelineState(function: k) else { return nil }
        let rd = MTLRenderPipelineDescriptor()
        rd.vertexFunction = lib.makeFunction(name: "fs_vertex")
        rd.fragmentFunction = lib.makeFunction(name: "fs_canvas")
        rd.colorAttachments[0].pixelFormat = .bgra8Unorm
        guard let rp = try? device.makeRenderPipelineState(descriptor: rd) else { return nil }
        self.device = device; queue = q; putRect = cp; present = rp
        let d = UserDefaults.standard
        drawables = d.object(forKey: "drawables") == nil ? 3 : min(3, max(2, d.integer(forKey: "drawables")))
        presentsInFlight = d.object(forKey: "presentsInFlight") == nil ? 1 : min(2, max(1, d.integer(forKey: "presentsInFlight")))
        gateOnGlass = d.string(forKey: "presentGate") != "gpu"
        pool = MetalBufferPool(device: device)
        _display = display
        layer = CAMetalLayer()
        layer.device = device
        layer.pixelFormat = .bgra8Unorm
        // The canvas holds P3-encoded RGB from the sender. On a P3 screen the pixels are shown as they are, which lets
        // the window server put the layer on the display without compositing; elsewhere they are colour-matched.
        let colour = d.string(forKey: "layerColorspace") ?? (screenIsP3 ? "none" : "p3")
        if colour != "none" { layer.colorspace = CGColorSpace(name: CGColorSpace.displayP3) }
        layer.framebufferOnly = true
        layer.isOpaque = true
        layer.displaySyncEnabled = true
        layer.maximumDrawableCount = drawables
        layer.drawableSize = CGSize(width: display.w, height: display.h)
        guard let t = Self.makeCanvas(device, display.w, display.h) else { return nil }
        canvas = t
        clear()
    }

    private static func makeCanvas(_ d: MTLDevice, _ w: Int, _ h: Int) -> MTLTexture? {
        let td = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .rgba8Unorm, width: w, height: h, mipmapped: false)
        td.usage = [.shaderRead, .shaderWrite, .renderTarget]
        td.storageMode = .private
        return d.makeTexture(descriptor: td)
    }

    /// The receiving screen changed size: new canvas (the server then asks for a full frame).
    func resize(to d: DisplayInfo) {
        rq.async {
            guard let t = Self.makeCanvas(self.device, d.w, d.h) else { return }
            self.displayLock.lock(); self._display = d; self.displayLock.unlock()
            self.canvas = t
            self.layer.drawableSize = CGSize(width: d.w, height: d.h)
            self.clearNow()
        }
    }

    // MARK: FrameSink

    func sessionStarted() {
        rq.async {
            self.pendingSeq = nil
            self.count { self.nCommitted = 0; self.nPresented = 0; self.nDiscarded = 0; self.nNoDrawable = 0; self.nCoalesced = 0 }
            self.clearNow()
        }
    }
    func sessionEnded() {
        rq.async {
            self.count {
                ReceiverLog.write("render summary: \(self.nCommitted) presents committed, \(self.nPresented) presented, \(self.nDiscarded) discarded, \(self.nCoalesced) coalesced (newest wins), \(self.nNoDrawable) without a drawable; last GPU \(String(format: "%.2f", self.lastGPUms)) ms")
            }
            self.pendingSeq = nil; self.clearNow()
        }
    }

    func apply(_ f: AssembledFrame) {
        rq.async { self.encode(f) }
    }

    private func clear() { rq.async { self.clearNow() } }

    private func clearNow() {
        guard let cb = queue.makeCommandBuffer() else { return }
        let rp = MTLRenderPassDescriptor()
        rp.colorAttachments[0].texture = canvas
        rp.colorAttachments[0].loadAction = .clear
        rp.colorAttachments[0].clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
        rp.colorAttachments[0].storeAction = .store
        cb.makeRenderCommandEncoder(descriptor: rp)?.endEncoding()
        cb.commit()
        presentCanvas(seq: nil)
    }

    private func encode(_ f: AssembledFrame) {
        guard let cb = queue.makeCommandBuffer(), let enc = cb.makeComputeCommandEncoder() else { return }
        enc.setComputePipelineState(putRect)
        enc.setTexture(canvas, index: 0)
        let tw = putRect.threadExecutionWidth, th = max(1, putRect.maxTotalThreadsPerThreadgroup / tw)
        for (buf, rects) in f.parts {
            guard let mb = buf.backing as? MTLBuffer else { continue }   // heap fallback is never produced by our pool
            enc.setBuffer(mb, offset: 0, index: 0)
            for r in rects {
                var p: (UInt32, UInt32, UInt32, UInt32, UInt32, UInt32) =
                    (UInt32(r.x), UInt32(r.y), UInt32(r.w), UInt32(r.h), UInt32(r.format.rawValue), UInt32(r.offset))
                enc.setBytes(&p, length: MemoryLayout.size(ofValue: p), index: 1)
                enc.dispatchThreads(MTLSize(width: r.w, height: r.h, depth: 1),
                                    threadsPerThreadgroup: MTLSize(width: tw, height: th, depth: 1))
            }
        }
        enc.endEncoding()
        let parts = f.parts   // keep the payload buffers alive until the GPU has read them
        cb.addCompletedHandler { [weak self] c in
            _ = parts
            guard let self else { return }
            let ms = (c.gpuEndTime - c.gpuStartTime) * 1000
            self.lastGPUms = ms
            self.count { self.iGPU.append(ms) }
        }
        cb.commit()
        presentCanvas(seq: f.seq)
    }

    /// Draws the canvas into the next drawable and presents it. At most `presentsInFlight` presents in flight; a newer
    /// frame replaces a waiting one (newest wins, PROTOCOL.md §6.5).
    private func presentCanvas(seq: UInt64?) {
        if inFlight >= presentsInFlight {
            if let seq { if pendingSeq != nil { count { nCoalesced += 1; iCoalesced += 1 } }; pendingSeq = seq }
            return
        }
        let w0 = CACurrentMediaTime()
        guard let drawable = layer.nextDrawable(), let cb = queue.makeCommandBuffer() else { count { nNoDrawable += 1; iNoDrawable += 1 }; return }
        let waited = (CACurrentMediaTime() - w0) * 1000
        let rp = MTLRenderPassDescriptor()
        rp.colorAttachments[0].texture = drawable.texture
        rp.colorAttachments[0].loadAction = .dontCare
        rp.colorAttachments[0].storeAction = .store
        guard let enc = cb.makeRenderCommandEncoder(descriptor: rp) else { return }
        enc.setRenderPipelineState(present)
        enc.setFragmentTexture(canvas, index: 0)
        var linear: UInt32 = (drawable.texture.width == canvas.width && drawable.texture.height == canvas.height) ? 0 : 1
        enc.setFragmentBytes(&linear, length: 4, index: 0)
        enc.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        enc.endEncoding()
        let committed = CACurrentMediaTime()
        // Ends this present's turn exactly once (on the glass, dropped, GPU done, or the fallback), on rq.
        var released = false
        let release: () -> Void = { [weak self] in
            self?.rq.async {
                guard let self, !released else { return }
                released = true
                self.inFlight -= 1
                if let p = self.pendingSeq { self.pendingSeq = nil; self.presentCanvas(seq: p) }
            }
        }
        let glass = gateOnGlass
        drawable.addPresentedHandler { [weak self] d in
            guard let self else { return }
            if let seq {
                if d.presentedTime > 0 {
                    self.count { self.nPresented += 1; self.iCommitToGlass.append((d.presentedTime - committed) * 1000) }
                    self.onPresented?(seq, UInt64(d.presentedTime * 1e9))
                } else { self.count { self.nDiscarded += 1; self.iDiscarded += 1 }; self.onDiscarded?(seq) }
            }
            if glass { release() }
        }
        inFlight += 1
        count { nCommitted += 1; iCommitted += 1; iDrawableWait.append(waited) }
        cb.addCompletedHandler { [weak self] _ in
            if !glass { release(); return }
            // A present that never reports (window closing) must not stall the canvas.
            self?.rq.asyncAfter(deadline: .now() + 0.1) { release() }
        }
        cb.present(drawable)
        cb.commit()
    }

    func takeRenderStats() -> String {
        func p(_ a: [Double], _ q: Double) -> Double { a.isEmpty ? .nan : a.sorted()[Int((Double(a.count - 1) * q).rounded())] }
        var out = ""
        count {
            out = String(format: "render: commit->glass p50 %.1f p95 %.1f ms, drawable wait p50 %.1f max %.1f ms, gpu p50 %.2f ms; %d presents, %d coalesced, %d no drawable, %d discarded [drawables %d, in flight %d, gate %@]",
                         p(iCommitToGlass, 0.5), p(iCommitToGlass, 0.95), p(iDrawableWait, 0.5), iDrawableWait.max() ?? .nan, p(iGPU, 0.5),
                         iCommitted, iCoalesced, iNoDrawable, iDiscarded, drawables, presentsInFlight, gateOnGlass ? "glass" : "gpu")
            iCommitToGlass.removeAll(); iDrawableWait.removeAll(); iGPU.removeAll()
            iCommitted = 0; iCoalesced = 0; iNoDrawable = 0; iDiscarded = 0
        }
        return out
    }

    // MARK: vblank

    func startDisplayLink(displayID: CGDirectDisplayID) {
        stopDisplayLink()
        var dl: CVDisplayLink?
        guard CVDisplayLinkCreateWithCGDisplay(displayID, &dl) == kCVReturnSuccess, let dl else { return }
        CVDisplayLinkSetOutputHandler(dl) { [weak self] link, _, out, _, _ in
            let period = CVDisplayLinkGetActualOutputVideoRefreshPeriod(link)
            self?.onVBlank?(UInt64(period * 1e9), PLClock.fromMach(out.pointee.hostTime))
            return kCVReturnSuccess
        }
        CVDisplayLinkStart(dl)
        displayLink = dl
    }

    func stopDisplayLink() {
        if let dl = displayLink { CVDisplayLinkStop(dl) }
        displayLink = nil
    }

    // MARK: debug

    /// Reads the canvas back as BGRA bytes (tests and `-dumpCanvas`).
    func readCanvas(_ done: @escaping (Data, Int, Int) -> Void) {
        rq.async {
            let w = self.canvas.width, h = self.canvas.height
            guard let buf = self.device.makeBuffer(length: w * h * 4, options: .storageModeShared),
                  let cb = self.queue.makeCommandBuffer(), let b = cb.makeBlitCommandEncoder() else { return }
            b.copy(from: self.canvas, sourceSlice: 0, sourceLevel: 0, sourceOrigin: MTLOrigin(), sourceSize: MTLSize(width: w, height: h, depth: 1),
                   to: buf, destinationOffset: 0, destinationBytesPerRow: w * 4, destinationBytesPerImage: w * h * 4)
            b.endEncoding()
            cb.addCompletedHandler { _ in done(Data(bytes: buf.contents(), count: w * h * 4), w, h) }
            cb.commit()
        }
    }
}
