// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// panelin5k-mock-receiver — a strict, protocol-validating Panelin5K receiver.
// It is the macOS stand-in for the Linux receiver (linux/receiver): senders can be developed and tested end to end
// on one Mac over loopback. It does not render, but it can keep a canvas and write a PNG snapshot.
//
//   panelin5k-mock-receiver [--bind ::1] [--port 47800] [--vport 47801] [--stripes 2] [--size 5120x2880]
//                    [--hz 60] [--max-inflight 2] [--sas-file PATH] [--peers PATH] [--advertise]
//                    [--canvas] [--snapshot out.png] [--seconds N] [--files-root DIR] [--files-port 47803]
//
// With --files-root the mock offers file exchange (PROTOCOL.md §5.7, receiving side only): it announces the `files`
// capability, accepts files-only sessions (no `start`, no video), listens on the files port and validates every record
// (paths, offsets, the 8 MiB unacked window, sizes at file_done) before it stores the file under DIR.
//
// Exit code: 0 if the session(s) had no protocol violations, 3 otherwise.
import CoreGraphics
import CryptoKit
import Foundation
import ImageIO
import Network
import Panelin5KProtocol
import UniformTypeIdentifiers

// MARK: options

struct Opts {
    var bind = "::1", port: UInt16 = PL.portControl, vport: UInt16 = PL.portVideo
    var stripes = 2, w = 5120, h = 2880, hz = 60, maxInflight = 2
    var sasFile: String?, peers: String?, advertise = false
    var canvas = false, snapshot: String?, seconds: Double = 0
    var byeAfter: Double = 0
    var filesRoot: String?, filesPort: UInt16 = PL.portFiles
    init() {
        var it = CommandLine.arguments.dropFirst().makeIterator()
        while let a = it.next() {
            func v() -> String { guard let x = it.next() else { fatalError("missing value for \(a)") }; return x }
            switch a {
            case "--bind": bind = v()
            case "--port": port = UInt16(v())!
            case "--vport": vport = UInt16(v())!
            case "--stripes": stripes = Int(v())!
            case "--size": let p = v().split(separator: "x"); w = Int(p[0])!; h = Int(p[1])!
            case "--hz": hz = Int(v())!
            case "--max-inflight": maxInflight = Int(v())!
            case "--sas-file": sasFile = v()
            case "--peers": peers = v()
            case "--advertise": advertise = true
            case "--canvas": canvas = true
            case "--snapshot": snapshot = v(); canvas = true
            case "--seconds": seconds = Double(v())!
            case "--bye-after": byeAfter = Double(v())!
            case "--files-root": filesRoot = v()
            case "--files-port": filesPort = UInt16(v())!
            default: fatalError("unknown option \(a)")
            }
        }
    }
}
let opt = Opts()
func log(_ s: String) { FileHandle.standardError.write(("[mock-rx] " + s + "\n").data(using: .utf8)!) }
let receiverID = UUID(uuidString: "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")!

// MARK: connection helpers

func receiveExactly(_ c: NWConnection, _ n: Int) async throws -> Data {
    var out = Data()
    while out.count < n {
        let d: Data = try await withCheckedThrowingContinuation { k in
            c.receive(minimumIncompleteLength: 1, maximumLength: n - out.count) { d, _, done, e in
                if let e { k.resume(throwing: e) } else if let d, !d.isEmpty { k.resume(returning: d) }
                else { k.resume(throwing: NSError(domain: done ? "peer closed" : "empty", code: 0)) }
            }
        }
        out.append(d)
    }
    return out
}

func sendControl<T: Encodable>(_ c: NWConnection, _ m: T) {
    if let d = try? ControlFrame.encode(m) { c.send(content: d, completion: .idempotent) }
}

// MARK: state (all on q)

let q = DispatchQueue(label: "mock.state")
var peers: [String: Data] = {
    guard let p = opt.peers, let d = try? Data(contentsOf: URL(fileURLWithPath: p)),
          let m = try? JSONDecoder().decode([String: String].self, from: d) else { return [:] }
    return m.compactMapValues { Data(base64Encoded: $0) }
}()
func savePeers() {
    guard let p = opt.peers else { return }
    let m = peers.mapValues { $0.base64EncodedString() }
    FileManager.default.createFile(atPath: p, contents: try? JSONEncoder().encode(m), attributes: [.posixPermissions: 0o600])
}

final class Session {
    let control: NWConnection
    var senderID: String?
    var receiverNonce = PLCrypto.randomNonce()
    var pairing: (priv: Curve25519.KeyAgreement.PrivateKey, transcript: Data, psk: Data)?
    var sessionID: UUID?
    var sessionKey: Data?
    var started = false
    var senderName = "sender", filesOnly = false
    var video: [NWConnection] = []
    // frame assembly
    struct Partial { var count: Int; var parts: [Int: (FrameHeader, [Rect])]; var lastRx: UInt64 }
    var partial: [UInt64: Partial] = [:]
    var nextApply: UInt64 = 1
    var latestApplied: UInt64 = 0
    var lastPresented: UInt64 = 0
    var presentTimer: DispatchSourceTimer?
    var ticks = 0
    init(_ c: NWConnection) { control = c }
}
var session: Session?
var violations = 0
var lockoutUntil = Date.distantPast
var canvas: [UInt8] = opt.canvas ? [UInt8](repeating: 0, count: opt.w * opt.h * 4) : []

struct Stats { var audioPackets = 0, audioGapMs = 0.0; var applied = 0, presented = 0, bytes = 0, parts = 0, full = 0, refine = 0, bgra = 0, nv12 = 0, hevc = 0, applyMs = 0.0, maxAhead = 0 }
var stats = Stats()
var audioLastTs: UInt64 = 0, audioLastSeq: UInt32? = nil

func violation(_ s: String) {
    violations += 1
    log("PROTOCOL VIOLATION: \(s)")
    if let ses = session {
        sendControl(ses.control, ErrorMsg(code: "protocol", msg: s))
        endSession("protocol violation")
    }
}

func endSession(_ why: String) {
    guard let s = session else { return }
    log("session ended: \(why)")
    s.presentTimer?.cancel()
    audioLastSeq = nil; audioLastTs = 0
    s.video.forEach { $0.cancel() }
    s.control.cancel()
    session = nil
}

// MARK: control

func handleControl(_ s: Session, _ type: String, _ json: Data) {
    let now = PLClock.now()
    do {
        switch type {
        case "hello":
            let h = try ControlFrame.decode(Hello.self, json)
            guard h.proto == Int(PL.protoVersion) else { sendControl(s.control, ErrorMsg(code: "proto")); endSession("proto"); return }
            guard UUID(uuidString: h.sender_id) != nil else { violation("bad sender_id"); return }
            s.senderID = h.sender_id
            s.senderName = h.name
            s.filesOnly = h.files_only ?? false
            if s.filesOnly && opt.filesRoot == nil { sendControl(s.control, ErrorMsg(code: "no_files", msg: "file exchange is off")); endSession("files-only without file exchange"); return }
            let ack = HelloAck(receiver_id: receiverID.wire, name: "Mock Receiver",
                               display: DisplayInfo(w: opt.w, h: opt.h, hz: opt.hz), caps: ["nv12", "bgra"] + (opt.filesRoot != nil ? ["files"] : []),
                               stripes: max(1, min(opt.stripes, h.max_stripes)), max_inflight: opt.maxInflight,
                               paired: peers[h.sender_id] != nil, receiver_nonce: s.receiverNonce)
            sendControl(s.control, ack)
            log("hello from \(h.name) (\(h.os)), paired=\(ack.paired)\(s.filesOnly ? ", files-only" : "")")
        case "pair_begin":
            guard Date() >= lockoutUntil else { sendControl(s.control, ErrorMsg(code: "pair_failed", msg: "locked out")); return }
            let m = try ControlFrame.decode(PairBegin.self, json)
            guard let sid = s.senderID, let sUUID = UUID(uuidString: sid) else { violation("pair_begin before hello"); return }
            let priv = Curve25519.KeyAgreement.PrivateKey()
            let pn = PLCrypto.randomNonce()
            let shared = try PLCrypto.sharedSecret(privateKey: priv, peerPublic: m.sender_pub)
            let t = PLCrypto.transcript(senderID: sUUID, receiverID: receiverID, senderPub: m.sender_pub,
                                        receiverPub: priv.publicKey.rawRepresentation, senderNonce: m.sender_nonce, pairNonce: pn)
            let sas = PLCrypto.sas(shared: shared, transcript: t)
            s.pairing = (priv, t, PLCrypto.psk(shared: shared, transcript: t))
            sendControl(s.control, PairOffer(receiver_pub: priv.publicKey.rawRepresentation, pair_nonce: pn))
            log("PAIRING CODE: \(sas)")
            if let f = opt.sasFile { try? sas.write(toFile: f, atomically: true, encoding: .utf8) }
        case "pair_confirm":
            let m = try ControlFrame.decode(PairConfirm.self, json)
            guard let p = s.pairing, let sid = s.senderID else { violation("pair_confirm without pair_begin"); return }
            guard PLCrypto.equal(m.mac, PLCrypto.pairConfirmMAC(psk: p.psk, transcript: p.transcript)) else {
                lockoutUntil = Date().addingTimeInterval(10)
                sendControl(s.control, ErrorMsg(code: "pair_failed")); endSession("pair_failed"); return
            }
            peers[sid] = p.psk; savePeers()
            sendControl(s.control, PairDone(mac: PLCrypto.pairDoneMAC(psk: p.psk, transcript: p.transcript)))
            log("paired with \(sid)")
        case "pair_cancel":
            endSession("sender cancelled pairing")
        case "auth":
            let m = try ControlFrame.decode(Auth.self, json)
            guard let sid = s.senderID, let psk = peers[sid],
                  PLCrypto.equal(m.mac, PLCrypto.authMAC(psk: psk, receiverNonce: s.receiverNonce, senderNonce: m.sender_nonce)) else {
                sendControl(s.control, ErrorMsg(code: "auth_failed")); endSession("auth_failed"); return
            }
            let sidU = UUID()
            s.sessionID = sidU
            s.sessionKey = PLCrypto.sessionKey(psk: psk, receiverNonce: s.receiverNonce, senderNonce: m.sender_nonce)
            sendControl(s.control, AuthOK(session_id: sidU.wire,
                                          mac: PLCrypto.authOKMAC(psk: psk, receiverNonce: s.receiverNonce, senderNonce: m.sender_nonce)))
            log("authenticated, session \(sidU.wire)")
        case "start":
            let m = try ControlFrame.decode(Start.self, json)
            guard !s.filesOnly else { violation("start in a files-only session"); return }
            guard s.sessionKey != nil else { violation("start before auth"); return }
            guard m.w == opt.w, m.h == opt.h else { violation("start size \(m.w)x\(m.h) != display"); return }
            s.started = true
            sendControl(s.control, Started())
            sendControl(s.control, Brightness(value: 0.8))
            sendControl(s.control, Volume(value: 0.5, muted: false))
            startPresentTimer(s)
            if opt.byeAfter > 0 {
                q.asyncAfter(deadline: .now() + opt.byeAfter) {
                    guard session === s else { return }
                    log("sending bye (--bye-after)")
                    sendControl(s.control, Bye(reason: "disconnected on the receiver"))
                    q.asyncAfter(deadline: .now() + 0.2) { endSession("bye sent") }
                }
            }
        case "ping":
            let m = try ControlFrame.decode(Ping.self, json)
            sendControl(s.control, Pong(t1: m.t1, t2: now, t3: PLClock.now()))
        case "set_brightness":
            let m = try ControlFrame.decode(SetBrightness.self, json)
            log(String(format: "brightness -> %.2f", m.value))
            sendControl(s.control, Brightness(value: m.value))
        case "set_volume":
            let m = try ControlFrame.decode(SetVolume.self, json)
            log(String(format: "volume -> %.2f%@", m.value, m.muted ? " (muted)" : ""))
            sendControl(s.control, Volume(value: m.value, muted: m.muted))
        case "bye":
            endSession("bye from sender")
        default:
            break
        }
    } catch { violation("bad \(type): \(error)") }
}

func startPresentTimer(_ s: Session) {
    let t = DispatchSource.makeTimerSource(queue: q)
    let period = UInt64(1_000_000_000 / opt.hz)
    t.schedule(deadline: .now(), repeating: .nanoseconds(Int(period)), leeway: .microseconds(200))
    t.setEventHandler {
        guard session === s else { return }
        let now = PLClock.now()
        if s.latestApplied > s.lastPresented {
            s.lastPresented = s.latestApplied
            stats.presented += 1
            sendControl(s.control, FramePresented(seq: s.latestApplied, present_ns: now))
        }
        s.ticks += 1
        if s.ticks % opt.hz == 0 { sendControl(s.control, VBlank(period_ns: period, last_ns: now)) }
    }
    t.resume()
    s.presentTimer = t
}

// MARK: video

func handlePart(_ s: Session, _ h: FrameHeader, _ rects: [Rect], rx: UInt64) {
    guard s.started else { violation("video before started"); return }
    guard Int(h.canvasW) == opt.w, Int(h.canvasH) == opt.h else { violation("canvas size mismatch"); return }
    guard h.seq >= s.nextApply else { violation("seq \(h.seq) already applied"); return }
    if s.partial[h.seq] == nil {
        // flow control check: frames started but not acknowledged
        let ahead = Int(h.seq - (s.nextApply - 1))
        stats.maxAhead = max(stats.maxAhead, ahead)
        if ahead > opt.maxInflight + s.partial.count { violation("sender exceeded max_inflight (\(ahead))"); return }
    }
    var p = s.partial[h.seq] ?? Session.Partial(count: Int(h.partCount), parts: [:], lastRx: rx)
    guard p.count == Int(h.partCount) else { violation("part_count changed within frame \(h.seq)"); return }
    guard p.parts[Int(h.partIndex)] == nil else { violation("duplicate part \(h.partIndex) of \(h.seq)"); return }
    p.parts[Int(h.partIndex)] = (h, rects)
    p.lastRx = max(p.lastRx, rx)
    s.partial[h.seq] = p
    stats.parts += 1
    stats.bytes += Int(h.payloadLen) + FrameHeader.size
    while let f = s.partial[s.nextApply], f.parts.count == f.count {
        s.partial.removeValue(forKey: s.nextApply)
        apply(s, seq: s.nextApply, f)
        s.nextApply += 1
    }
}

func apply(_ s: Session, seq: UInt64, _ f: Session.Partial) {
    let t0 = PLClock.now()
    let headers = f.parts.values.map(\.0)
    let flags = headers[0].flags
    guard headers.allSatisfy({ $0.flags == flags && $0.kind == headers[0].kind }) else { violation("parts of \(seq) disagree"); return }
    if seq == 1 && !flags.contains(.full) { violation("first frame is not FULL") ; return }
    var area = 0
    var seen: [(Int, Int, Int, Int)] = []
    for (_, (_, rects)) in f.parts {
        for r in rects {
            let d = r.desc
            let rr = (Int(d.x), Int(d.y), Int(d.w), Int(d.h))
            for o in seen where rr.0 < o.0 + o.2 && o.0 < rr.0 + rr.2 && rr.1 < o.1 + o.3 && o.1 < rr.1 + rr.3 {
                violation("overlapping rects in frame \(seq)"); return
            }
            seen.append(rr)
            area += rr.2 * rr.3
            if d.format == .bgra8 { stats.bgra += 1 } else { stats.nv12 += 1 }
            if opt.canvas { paint(r) }
        }
    }
    if headers[0].kind != .rects { stats.hevc += 1 }
    if flags.contains(.full) {
        stats.full += 1
        if area != opt.w * opt.h { violation("FULL frame \(seq) covers \(area) px, not the whole canvas"); return }
    }
    if flags.contains(.refine) { stats.refine += 1 }
    s.latestApplied = seq
    stats.applied += 1
    let now = PLClock.now()
    stats.applyMs += Double(now - t0) / 1e6
    sendControl(s.control, FrameApplied(seq: seq, rx_ns: f.lastRx, applied_ns: now))
}

/// Applies one rect to the BGRA canvas (NV12 -> RGB with BT.709 full range, nearest chroma).
func paint(_ r: Rect) {
    let d = r.desc, W = opt.w
    let x0 = Int(d.x), y0 = Int(d.y), w = Int(d.w), h = Int(d.h)
    canvas.withUnsafeMutableBufferPointer { cv in
        r.data.withUnsafeBytes { src in
            let s = src.bindMemory(to: UInt8.self)
            if d.format == .bgra8 {
                for y in 0..<h { memcpy(cv.baseAddress! + ((y0 + y) * W + x0) * 4, s.baseAddress! + y * w * 4, w * 4) }
            } else if d.format == .nv12 {
                for y in 0..<h {
                    for x in 0..<w {
                        let Y = Double(s[y * w + x]) / 255
                        let ci = w * h + (y / 2) * w + (x / 2) * 2
                        let cb = (Double(s[ci]) - 128) / 255, cr = (Double(s[ci + 1]) - 128) / 255
                        let R = Y + 1.5748 * cr, B = Y + 1.8556 * cb
                        let G = (Y - 0.2126 * R - 0.0722 * B) / 0.7152
                        let o = ((y0 + y) * W + x0 + x) * 4
                        cv[o] = UInt8(max(0, min(255, (B * 255).rounded())))
                        cv[o + 1] = UInt8(max(0, min(255, (G * 255).rounded())))
                        cv[o + 2] = UInt8(max(0, min(255, (R * 255).rounded())))
                        cv[o + 3] = 255
                    }
                }
            }
        }
    }
}

func writeSnapshot(_ path: String) {
    let ctx = canvas.withUnsafeMutableBytes { p in
        CGContext(data: p.baseAddress, width: opt.w, height: opt.h, bitsPerComponent: 8, bytesPerRow: opt.w * 4,
                  space: CGColorSpace(name: CGColorSpace.displayP3)!,
                  bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
    }
    guard let img = ctx?.makeImage(),
          let dst = CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, UTType.png.identifier as CFString, 1, nil) else { return }
    CGImageDestinationAddImage(dst, img, nil)
    CGImageDestinationFinalize(dst)
    log("snapshot written to \(path)")
}

func readVideo(_ c: NWConnection) {
    Task.detached {
        do {
            let hello = try ChannelHello.decode(try await receiveExactly(c, ChannelHello.size))
            let ok: Bool = q.sync {
                guard let s = session, let key = s.sessionKey, hello.sessionID == s.sessionID, hello.channel == .video,
                      PLCrypto.equal(hello.token, PLCrypto.videoToken(sessionKey: key, stripe: hello.stripeIndex)) else { return false }
                s.video.append(c)
                return true
            }
            guard ok else { log("video channel rejected (bad token/session)"); c.cancel(); return }
            log("video stripe \(hello.stripeIndex)/\(hello.stripeCount) attached")
            while true {
                let h = try FrameHeader.decode(try await receiveExactly(c, FrameHeader.size))
                let payload = h.payloadLen > 0 ? try await receiveExactly(c, Int(h.payloadLen)) : Data()
                let rx = PLClock.now()
                let rects = h.kind == .rects ? try RectsPayload.decode(payload, count: Int(h.rectCount), canvasW: h.canvasW, canvasH: h.canvasH) : []
                q.async { if let s = session { handlePart(s, h, rects, rx: rx) } }
            }
        } catch let e as WireError {
            q.async { violation("video stream: \(e)") }
        } catch {
            c.cancel()
        }
    }
}

func readAudio(_ c: NWConnection) {
    Task.detached {
        do {
            let hello = try ChannelHello.decode(try await receiveExactly(c, ChannelHello.size))
            let ok: Bool = q.sync {
                guard let s = session, let key = s.sessionKey, hello.sessionID == s.sessionID, hello.channel == .audio,
                      PLCrypto.equal(hello.token, PLCrypto.audioToken(sessionKey: key)) else { return false }
                return true
            }
            guard ok else { log("audio channel rejected (bad token/session)"); c.cancel(); return }
            log("audio channel attached")
            while true {
                let h = try AudioHeader.decode(try await receiveExactly(c, AudioHeader.size))
                guard h.channels == 2, h.sampleRate == 48000,
                      Int(h.payloadLen) == Int(h.frames) * 2 * (h.format == .s16le ? 2 : 4) else { q.async { violation("bad audio header") }; return }
                _ = try await receiveExactly(c, Int(h.payloadLen))
                q.async {
                    if let last = audioLastSeq, h.seq != last &+ 1 { violation("audio seq gap \(last) -> \(h.seq)") }
                    if audioLastTs != 0 { stats.audioGapMs = max(stats.audioGapMs, Double(Int64(h.captureTsNs) - Int64(audioLastTs)) / 1e6) }
                    audioLastSeq = h.seq; audioLastTs = h.captureTsNs
                    stats.audioPackets += 1
                }
            }
        } catch let e as WireError {
            q.async { violation("audio stream: \(e)") }
        } catch { c.cancel() }
    }
}

// MARK: files (PROTOCOL.md §5.7, receiving side)

var filesReceived: [String: Bool] = [:]       // paths stored in this run (an incoming edit of one replaces it)
var filesStored = 0

func fileViolation(_ c: NWConnection, _ s: String) {
    q.async { violations += 1; log("PROTOCOL VIOLATION (files): \(s)") }
    if let d = try? FileMsg.error(id: nil, code: "aborted", msg: s).record() { c.send(content: d, completion: .idempotent) }
    c.cancel()
}

func readFiles(_ c: NWConnection, root: URL) {
    Task.detached {
        func send(_ m: FileMsg) { if let d = try? m.record() { c.send(content: d, completion: .idempotent) } }
        struct Open { var rel: String, target: URL, fh: FileHandle, size: UInt64, mtime: UInt64, written: UInt64, acked: UInt64 }
        var open: [UInt32: Open] = [:]
        var lastID: UInt32 = 0
        do {
            let hello = try ChannelHello.decode(try await receiveExactly(c, ChannelHello.size))
            let (ok, peer): (Bool, String) = q.sync {
                guard let s = session, let key = s.sessionKey, hello.sessionID == s.sessionID, hello.channel == .files,
                      PLCrypto.equal(hello.token, PLCrypto.filesToken(sessionKey: key)) else { return (false, "") }
                return (true, s.senderName)
            }
            guard ok else { log("files channel rejected (bad token/session)"); c.cancel(); return }
            log("files channel attached")
            while true {
                let lenBytes = try await receiveExactly(c, 4)
                let len = Int(lenBytes.withUnsafeBytes { $0.loadUnaligned(as: UInt32.self) }.littleEndian)
                guard len >= 1, len <= FilesWire.maxRecordLen else { fileViolation(c, "record length \(len)"); return }
                var rec = lenBytes + (try await receiveExactly(c, len))
                guard let r = try? FilesRecord.split(&rec) else { fileViolation(c, "malformed record"); return }
                switch r {
                case .json(let j):
                    guard let m = try? FileMsg.parse(j) else { fileViolation(c, "malformed JSON record"); return }
                    switch m {
                    case .offer(let id, let path, let size, let mtime, let base):
                        guard id > lastID, open[id] == nil else { fileViolation(c, "offer id \(id) not increasing"); return }
                        lastID = id
                        guard FilesWire.validPath(path) else { send(.error(id: id, code: "bad_path", msg: path)); continue }
                        var target = root.appendingPathComponent(path)
                        var st = stat()
                        var rel = path
                        if stat(target.path, &st) == 0 {
                            let mt = UInt64(st.st_mtimespec.tv_sec) * 1_000_000_000 + UInt64(st.st_mtimespec.tv_nsec)
                            if UInt64(st.st_size) == size && mt == mtime { send(.skip(id: id)); continue }
                            if filesReceived[path] == nil && base == nil {          // an independent clash: keep both
                                let ns = path as NSString, name = ns.lastPathComponent
                                var stem = name, ext = ""
                                if let d = name.lastIndex(of: "."), d != name.startIndex { stem = String(name[..<d]); ext = String(name[d...]) }
                                let copy = "\(stem) (from \(peer))\(ext)"
                                rel = ns.deletingLastPathComponent.isEmpty ? copy : ns.deletingLastPathComponent + "/" + copy
                                target = root.appendingPathComponent(rel)
                            }
                        }
                        try? FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
                        let partial = FilesWire.partialName(target)
                        FileManager.default.createFile(atPath: partial.path, contents: nil)
                        guard let fh = try? FileHandle(forWritingTo: partial) else { send(.error(id: id, code: "io", msg: "")); continue }
                        open[id] = Open(rel: rel, target: target, fh: fh, size: size, mtime: mtime, written: 0, acked: 0)
                        send(.accept(id: id, offset: 0))
                    case .done(let id):
                        guard let o = open.removeValue(forKey: id) else { fileViolation(c, "file_done for unknown id \(id)"); return }
                        guard o.written == o.size else { fileViolation(c, "file_done after \(o.written) of \(o.size) bytes"); return }
                        try? o.fh.synchronize(); try? o.fh.close()
                        var times = [timespec(tv_sec: 0, tv_nsec: Int(UTIME_OMIT)), timespec(tv_sec: Int(o.mtime / 1_000_000_000), tv_nsec: Int(o.mtime % 1_000_000_000))]
                        let pp = FilesWire.partialName(o.target).path
                        let fd = Darwin.open(pp, O_WRONLY); if fd >= 0 { futimens(fd, &times); Darwin.close(fd) }
                        guard rename(pp, o.target.path) == 0 else { send(.error(id: id, code: "io", msg: "rename")); continue }
                        q.async { filesReceived[o.rel] = true; filesStored += 1 }
                        log("file stored: \(o.rel) (\(o.size) bytes)")
                        send(.ok(id: id))
                    case .error: return
                    default: break
                    }
                case .data(let h, let data):
                    guard var o = open[h.fileID] else { fileViolation(c, "data for unknown file \(h.fileID)"); return }
                    guard h.offset == o.written else { fileViolation(c, "data offset \(h.offset) != \(o.written)"); return }
                    guard o.written + UInt64(data.count) <= o.size else { fileViolation(c, "data beyond the offered size"); return }
                    // The sender must stay within the 8 MiB window of unacked data.
                    guard o.written + UInt64(data.count) - o.acked <= FilesWire.window + UInt64(FilesWire.maxData) else { fileViolation(c, "unacked window exceeded"); return }
                    try? o.fh.write(contentsOf: data)
                    o.written += UInt64(data.count)
                    if o.written - o.acked >= FilesWire.ackEvery { o.acked = o.written; send(.ack(id: h.fileID, offset: o.acked)) }
                    open[h.fileID] = o
                }
            }
        } catch { c.cancel() }
        for (_, o) in open { try? o.fh.close(); try? FileManager.default.removeItem(at: FilesWire.partialName(o.target)) }
    }
}

// MARK: listeners

func listener(port: UInt16, advertise: Bool) throws -> NWListener {
    let tcp = NWProtocolTCP.Options(); tcp.noDelay = true
    let p = NWParameters(tls: nil, tcp: tcp)
    p.requiredLocalEndpoint = .hostPort(host: NWEndpoint.Host(opt.bind), port: NWEndpoint.Port(rawValue: port)!)
    p.allowLocalEndpointReuse = true
    let l = try NWListener(using: p)
    if advertise {
        let txt = NWTXTRecord(["v": "1", "id": receiverID.wire, "name": "Mock Receiver", "w": "\(opt.w)", "h": "\(opt.h)",
                               "hz": "\(opt.hz)", "fmt": "nv12,bgra", "vp": "\(opt.vport)", "ap": "\(PL.portAudio)", "busy": "0"])
        l.service = NWListener.Service(name: "Mock Receiver", type: PL.mdnsService, txtRecord: txt)
    }
    return l
}

let controlL = try listener(port: opt.port, advertise: opt.advertise)
controlL.newConnectionHandler = { c in
    c.start(queue: q)
    q.async {
        if session != nil { sendControl(c, ErrorMsg(code: "busy")); c.cancel(); return }
        let s = Session(c)
        session = s
        log("control connection from \(c.endpoint)")
        Task.detached {
            var buf = Data()
            do {
                while true {
                    let d: Data = try await withCheckedThrowingContinuation { k in
                        c.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { d, _, done, e in
                            if let e { k.resume(throwing: e) } else if let d, !d.isEmpty { k.resume(returning: d) }
                            else { k.resume(throwing: NSError(domain: done ? "closed" : "empty", code: 0)) }
                        }
                    }
                    buf.append(d)
                    while let json = try ControlFrame.split(&buf) {
                        let t = try ControlFrame.type(of: json)
                        q.async { if session === s { handleControl(s, t, json) } }
                    }
                }
            } catch {
                q.async { if session === s { endSession("control closed") } }
            }
        }
    }
}
controlL.stateUpdateHandler = { st in if case .failed(let e) = st { log("control listener failed: \(e)"); exit(1) } }
controlL.start(queue: q)

let videoL = try listener(port: opt.vport, advertise: false)
videoL.newConnectionHandler = { c in c.start(queue: DispatchQueue(label: "mock.video")); readVideo(c) }
videoL.start(queue: q)

let audioL = try listener(port: opt.vport + 1, advertise: false)
audioL.newConnectionHandler = { c in c.start(queue: DispatchQueue(label: "mock.audio")); readAudio(c) }
audioL.start(queue: q)
if let fr = opt.filesRoot {
    let root = URL(fileURLWithPath: (fr as NSString).expandingTildeInPath)
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    let filesL = try listener(port: opt.filesPort, advertise: false)
    filesL.newConnectionHandler = { c in c.start(queue: DispatchQueue(label: "mock.files")); readFiles(c, root: root) }
    filesL.start(queue: q)
    log("file exchange on: port \(opt.filesPort) into \(root.path)")
}
log("listening on [\(opt.bind)]:\(opt.port) (video \(opt.vport)), display \(opt.w)x\(opt.h)@\(opt.hz), stripes \(opt.stripes)")

// stats
let statsTimer = DispatchSource.makeTimerSource(queue: q)
statsTimer.schedule(deadline: .now() + 1, repeating: 1)
statsTimer.setEventHandler {
    guard session?.started == true || stats.parts > 0 else { return }
    let s = stats
    log(String(format: "applied %3d presented %3d | %6.2f Gbit/s, %d parts | full %d refine %d | rects bgra %d nv12 %d | apply %.2f ms avg | ahead max %d | audio %d pkt/s (max ts step %.1f ms) | violations %d",
               s.applied, s.presented, Double(s.bytes) * 8 / 1e9, s.parts, s.full, s.refine, s.bgra, s.nv12,
               s.applied > 0 ? s.applyMs / Double(s.applied) : 0, s.maxAhead, s.audioPackets, s.audioGapMs, violations))
    stats = Stats()
}
statsTimer.resume()

func finish() -> Never {
    q.sync {
        if let p = opt.snapshot { writeSnapshot(p) }
        endSession("mock receiver exiting")
    }
    log("violations: \(violations), files stored: \(filesStored)")
    exit(violations == 0 ? 0 : 3)
}
signal(SIGINT, SIG_IGN)
let sig = DispatchSource.makeSignalSource(signal: SIGINT, queue: .main)
sig.setEventHandler { finish() }
sig.resume()
if opt.seconds > 0 { DispatchQueue.main.asyncAfter(deadline: .now() + opt.seconds) { finish() } }
dispatchMain()
