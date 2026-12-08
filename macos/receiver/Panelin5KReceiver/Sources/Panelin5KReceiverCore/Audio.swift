// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Audio playback: the same jitter buffer as linux/receiver/src/audio.rs, played through
// AVAudioEngine on the default output instead of pw-cat.
// - playback starts, and restarts after an underrun, once T ms are queued (default 12 ms);
// - an underrun pads with silence and rebuffers; above M ms (default 80 ms) the oldest audio is dropped back to T;
// - if the queue never fell below T + 8 ms for a whole second (sender clock fast), the surplus is dropped once;
// - seq gaps are counted and filled with the same length of silence; late or duplicate packets are dropped;
// - the engine starts with the first packet and stops after 3 s without packets and at session end.
import AVFoundation
import Foundation
import Panelin5KProtocol
import os

public struct AudioStatus: Equatable, Sendable {
    public var playing = false
    public var packets: UInt64 = 0, gaps: UInt64 = 0, underruns: UInt64 = 0, drops: UInt64 = 0
    public var silenceMs = 0.0, droppedMs = 0.0, queueMs = 0.0, delayMs = 0.0
    public init() {}
}

public protocol AudioOutput: AnyObject {
    func push(_ h: AudioHeader, _ payload: Data)
    func stop()
    var status: AudioStatus { get }
}

/// Packet counters kept by the server whether or not audio is played.
struct AudioReceiveState {
    var packets: UInt64 = 0, gaps: UInt64 = 0
    private var lastSeq: UInt32?
    mutating func received(_ h: AudioHeader) {
        packets += 1
        if let l = lastSeq, h.seq > l &+ 1 { gaps += UInt64(h.seq - l - 1) }
        lastSeq = h.seq
    }
    func status(output: AudioOutput?) -> AudioStatus {
        var s = output?.status ?? AudioStatus()
        s.packets = packets; s.gaps = gaps
        return s
    }
    func json(output: AudioOutput?) -> [String: Any] {
        let s = status(output: output)
        return ["audio_playing": s.playing, "audio_packets": s.packets, "audio_gaps": s.gaps, "audio_underruns": s.underruns,
                "audio_silence_ms": s.silenceMs, "audio_drops": s.drops, "audio_dropped_ms": s.droppedMs,
                "audio_queue_ms": s.queueMs, "audio_pipe_ms": 0, "audio_delay_ms": s.delayMs]
    }
    func summary() -> String {
        "audio summary: \(packets) packets, \(gaps) gaps"
    }
}

public final class AudioPlayer: AudioOutput, @unchecked Sendable {
    public var targetMs: Double, maxMs: Double
    private let lock = OSAllocatedUnfairLock()
    private var engine: AVAudioEngine?
    private var node: AVAudioSourceNode?
    private var rate = 48000.0, channels = 2
    // Interleaved float ring, guarded by `lock`.
    private var ring = [Float](repeating: 0, count: 48000 * 2 * 2)
    private var head = 0, count = 0          // in samples (frames * channels)
    private var buffering = true
    private var starting = false
    private var lastSeq: UInt32?
    private var lastPacket = Date.distantPast
    private var st = AudioStatus()
    private var minLevelInWindow = Int.max, windowStart = 0.0, renderedFrames = 0.0
    private let ctl = DispatchQueue(label: "panelin5k.audio.engine")

    public init(targetMs: Double = 12, maxMs: Double = 80) { self.targetMs = targetMs; self.maxMs = maxMs }

    /// Output latency of the device (seconds), refreshed off the lock when the engine starts: asking
    /// AVAudioEngine while holding `lock` can wait on the render thread, which takes `lock` (deadlock).
    private var outputLatency = 0.0

    public var status: AudioStatus {
        lock.withLock {
            var s = st
            s.queueMs = Double(count / max(channels, 1)) / rate * 1000
            s.delayMs = s.queueMs + outputLatency * 1000
            return s
        }
    }

    public func push(_ h: AudioHeader, _ payload: Data) {
        let ch = Int(h.channels), r = Double(h.sampleRate)
        var samples = [Float](repeating: 0, count: Int(h.frames) * ch)
        payload.withUnsafeBytes { p in
            if h.format == .s16le {
                let s = p.bindMemory(to: Int16.self)
                for i in 0..<samples.count { samples[i] = Float(Int16(littleEndian: s[i])) / 32768 }
            } else {
                let s = p.bindMemory(to: UInt32.self)
                for i in 0..<samples.count { samples[i] = Float(bitPattern: UInt32(littleEndian: s[i])) }
            }
        }
        var needStart = false
        lock.withLock {
            if r != rate || ch != channels || engine == nil {
                if r != rate || ch != channels { rate = r; channels = ch; head = 0; count = 0; ring = [Float](repeating: 0, count: Int(r) * ch * 2) }
                needStart = engine == nil && !starting
                if needStart { starting = true }
            }
            lastPacket = Date()
            if let l = lastSeq {
                if h.seq <= l { st.drops += 1; st.droppedMs += Double(h.frames) / rate * 1000; return }   // late or duplicate
                if h.seq > l &+ 1 { appendSilence(Int(h.seq - l - 1) * Int(h.frames) * ch) }
            }
            lastSeq = h.seq
            append(samples)
            let maxS = Int(maxMs / 1000 * rate) * ch, tS = Int(targetMs / 1000 * rate) * ch
            if count > maxS { let drop = count - tS; discard(drop); st.drops += 1; st.droppedMs += Double(drop / ch) / rate * 1000 }
        }
        if needStart { ctl.async { [weak self] in self?.startEngine() } }
    }

    public func stop() {
        ctl.async { [weak self] in
            guard let self else { return }
            // Take the engine out under the lock, stop and release it outside: tearing an engine down waits for
            // CoreAudio's IO mutex, and the IO thread may be in render() wanting `lock`.
            let (e, n): (AVAudioEngine?, AVAudioSourceNode?) = self.lock.withLock {
                let old = (self.engine, self.node)
                self.engine = nil; self.node = nil; self.head = 0; self.count = 0; self.buffering = true
                self.lastSeq = nil; self.st.playing = false; self.starting = false
                return old
            }
            e?.stop()
            _ = n
        }
    }

    /// Stops after 3 s without packets (call periodically; the server's tick does).
    public func idleCheck() {
        let idle = lock.withLock { engine != nil && Date().timeIntervalSince(lastPacket) > 3 }
        if idle { stop() }
    }

    private func startEngine() {
        let (r, ch) = lock.withLock { (rate, channels) }
        guard let fmt = AVAudioFormat(standardFormatWithSampleRate: r, channels: AVAudioChannelCount(ch)) else { return }
        let e = AVAudioEngine()
        let n = AVAudioSourceNode(format: fmt) { [weak self] _, _, frames, abl -> OSStatus in
            self?.render(Int(frames), UnsafeMutableAudioBufferListPointer(abl))
            return noErr
        }
        e.attach(n)
        e.connect(n, to: e.mainMixerNode, format: fmt)
        do {
            try e.start()
            let lat = e.outputNode.presentationLatency + AVAudioSession_ioBuffer(e)   // not under `lock`
            let old: AVAudioEngine? = lock.withLock {
                let o = engine
                engine = e; node = n; st.playing = true; outputLatency = lat; starting = false
                return o
            }
            old?.stop()   // never released under `lock` (see stop())
            ReceiverLog.write(String(format: "audio: playing %.0f Hz, %d ch on the default output", r, ch))
        } catch {
            ReceiverLog.write("audio: cannot start the output: \(error); retrying in 5 s")
            e.stop()
            ctl.asyncAfter(deadline: .now() + 5) { [weak self] in self?.startEngine() }
        }
    }

    // Called on the audio render thread: never waits. If push() holds the lock right now, this
    // cycle plays silence (counted as an underrun) instead of blocking the real-time thread.
    private func render(_ frames: Int, _ abl: UnsafeMutableAudioBufferListPointer) {
        let done: Void? = lock.withLockIfAvailable {
            let ch = channels
            let tS = Int(targetMs / 1000 * rate) * ch
            if buffering && count >= tS { buffering = false }
            var have = buffering ? 0 : min(count / ch, frames)
            if !buffering && have < frames {
                st.underruns += 1; st.silenceMs += Double(frames - have) / rate * 1000; buffering = true
            }
            for f in 0..<frames {
                for c in 0..<min(ch, abl.count) {
                    let out = abl[c].mData!.assumingMemoryBound(to: Float.self)
                    out[f] = f < have ? ring[(head + f * ch + c) % ring.count] : 0
                }
            }
            if have > 0 { head = (head + have * ch) % ring.count; count -= have * ch }
            // Drift: the queue stayed above T + 8 ms for a whole second -> drop the surplus once.
            minLevelInWindow = min(minLevelInWindow, count)
            renderedFrames += Double(frames)
            if renderedFrames - windowStart >= rate {
                let slack = Int(8 / 1000 * rate) * ch
                if !buffering, minLevelInWindow != Int.max, minLevelInWindow > tS + slack {
                    let drop = minLevelInWindow - tS
                    discard(drop); st.drops += 1; st.droppedMs += Double(drop / ch) / rate * 1000
                }
                windowStart = renderedFrames; minLevelInWindow = Int.max
            }
            have = 0
        }
        if done == nil {
            for c in 0..<abl.count { memset(abl[c].mData, 0, Int(abl[c].mDataByteSize)) }
        }
    }

    // ring helpers (lock held)
    private func append(_ s: [Float]) {
        for v in s {
            if count == ring.count { head = (head + 1) % ring.count; count -= 1 }
            ring[(head + count) % ring.count] = v; count += 1
        }
    }
    private func appendSilence(_ n: Int) { append([Float](repeating: 0, count: min(n, ring.count / 2))) }
    private func discard(_ n: Int) { let d = min(n, count); head = (head + d) % ring.count; count -= d }
}

/// Output buffer duration of the engine's device (seconds), for the delay estimate.
private func AVAudioSession_ioBuffer(_ e: AVAudioEngine) -> Double {
    let f = e.outputNode.outputFormat(forBus: 0)
    return f.sampleRate > 0 ? 512 / f.sampleRate : 0
}
