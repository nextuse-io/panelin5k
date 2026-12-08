// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Video streaming over an authenticated session.
// Pipeline (all state on `q`):
//   capture -> [latest wins, dirty tiles merged] -> GPU encode -> plan -> pack parts -> stripes
// Flow control: at most `maxInflight` frames sent but not yet `frame_applied` (PROTOCOL.md §5.2).
// When nothing changes, lossy (NV12) tiles are refined to lossless BGRA.
import CoreMedia
import CoreVideo
import Foundation
import Network
import Panelin5KProtocol

public struct StreamStats {
    public var captured = 0, sent = 0, merged = 0
    public var bgraFrames = 0, nv12Frames = 0, fullFrames = 0, refineFrames = 0
    public var bytes = 0
    public var gpuMs: [Double] = [], gpuExecMs: [Double] = [], packMs: [Double] = []
    public var latencyMs: [Double] = []        // capture -> presented (receiver clock via offset)
    public var appliedMs: [Double] = []        // capture -> applied
    public var clockRTTus: Double = .nan
    /// Receiver clock drift against the sender's, from the clock fit.
    public var driftPPM: Double = .nan
    /// Receiver display refresh (from `vblank`), independent of how often content changes.
    public var refreshHz: Double = .nan
    /// Frames held back by the vblank pacer so that only one lands per vblank.
    public var paced = 0
    public var inflightMax = 0

    static func pct(_ a: [Double], _ p: Double) -> Double {
        guard !a.isEmpty else { return .nan }
        let s = a.sorted(); return s[min(s.count - 1, Int(Double(s.count - 1) * p))]
    }

    /// Debug log line (sender-debug.log): the latency in ms and frames plus what could explain it.
    public var debugLine: String {
        let p50 = Self.pct(latencyMs, 0.5), p95 = Self.pct(latencyMs, 0.95), mn = Self.pct(latencyMs, 0)
        let fr = p50.isFinite ? String(format: "%.1f", LatencyFrames.frames(ms: p50)) : "-"
        return String(format: "lat p50 %.1f p95 %.1f min %.1f ms (%@ fr) n %d | applied p50 %.1f | gpu %.1f pack %.1f ms | rtt %.0f us drift %.0f ppm | refresh %.2f Hz | sent %d cap %d merged %d paced %d inflight max %d | %.2f Gbit/s",
                      p50, p95, mn, fr, latencyMs.count, Self.pct(appliedMs, 0.5), Self.pct(gpuMs, 0.5), Self.pct(packMs, 0.5),
                      clockRTTus, driftPPM, refreshHz, sent, captured, merged, paced, inflightMax, Double(bytes) * 8 / 1e9)
    }

    public var summary: String {
        String(format: "cap %3d sent %3d (bgra %d nv12 %d full %d refine %d) merged %d | %6.2f Gbit/s | gpu %.1f ms (exec %.1f) pack %.1f ms | " +
               "latency p50 %.1f p95 %.1f ms (applied p50 %.1f) | rtt %.0f us drift %.0f ppm | inflight max %d | refresh %.2f Hz held %d",
               captured, sent, bgraFrames, nv12Frames, fullFrames, refineFrames, merged, Double(bytes) * 8 / 1e9,
               Self.pct(gpuMs, 0.5), Self.pct(gpuExecMs, 0.5), Self.pct(packMs, 0.5), Self.pct(latencyMs, 0.5), Self.pct(latencyMs, 0.95),
               Self.pct(appliedMs, 0.5), clockRTTus, driftPPM, inflightMax, refreshHz, paced)
    }
}

public final class Streamer {
    public let session: SenderSession
    let encoder: FrameEncoder
    let planner: RectPlanner
    let stripes: [PLConnection]
    var audio: AudioSender?
    public var hasAudio: Bool { audio != nil }
    /// Feed ScreenCaptureKit audio sample buffers here.
    public func submitAudio(_ sb: CMSampleBuffer) { audio?.submit(sb) }
    let width, height: Int
    let q = DispatchQueue(label: "panelin5k.pipeline", qos: .userInteractive)

    // pipeline state (q only)
    var pending: CapturedFrame?
    var pendingCand: [Bool]
    var lastFrame: CapturedFrame?
    var encoding = false
    var inflight = 0
    var nextSeq: UInt64 = 1
    var forceFull = true
    var captureNsBySeq: [UInt64: UInt64] = [:]
    var startNsBySeq: [UInt64: UInt64] = [:]
    public var pacer: VBlankPacer = {
        var p = VBlankPacer()
        if let ms = ProcessInfo.processInfo.environment["PL_PACING_LEAD_MS"].flatMap(Double.init) { p.leadNs = Int64(ms * 1e6) }
        // also from the defaults (read at each session start), to compare leads without restarting the app.
        else if UserDefaults.standard.object(forKey: "pacingLeadMs") != nil { p.leadNs = Int64(UserDefaults.standard.double(forKey: "pacingLeadMs") * 1e6) }
        return p
    }()
    /// On by default since the real-link A/B test: capture -> present
    /// p50 30.4 vs 34.3 ms, p95 30.9 vs 34.6 ms. PL_PACING=0 turns it off; PL_PACING_LEAD_MS tunes the lead.
    public var pacingEnabled = ProcessInfo.processInfo.environment["PL_PACING"] != "0"
    var paceScheduled = false
    var pendingSlot: Int64?
    var pumpStartNs: UInt64 = 0
    var clock = ClockSync()
    var stats = StreamStats()
    var running = true
    /// Last time a frame with changed content was sent; refinement waits for a quiet period
    /// so it never competes with motion for link bandwidth.
    var lastChangeNs: UInt64 = 0
    public var refineQuietNs: UInt64 = 50_000_000
    var refineCheckScheduled = false

    public var onStats: ((StreamStats) -> Void)?

    /// For an extension (SenderExtension); set once the session runs.
    public private(set) var link: SenderLink?
    public var ext: SenderExtension?

    /// `input_*` messages from the receiver (PROTOCOL.md §5.5); called on the pipeline queue.
    public var onInput: ((String, Data) -> Void)?
    /// `onEnd` reasons starting with this mean the receiver said `bye` on purpose.
    public static let byePrefix = "bye from receiver: "
    /// Receiver-reported brightness (0…1) and volume (0…1, muted).
    /// The receiver sends its levels once right after `started`; a handler attached later still gets the last value.
    private let levelLock = NSLock()
    private var lastBrightness: Double?
    private var lastVolume: (Double, Bool)?
    private var brightnessHandler: ((Double) -> Void)?
    private var volumeHandler: ((Double, Bool) -> Void)?
    public var onBrightness: ((Double) -> Void)? {
        get { levelLock.withLock { brightnessHandler } }
        set { let v = levelLock.withLock { brightnessHandler = newValue; return lastBrightness }; if let v { newValue?(v) } }
    }
    public var onVolume: ((Double, Bool) -> Void)? {
        get { levelLock.withLock { volumeHandler } }
        set { let v = levelLock.withLock { volumeHandler = newValue; return lastVolume }; if let v { newValue?(v.0, v.1) } }
    }

    public func setBrightness(_ v: Double) { session.control.send(SetBrightness(value: min(1, max(0, v)))) }
    public func setVolume(_ v: Double, muted: Bool) { session.control.send(SetVolume(value: min(1, max(0, v)), muted: muted)) }
    public var onEnd: ((String) -> Void)?

    /// Opens the video stripes, sends `start`, waits for `started`.
    public static func start(session: SenderSession, interface: NWInterface?, videoPort: UInt16,
                             audioPort: UInt16? = nil) async throws -> Streamer {
        let info = session.info
        guard let host = session.control.connection.remoteHost else { throw PLError("no remote host for video") }
        var conns: [PLConnection] = []
        for i in 0..<info.stripes {
            let c = PLConnection(.hostPort(host: host, port: NWEndpoint.Port(rawValue: videoPort)!),
                                 parameters: PLNet.parameters(interface: interface), label: "video\(i)")
            try await c.start()
            let hello = ChannelHello(channel: .video, stripeIndex: UInt8(i), stripeCount: UInt8(info.stripes), sessionID: info.sessionID,
                                     token: PLCrypto.videoToken(sessionKey: info.sessionKey, stripe: UInt8(i)))
            try await c.sendAsync(hello.encode())
            conns.append(c)
        }
        var audio: AudioSender?
        if let ap = audioPort {
            let c = PLConnection(.hostPort(host: host, port: NWEndpoint.Port(rawValue: ap)!),
                                 parameters: PLNet.parameters(interface: interface), label: "audio")
            do {
                try await c.start()
                try await c.sendAsync(ChannelHello(channel: .audio, stripeIndex: 0, stripeCount: 1, sessionID: info.sessionID,
                                                   token: PLCrypto.audioToken(sessionKey: info.sessionKey)).encode())
                audio = AudioSender(conn: c)
            } catch { NSLog("Panelin5K: audio channel unavailable (\(error)); continuing without audio") }
        }
        session.control.send(Start(w: info.display.w, h: info.display.h, hz: info.display.hz))
        _ = try await SenderSession.expect(&session.iterator, ["started"])
        let s = try Streamer(session: session, stripes: conns)
        s.audio = audio
        s.link = SenderLink(info: info, host: host, interface: interface, port: audioPort ?? videoPort + 1, control: session.control)
        s.runControlLoop()
        s.runClockSync()
        s.runStatsTimer()
        return s
    }

    init(session: SenderSession, stripes: [PLConnection]) throws {
        self.session = session
        self.stripes = stripes
        width = session.info.display.w
        height = session.info.display.h
        encoder = try FrameEncoder(width: width, height: height)
        planner = RectPlanner(width: width, height: height)
        pendingCand = [Bool](repeating: false, count: planner.tileCount)
    }

    // MARK: input

    /// False while the display's backing store differs from the captured size (scaled "more space" modes):
    /// ScreenCaptureKit's dirty rects are then not in capture coordinates, so every tile is diffed instead.
    var trustDirtyRects = true
    public func setTrustDirtyRects(_ v: Bool) { q.async { [self] in trustDirtyRects = v; if !v { forceFull = true; pump() } } }

    public func submit(_ f: CapturedFrame) {
        q.async { [self] in
            guard running else { return }
            stats.captured += 1
            if pending != nil { stats.merged += 1 }
            let c = trustDirtyRects ? planner.candidates(for: f.dirty) : [Bool](repeating: true, count: planner.tileCount)
            for i in 0..<c.count where c[i] { pendingCand[i] = true }
            pending = f
            lastFrame = f
            pump()
        }
    }

    public func stop(reason: String = "sender stopped") {
        q.async { [self] in
            guard running else { return }
            running = false
            session.control.send(Bye(reason: reason))
            q.asyncAfter(deadline: .now() + 0.2) { [self] in
                stripes.forEach { $0.cancel() }
                audio?.close()
                session.control.close()
                onEnd?(reason)
            }
        }
    }

    // MARK: pipeline

    /// false (and a re-check scheduled) while the next receiver vblank already has a frame.
    func paceAllows() -> Bool {
        guard pacingEnabled else { pendingSlot = nil; return true }
        let now = PLClock.now()
        switch pacer.admit(nowNs: now, offset: clock.offset) {
        case .go(let slot):
            pendingSlot = slot
            pumpStartNs = now
            return true
        case .wait(let t):
            stats.paced += 1
            if ProcessInfo.processInfo.environment["PL_PACE_DEBUG"] != nil, stats.paced % 20 == 1 {
                NSLog("pace wait: now %llu until %llu (+%.2f ms) slot %lld | %@", now, t, Double(Int64(t) - Int64(now)) / 1e6,
                      pacer.debugSlot(nowNs: now, offset: clock.offset ?? 0), pacer.debugDescription)
            }
            if !paceScheduled {
                paceScheduled = true
                q.asyncAfter(deadline: .now() + .nanoseconds(Int(t &- now))) { [self] in paceScheduled = false; pump() }
            }
            return false
        }
    }

    func pump() {
        guard running, !encoding, inflight < session.info.maxInflight else { return }
        if forceFull, pending == nil, let last = lastFrame { pending = last }   // request_full on a static screen
        guard pending != nil || planner.hasLossyTiles else { return }
        if pending != nil || PLClock.now() &- lastChangeNs >= refineQuietNs {
            guard paceAllows() else { return }
        }
        if let f = pending {
            pending = nil
            let cand = pendingCand
            pendingCand = [Bool](repeating: false, count: planner.tileCount)
            let full = forceFull
            encoding = true
            encoder.encode(f.pixelBuffer, candidates: cand, forceAll: full, nv12CandidateBytes: planner.config.bgraBudgetBytes) { [self] enc in
                q.async { [self] in encoded(enc, frame: f, candidates: cand, full: full) }
            }
        } else if planner.hasLossyTiles {
            let quietFor = PLClock.now() &- lastChangeNs
            if quietFor >= refineQuietNs {
                if let plan = planner.plan(changed: [Bool](repeating: false, count: planner.tileCount)) {
                    send(plan, nv12: nil, captureNs: PLClock.now())
                }
            } else if !refineCheckScheduled {
                // check again when the quiet period has elapsed
                refineCheckScheduled = true
                q.asyncAfter(deadline: .now() + .nanoseconds(Int(refineQuietNs - quietFor) + 1_000_000)) { [self] in
                    refineCheckScheduled = false
                    pump()
                }
            }
        }
    }

    func encoded(_ enc: EncodedFrame?, frame: CapturedFrame, candidates: [Bool], full: Bool) {
        encoding = false
        guard running else { enc?.nv12?.done(); return }
        guard let enc else {
            // GPU failure or NV12 pool exhausted: put the work back and retry shortly.
            for i in 0..<candidates.count where candidates[i] { pendingCand[i] = true }
            if pending == nil { pending = frame }
            q.asyncAfter(deadline: .now() + .milliseconds(2)) { [self] in pump() }
            return
        }
        if full { forceFull = false }
        stats.gpuMs.append(enc.gpuMs)
        stats.gpuExecMs.append(enc.gpuExecMs)
        if ProcessInfo.processInfo.environment["PL_GPU_DEBUG"] != nil, stats.sent % 30 == 0 {
            NSLog("gpu: prep %.2f start %.2f exec %.2f handler %.2f total %.2f ms", enc.prepMs, enc.startMs, enc.gpuExecMs, enc.handlerMs, enc.gpuMs)
        }
        if var plan = planner.plan(changed: enc.changed, forceFull: full) {
            if plan.needsNV12 && enc.nv12 == nil {   // cannot happen with matching budgets; stay correct anyway
                plan.rects = plan.rects.map { var r = $0; r.format = .bgra8; return r }
            }
            send(plan, nv12: enc.nv12, captureNs: frame.captureNs)
            lastChangeNs = PLClock.now()
        }
        enc.nv12?.done()
        pump()
    }

    struct Entry { var desc: Data; var pieces: [Data]; var bytes: Int }

    func send(_ plan: FramePlan, nv12: NV12Buffer?, captureNs: UInt64) {
        let t0 = PLClock.now()
        let seq = nextSeq; nextSeq += 1
        var rects = plan.rects
        // Split a FULL frame into horizontal bands so each stripe carries a share.
        if plan.flags.contains(.full), stripes.count > 1, rects.count == 1 {
            let band = (height / stripes.count) & ~1
            rects = (0..<stripes.count).map { i in
                let y = i * band
                return PlannedRect(x: 0, y: y, w: width, h: i == stripes.count - 1 ? height - y : band, format: rects[0].format)
            }
        }
        var entries: [Entry] = rects.map { r in
            let pieces: [Data] = (r.format == .nv12 && nv12 != nil)
                ? encoder.nv12Pieces(nv12!, x: r.x, y: r.y, w: r.w, h: r.h)
                : [encoder.bgraData(x: r.x, y: r.y, w: r.w, h: r.h)]
            let fmt: RectDesc.Format = (r.format == .nv12 && nv12 != nil) ? .nv12 : .bgra8
            let len = pieces.reduce(0) { $0 + $1.count }
            let d = RectDesc(x: UInt16(r.x), y: UInt16(r.y), w: UInt16(r.w), h: UInt16(r.h), format: fmt, dataLen: UInt32(len)).encode()
            return Entry(desc: d, pieces: pieces, bytes: len + RectDesc.size)
        }
        // Distribute entries over parts (largest first onto the least loaded part).
        let total = entries.reduce(0) { $0 + $1.bytes }
        let partCount = total < 512 * 1024 ? 1 : min(stripes.count, entries.count)
        var parts = [[Entry]](repeating: [], count: partCount)
        var load = [Int](repeating: 0, count: partCount)
        entries.sort { $0.bytes > $1.bytes }
        for e in entries { let i = load.indices.min { load[$0] < load[$1] }!; parts[i].append(e); load[i] += e.bytes }

        let sendNs = PLClock.now()
        for (pi, part) in parts.enumerated() {
            let hdr = FrameHeader(kind: .rects, flags: plan.flags, seq: seq, captureTsNs: captureNs, sendTsNs: sendNs,
                                  canvasW: UInt16(width), canvasH: UInt16(height), partIndex: UInt16(pi), partCount: UInt16(partCount),
                                  rectCount: UInt16(part.count), payloadLen: UInt32(load[pi]))
            let c = stripes[pi % stripes.count]
            c.send(hdr.encode())
            for e in part { c.send(e.desc); for p in e.pieces { c.send(p) } }
        }
        inflight += 1
        stats.inflightMax = max(stats.inflightMax, inflight)
        captureNsBySeq[seq] = captureNs
        startNsBySeq[seq] = pumpStartNs != 0 ? pumpStartNs : t0
        pumpStartNs = 0
        pacer.commit(pendingSlot)
        pendingSlot = nil
        stats.sent += 1
        stats.bytes += total + 64 * partCount
        if plan.flags.contains(.refine) { stats.refineFrames += 1 }
        else if plan.flags.contains(.full) { stats.fullFrames += 1 }
        else if plan.needsNV12 { stats.nv12Frames += 1 } else { stats.bgraFrames += 1 }
        stats.packMs.append(Double(PLClock.now() - t0) / 1e6)
    }

    // MARK: control messages

    func runControlLoop() {
        Task.detached { [self] in
            do {
                while let m = try await session.iterator.next() {
                    handle(m.type, m.json)
                }
                q.async { [self] in if running { running = false; onEnd?("control channel closed") } }
            } catch {
                q.async { [self] in if running { running = false; onEnd?("control channel error: \(error)") } }
            }
        }
    }

    func handle(_ type: String, _ json: Data) {
        let now = PLClock.now()
        q.async { [self] in
            switch type {
            case "frame_applied":
                guard let m = try? ControlFrame.decode(FrameApplied.self, json) else { return }
                inflight = max(0, inflight - 1)
                if let cap = captureNsBySeq[m.seq], let off = clock.offset(at: cap) {
                    stats.appliedMs.append(Double(Int64(m.applied_ns) - off - Int64(cap)) / 1e6)
                }
                if let st = startNsBySeq.removeValue(forKey: m.seq), let off = clock.offset {
                    pacer.observe(startNs: st, appliedNs: m.applied_ns, offset: off)
                }
                pump()
            case "frame_presented":
                guard let m = try? ControlFrame.decode(FramePresented.self, json) else { return }
                if let cap = captureNsBySeq[m.seq], let off = clock.offset(at: cap) {
                    stats.latencyMs.append(Double(Int64(m.present_ns) - off - Int64(cap)) / 1e6)
                }
                captureNsBySeq = captureNsBySeq.filter { $0.key > m.seq }
            case "pong":
                guard let m = try? ControlFrame.decode(Pong.self, json) else { return }
                let s = ClockSample(t1: m.t1, t2: m.t2, t3: m.t3, t4: now)
                clock.add(s)
                stats.clockRTTus = Double(clock.bestRTT ?? 0) / 1000
                stats.driftPPM = clock.driftPPM ?? .nan
            case "request_full":
                forceFull = true
                pump()
            case "bye":
                // A deliberate goodbye from the receiver (Disconnect / receiving off on the iMac): no auto-reconnect.
                let reason = (try? ControlFrame.decode(Bye.self, json))?.reason ?? "ended by the receiver"
                if running { running = false; stripes.forEach { $0.cancel() }; audio?.close(); session.control.close()
                    onEnd?(Streamer.byePrefix + reason) }
            case "error":
                if running { running = false; stripes.forEach { $0.cancel() }; audio?.close(); session.control.close()
                    onEnd?("receiver ended session: \(String(data: json, encoding: .utf8) ?? type)") }
            case "brightness":
                if let m = try? ControlFrame.decode(Brightness.self, json) {
                    levelLock.withLock { lastBrightness = m.value }
                    onBrightness?(m.value) }
            case "volume":
                if let m = try? ControlFrame.decode(Volume.self, json) {
                    levelLock.withLock { lastVolume = (m.value, m.muted) }
                    onVolume?(m.value, m.muted) }
            case "vblank":
                if let m = try? ControlFrame.decode(VBlank.self, json) {
                    pacer.vblank(periodNs: m.period_ns, lastNs: m.last_ns)
                    stats.refreshHz = pacer.refreshHz
                }
            default:
                if type.hasPrefix("input_") { onInput?(type, json) } else { ext?.received(type: type, json: json) }
            }
        }
    }

    func runClockSync() {
        Task.detached { [self] in
            for _ in 0..<8 { session.control.send(Ping(t1: PLClock.now())); try? await Task.sleep(nanoseconds: 20_000_000) }
            while true {
                try? await Task.sleep(nanoseconds: 1_000_000_000)
                guard q.sync(execute: { running }) else { return }
                session.control.send(Ping(t1: PLClock.now()))
            }
        }
    }

    func runStatsTimer() {
        q.asyncAfter(deadline: .now() + 1) { [self] in
            guard running else { return }
            let s = stats
            let rtt = stats.clockRTTus
            stats = StreamStats()
            stats.clockRTTus = rtt
            stats.driftPPM = s.driftPPM
            stats.refreshHz = pacer.refreshHz
            onStats?(s)
            runStatsTimer()
        }
    }
}
