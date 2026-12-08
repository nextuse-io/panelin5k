// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// GPU stage of the sender.
// One command buffer per captured frame, one pass over the pixels:
//   - small candidate area : tile_diff (candidate tiles only)
//   - large candidate area : diff_nv12 — tile diff and BT.709 NV12 conversion fused (reads the frame once)
// The reference is the previously encoded capture buffer itself (retained), so no copy is made.
// BGRA rect data is read by the CPU straight from the (IOSurface-backed) capture buffer.
// No waitUntilCompleted: results arrive in the command buffer's completion handler.
import CoreVideo
import Foundation
import Metal

public enum ShaderSource {
    public static let metal = """
    #include <metal_stdlib>
    using namespace metal;

    // Diff only: one threadgroup (16x16 threads, 4x4 px each) per 64x64 tile; skips non-candidates.
    kernel void tile_diff(texture2d<half, access::read> cur [[texture(0)]],
                          texture2d<half, access::read> ref [[texture(1)]],
                          device const uint *cand        [[buffer(0)]],
                          device atomic_uint *changed    [[buffer(1)]],
                          constant uint2 &dims           [[buffer(2)]],
                          constant uint &tilesX          [[buffer(3)]],
                          uint2 tg  [[threadgroup_position_in_grid]],
                          uint2 tid [[thread_position_in_threadgroup]])
    {
        uint t = tg.y * tilesX + tg.x;
        if (cand[t] == 0) return;
        uint2 base = tg * 64 + tid * 4;
        bool diff = false;
        for (uint dy = 0; dy < 4; dy++) {
            for (uint dx = 0; dx < 4; dx++) {
                uint2 p = base + uint2(dx, dy);
                if (p.x < dims.x && p.y < dims.y && any(cur.read(p) != ref.read(p))) diff = true;
            }
        }
        if (simd_any(diff) && simd_is_first()) atomic_fetch_or_explicit(&changed[t], 1u, memory_order_relaxed);
    }

    // Fused: one thread per 2x2 block, one threadgroup (32x32 threads) per 64x64 tile.
    // Writes NV12 for every pixel (BT.709 full range, PROTOCOL.md §6.3; chroma = 2x2 average) and
    // marks a candidate tile changed if any pixel differs from the reference. hasRef == 0: no diff.
    kernel void diff_nv12(texture2d<float, access::read> cur [[texture(0)]],
                          texture2d<float, access::read> ref [[texture(1)]],
                          device const uint *cand        [[buffer(0)]],
                          device atomic_uint *changed    [[buffer(1)]],
                          constant uint2 &dims           [[buffer(2)]],
                          constant uint &tilesX          [[buffer(3)]],
                          device uchar *outY             [[buffer(4)]],
                          device uchar *outUV            [[buffer(5)]],
                          constant uint &hasRef          [[buffer(6)]],
                          uint2 tg  [[threadgroup_position_in_grid]],
                          uint2 tid [[thread_position_in_threadgroup]])
    {
        uint2 blk = tg * 32 + tid;
        uint2 p = blk * 2;
        bool inside = p.x < dims.x && p.y < dims.y;
        uint t = tg.y * tilesX + tg.x;
        bool check = hasRef != 0 && cand[t] != 0;
        bool diff = false;
        if (inside) {
            float cb = 0.0, cr = 0.0;
            for (uint dy = 0; dy < 2; dy++) {
                for (uint dx = 0; dx < 2; dx++) {
                    uint2 q = p + uint2(dx, dy);
                    float4 c4 = cur.read(q);
                    if (check && any(c4 != ref.read(q))) diff = true;
                    float3 c = c4.rgb;
                    float y = dot(c, float3(0.2126, 0.7152, 0.0722));
                    outY[q.y * dims.x + q.x] = uchar(clamp(rint(y * 255.0), 0.0, 255.0));
                    cb += (c.b - y) / 1.8556;
                    cr += (c.r - y) / 1.5748;
                }
            }
            uint i = blk.y * dims.x + blk.x * 2;
            outUV[i]     = uchar(clamp(rint(cb * 0.25 * 255.0 + 128.0), 0.0, 255.0));
            outUV[i + 1] = uchar(clamp(rint(cr * 0.25 * 255.0 + 128.0), 0.0, 255.0));
        }
        if (simd_any(diff) && simd_is_first()) atomic_fetch_or_explicit(&changed[t], 1u, memory_order_relaxed);
    }
    """
}

/// A pooled shared MTLBuffer holding one full NV12 frame. Returned to the pool when the last
/// `Data` view of it (see `data(offset:count:)`) is released, i.e. after the network send.
public final class NV12Buffer {
    public let buffer: MTLBuffer
    fileprivate weak var pool: NV12Pool?
    fileprivate var refs = 0
    private let lock = NSLock()
    init(_ b: MTLBuffer, pool: NV12Pool) { buffer = b; self.pool = pool }

    fileprivate func retainView() { lock.lock(); refs += 1; lock.unlock() }
    fileprivate func releaseView() {
        lock.lock(); refs -= 1; let free = refs == 0; lock.unlock()
        if free { pool?.put(self) }
    }

    /// Zero-copy Data over a byte range; keeps the buffer out of the pool until released.
    public func data(offset: Int, count: Int) -> Data {
        retainView()
        return Data(bytesNoCopy: buffer.contents() + offset, count: count, deallocator: .custom { [self] _, _ in releaseView() })
    }

    /// Call once all views were created (or when the frame did not need this buffer).
    public func done() { retainView(); releaseView() }
}

final class NV12Pool {
    private var free: [NV12Buffer] = []
    private let lock = NSLock()
    init(device: MTLDevice, bytes: Int, count: Int) {
        for _ in 0..<count { free.append(NV12Buffer(device.makeBuffer(length: bytes, options: .storageModeShared)!, pool: self)) }
    }
    func get() -> NV12Buffer? { lock.lock(); defer { lock.unlock() }; return free.popLast() }
    func put(_ b: NV12Buffer) { lock.lock(); free.append(b); lock.unlock() }
}

public struct EncodedFrame {
    public let changed: [Bool]           // per tile
    public let nv12: NV12Buffer?         // full-frame NV12 (Y plane then CbCr), if converted
    public let gpuMs: Double             // encode() call -> completion handler (includes queueing)
    public var gpuExecMs: Double = 0     // GPU execution only (gpuEndTime - gpuStartTime)
    public var prepMs: Double = 0        // CPU work before commit (texture wrap, candidate upload)
    public var startMs: Double = 0       // commit -> GPU start
    public var handlerMs: Double = 0     // GPU end -> completion handler
}

public final class FrameEncoder {
    public let device: MTLDevice
    public let width: Int, height: Int
    public let tile = 64
    public let tilesX, tilesY: Int
    let queue: MTLCommandQueue
    let diffPSO, fusedPSO: MTLComputePipelineState
    let cache: CVMetalTextureCache
    let candBuf, changedBuf: MTLBuffer
    let pool: NV12Pool
    public var nv12Bytes: Int { width * height * 3 / 2 }

    /// The last encoded capture: the diff reference and the source of BGRA rect data.
    /// Holding it keeps ScreenCaptureKit from recycling that one buffer (queueDepth 4 leaves room).
    private var latest: (pb: CVPixelBuffer, cv: CVMetalTexture, tex: MTLTexture)?
    public var hasReference: Bool { latest != nil }

    public init(width: Int, height: Int, device: MTLDevice? = MTLCreateSystemDefaultDevice()) throws {
        guard let device else { throw NSError(domain: "Panelin5K", code: 1, userInfo: [NSLocalizedDescriptionKey: "no Metal device"]) }
        self.device = device; self.width = width; self.height = height
        tilesX = (width + 63) / 64; tilesY = (height + 63) / 64
        queue = device.makeCommandQueue()!
        let lib = try device.makeLibrary(source: ShaderSource.metal, options: nil)
        diffPSO = try device.makeComputePipelineState(function: lib.makeFunction(name: "tile_diff")!)
        fusedPSO = try device.makeComputePipelineState(function: lib.makeFunction(name: "diff_nv12")!)
        precondition(fusedPSO.maxTotalThreadsPerThreadgroup >= 1024, "diff_nv12 needs 1024 threads per threadgroup")
        var c: CVMetalTextureCache?
        CVMetalTextureCacheCreate(nil, nil, device, nil, &c)
        cache = c!
        candBuf = device.makeBuffer(length: tilesX * tilesY * 4, options: .storageModeShared)!
        changedBuf = device.makeBuffer(length: tilesX * tilesY * 4, options: .storageModeShared)!
        pool = NV12Pool(device: device, bytes: width * height * 3 / 2, count: 4)
    }

    /// Encodes one captured BGRA frame. `candidates` marks tiles that may have changed;
    /// `forceAll` treats every tile as changed (first frame / request_full).
    /// Must not be called again before `completion` ran (the caller serialises the pipeline).
    public func encode(_ pb: CVPixelBuffer, candidates: [Bool], forceAll: Bool, nv12CandidateBytes: Int,
                       completion: @escaping (EncodedFrame?) -> Void) {
        let t0 = DispatchTime.now().uptimeNanoseconds
        var cvTex: CVMetalTexture?
        guard CVMetalTextureCacheCreateTextureFromImage(nil, cache, pb, nil, .bgra8Unorm, width, height, 0, &cvTex) == kCVReturnSuccess,
              let cvTex, let src = CVMetalTextureGetTexture(cvTex) else { completion(nil); return }

        let n = tilesX * tilesY
        let all = forceAll || latest == nil
        let cand = candBuf.contents().bindMemory(to: UInt32.self, capacity: n)
        let chg = changedBuf.contents().bindMemory(to: UInt32.self, capacity: n)
        var candCount = 0
        for i in 0..<n {
            let c = all || candidates[i]
            cand[i] = c ? 1 : 0
            chg[i] = all ? 1 : 0
            if c { candCount += 1 }
        }
        guard candCount > 0 else {
            completion(EncodedFrame(changed: [Bool](repeating: false, count: n), nv12: nil, gpuMs: 0)); return
        }
        // Convert to NV12 only if the candidate area could need it (bigger than the BGRA budget).
        let wantNV12 = all || candCount * tile * tile * 4 > nv12CandidateBytes
        let nv12 = wantNV12 ? pool.get() : nil
        if wantNV12 && nv12 == nil { completion(nil); return }   // pool exhausted: caller retries later

        let cb = queue.makeCommandBuffer()!
        var dims = SIMD2<UInt32>(UInt32(width), UInt32(height))
        var tx = UInt32(tilesX)
        let refTex = latest?.tex ?? src
        let e = cb.makeComputeCommandEncoder()!
        if let nv12 {
            var hasRef: UInt32 = all ? 0 : 1
            e.setComputePipelineState(fusedPSO)
            e.setTexture(src, index: 0); e.setTexture(refTex, index: 1)
            e.setBuffer(candBuf, offset: 0, index: 0); e.setBuffer(changedBuf, offset: 0, index: 1)
            e.setBytes(&dims, length: 8, index: 2); e.setBytes(&tx, length: 4, index: 3)
            e.setBuffer(nv12.buffer, offset: 0, index: 4); e.setBuffer(nv12.buffer, offset: width * height, index: 5)
            e.setBytes(&hasRef, length: 4, index: 6)
            e.dispatchThreadgroups(MTLSize(width: tilesX, height: tilesY, depth: 1),
                                   threadsPerThreadgroup: MTLSize(width: 32, height: 32, depth: 1))
        } else {
            e.setComputePipelineState(diffPSO)
            e.setTexture(src, index: 0); e.setTexture(refTex, index: 1)
            e.setBuffer(candBuf, offset: 0, index: 0); e.setBuffer(changedBuf, offset: 0, index: 1)
            e.setBytes(&dims, length: 8, index: 2); e.setBytes(&tx, length: 4, index: 3)
            e.dispatchThreadgroups(MTLSize(width: tilesX, height: tilesY, depth: 1),
                                   threadsPerThreadgroup: MTLSize(width: 16, height: 16, depth: 1))
        }
        e.endEncoding()
        let commitS = Double(DispatchTime.now().uptimeNanoseconds) / 1e9
        cb.addCompletedHandler { [self] buf in
            let handlerS = Double(DispatchTime.now().uptimeNanoseconds) / 1e9
            guard buf.status == .completed else { nv12?.done(); completion(nil); return }
            latest = (pb, cvTex, src)   // becomes the reference; the previous one is released
            var changed = [Bool](repeating: false, count: n)
            for i in 0..<n { changed[i] = chg[i] != 0 }
            let ms = Double(DispatchTime.now().uptimeNanoseconds - t0) / 1e6
            var f = EncodedFrame(changed: changed, nv12: nv12, gpuMs: ms, gpuExecMs: (buf.gpuEndTime - buf.gpuStartTime) * 1000)
            f.prepMs = (commitS - Double(t0) / 1e9) * 1000
            f.startMs = (buf.gpuStartTime - commitS) * 1000
            f.handlerMs = (handlerS - buf.gpuEndTime) * 1000
            completion(f)
        }
        cb.commit()
    }

    /// Copies a BGRA rectangle of the latest encoded frame (tightly packed rows).
    public func bgraData(x: Int, y: Int, w: Int, h: Int) -> Data {
        guard let pb = latest?.pb else { return Data(count: w * h * 4) }
        CVPixelBufferLockBaseAddress(pb, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pb, .readOnly) }
        let base = CVPixelBufferGetBaseAddress(pb)!.assumingMemoryBound(to: UInt8.self)
        let bpr = CVPixelBufferGetBytesPerRow(pb)
        var d = Data(count: w * h * 4)
        d.withUnsafeMutableBytes { p in
            let dst = p.baseAddress!.assumingMemoryBound(to: UInt8.self)
            for r in 0..<h { memcpy(dst + r * w * 4, base + (y + r) * bpr + x * 4, w * 4) }
        }
        return d
    }

    /// NV12 rectangle data (Y rows then CbCr rows, PROTOCOL.md §6.3) as one or two zero-copy pieces
    /// when the rect spans full rows, otherwise a packed copy.
    public func nv12Pieces(_ nv: NV12Buffer, x: Int, y: Int, w: Int, h: Int) -> [Data] {
        let W = width, H = height
        if x == 0 && w == W {
            return [nv.data(offset: y * W, count: w * h), nv.data(offset: W * H + (y / 2) * W, count: w * h / 2)]
        }
        var d = Data(count: w * h * 3 / 2)
        d.withUnsafeMutableBytes { p in
            let dst = p.baseAddress!.assumingMemoryBound(to: UInt8.self)
            let src = nv.buffer.contents().assumingMemoryBound(to: UInt8.self)
            for r in 0..<h { memcpy(dst + r * w, src + (y + r) * W + x, w) }
            let uvDst = dst + w * h, uvSrc = src + W * H
            for r in 0..<(h / 2) { memcpy(uvDst + r * w, uvSrc + (y / 2 + r) * W + x, w) }
        }
        return [d]
    }
}
