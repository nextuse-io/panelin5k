// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// The receiver daemon for macOS: everything in PROTOCOL.md except putting pixels on the glass (that is the
// FrameSink). Same behaviour as linux/receiver (README "panelin5k-receiver"):
// - listens only on the Thunderbolt Bridge interface (default bridge0; listeners follow the interface),
//   or on one explicit address for development (`bindHost`);
// - Bonjour _panelin5k._tcp with the TXT keys of PROTOCOL.md §2, `busy` follows the session;
// - hello, pairing (X25519 numeric comparison, code shown by the UI, 10 s lockout after a bad confirm),
//   auth, start, ping/pong, 3 s liveness, error/bye; one sender at a time;
// - video/audio channels need a valid channel token; part i must arrive on stripe i % stripes;
// - frames reassembled per seq and applied strictly in order; any protocol violation sends `error` and
//   ends the session; frame_applied per frame, frame_presented/vblank from the sink, stats once a second.
import Foundation
import Network
import CryptoKit
import Panelin5KFiles
import Panelin5KProtocol

public struct ReceiverConfig: Sendable {
    public var receiverID: UUID
    public var name: String
    /// Interface to listen on (Thunderbolt Bridge). nil: every interface (development only).
    public var interfaceName: String? = "bridge0"
    /// Development: listen on this one address instead (e.g. "::1"); no interface watching.
    public var bindHost: String?
    public var port = PL.portControl, videoPort = PL.portVideo, audioPort = PL.portAudio
    public var stripes = 2, maxInflight = 2
    public var advertise = true
    /// Offer the `input` capability (the receiver's keyboard and mouse drive the sender).
    public var input = true
    /// Offer file exchange (docs/file-exchange.md) when the user's "File exchange" switch (FilesSettings) is on too.
    public var files = true
    public var filesPort = PL.portFiles
    /// Development/tests: also write the pairing code to this file (like mock-receiver --sas-file).
    public var sasFile: String?
    public init(receiverID: UUID, name: String) { self.receiverID = receiverID; self.name = name }
}

public enum ReceiverState: Equatable, Sendable {
    case off
    case waiting
    case pairing(sender: String, code: String)
    case connected(sender: String)
    public var label: String {
        switch self {
        case .off: return "off"
        case .waiting: return "idle"
        case .pairing: return "pairing"
        case .connected: return "connected"
        }
    }
}

public struct ReceiverStatus: Equatable, Sendable {
    public var state: ReceiverState = .off
    public var listening: String = "not listening"
    public var senderID: String?
    public var stats = SessionStats.Snapshot()
    public var audio = AudioStatus()
    public var peers: [PeerInfo] = []
    public var linkHint: String?
    /// The sender accepts keyboard and mouse from this receiver (`input_state` on), or why not.
    public var inputAllowed = false
    public var inputWhy: String?
    /// The sender understands relative motion (`input_rel`), so the pointer can travel over all its screens.
    public var inputRel = false
    /// File exchange runs for this session (the drop folder, and progress while files move).
    public var filesFolder: String?
    public var files: FilesStatus?
    /// A files-only session is up (the sender's name): no picture, the screen stays as it is.
    public var filesOnly: String?
    public init() {}
}

/// Brightness and volume of the receiving Mac. Values 0...1.
public protocol ReceiverControls: AnyObject {
    var brightness: Double? { get }
    func setBrightness(_ v: Double)
    var volume: (value: Double, muted: Bool)? { get }
    func setVolume(_ v: Double, muted: Bool)
    /// Called on any thread when a level changed on this Mac (keys, Control Centre, other apps).
    var onChange: (() -> Void)? { get set }
}

public final class ReceiverServer: @unchecked Sendable {
    public let config: ReceiverConfig
    public let sink: FrameSink
    public var controls: ReceiverControls? { didSet { controls?.onChange = { [weak self] in self?.q.async { self?.reportLevels(force: false) } } } }
    public var audioOutput: AudioOutput?
    public var ext: ReceiverExtension?
    /// Status for the panels, on the main queue.
    public var onStatus: ((ReceiverStatus) -> Void)?
    /// Files arrived from the sender, grouped (a burst is reported once): `(sender name, files)`. Main queue.
    public var onFilesReceived: ((String, [URL]) -> Void)?

    let q = DispatchQueue(label: "panelin5k.receiver", qos: .userInteractive)
    private let peers = PeerStore(directory: ReceiverPaths.supportDir)
    private var listeners: [NWListener] = []
    private var monitor: DispatchSourceTimer?
    private var currentInterface: NWInterface?
    private var receiving = false
    private var session: Session?
    private var lockoutUntil = Date.distantPast
    private var status = ReceiverStatus()
    private var timer: DispatchSourceTimer?
    private var exchange: FileExchange?
    private var burst: [URL] = []
    private var burstPeer = ""
    private var burstTimer: DispatchWorkItem?

    public init(config: ReceiverConfig, sink: FrameSink) {
        self.config = config
        self.sink = sink
        FilesLog.sink = { ReceiverLog.write($0) }
        sink.onPresented = { [weak self] seq, t in self?.q.async { self?.presented(seq, t) } }
        sink.onVBlank = { [weak self] p, l in self?.q.async { self?.vblank(p, l) } }
    }

    // MARK: public control (any thread)

    public func start() { q.async { self.setReceiving(true) } }
    public func setReceivingAsync(_ on: Bool) { q.async { self.setReceiving(on) } }
    /// Ends the session; the sender gets `bye` first, so it does not reconnect at once.
    public func disconnect() { q.async { self.byeAndEnd("disconnected on the receiver") } }
    public func forget(_ id: String?) {
        q.async {
            if let s = self.session, let sid = s.senderID, id == nil || id == sid { self.byeAndEnd("pairing removed on the receiver") }
            let n = self.peers.forget(id)
            self.ext?.forgot(id)
            ReceiverLog.write("forgot \(n) paired sender(s)")
            self.publish()
        }
    }
    /// Closes the session without `bye`, so the sender reconnects by itself (e.g. the display size changed).
    public func dropSession(_ reason: String) { q.async { self.updateBusy(); self.endSession(reason) } }
    /// Keyboard and mouse to the sender (PROTOCOL.md §5.5). Dropped unless a session runs and the sender has
    /// said `input_state` on, so nothing is ever sent before that.
    public func sendInput<T: Encodable>(_ m: T) {
        q.async { if let s = self.session, s.started, s.inputAllowed { self.send(s, m) } }
    }

    /// The canvas was lost (display change): ask the sender for a full frame.
    public func requestFull() { q.async { if let s = self.session, s.started { self.send(s, RequestFull()) } } }
    // MARK: listening

    private func setReceiving(_ on: Bool) {
        guard on != receiving else { return }
        receiving = on
        if on {
            if let h = config.bindHost { startListeners(host: h, interface: nil) }
            else if let name = config.interfaceName { watchInterface(name) }
            else { startListeners(host: nil, interface: nil) }
            if timer == nil {
                let t = DispatchSource.makeTimerSource(queue: q)
                t.schedule(deadline: .now() + 0.5, repeating: 0.5)
                t.setEventHandler { [weak self] in self?.tick() }
                t.resume(); timer = t
            }
        } else {
            byeAndEnd("receiving turned off on the receiver")
            monitor?.cancel(); monitor = nil
            stopListeners()
            status.state = .off
        }
        publish()
    }

    /// Polls the interface once a second (NWPathMonitor never lists bridge0 while Wi-Fi is up).
    private func watchInterface(_ name: String) {
        let t = DispatchSource.makeTimerSource(queue: q)
        t.schedule(deadline: .now(), repeating: 1)
        t.setEventHandler { [weak self] in
            guard let self else { return }
            let iface = NetInterface.named(name)
            if let iface, self.listeners.isEmpty || self.currentInterface?.name != iface.name {
                self.stopListeners()
                self.startListeners(host: nil, interface: iface)
            } else if iface == nil, !self.listeners.isEmpty {
                ReceiverLog.write("\(name) went down")
                self.endSession("link down on \(name)")
                self.stopListeners()
                self.currentInterface = nil
                self.status.listening = "waiting for \(name) (Thunderbolt cable)"
                self.publish()
            }
        }
        t.resume()
        monitor = t
        status.listening = "waiting for \(name) (Thunderbolt cable)"
    }

    private func startListeners(host: String?, interface: NWInterface?) {
        currentInterface = interface
        do {
            let c = try makeListener(port: config.port, host: host, interface: interface)
            c.newConnectionHandler = { [weak self] conn in self?.acceptControl(conn) }
            if config.advertise { c.service = service() }
            let v = try makeListener(port: config.videoPort, host: host, interface: interface)
            v.newConnectionHandler = { [weak self] conn in self?.acceptChannel(conn, video: true) }
            let a = try makeListener(port: config.audioPort, host: host, interface: interface)
            a.newConnectionHandler = { [weak self] conn in self?.acceptChannel(conn, video: false) }
            listeners = [c, v, a]
            for l in listeners {
                l.stateUpdateHandler = { [weak self] st in
                    if case .failed(let e) = st {
                        ReceiverLog.write("listener failed: \(e); retrying in 2 s")
                        self?.q.asyncAfter(deadline: .now() + 2) { [weak self] in
                            guard let self, self.receiving else { return }
                            self.stopListeners(); self.startListeners(host: host, interface: self.currentInterface)
                        }
                    }
                }
                l.start(queue: q)
            }
            let where_ = host.map { "[\($0)]" } ?? interface?.name ?? "all interfaces"
            status.listening = "listening on \(where_) (\(config.port), \(config.videoPort), \(config.audioPort))"
            ReceiverLog.write(status.listening)
            if status.state == .off { status.state = .waiting }
        } catch {
            ReceiverLog.write("cannot listen: \(error)")
            status.listening = "cannot listen: \(error)"
        }
        publish()
    }

    private func stopListeners() {
        listeners.forEach { $0.cancel() }
        listeners = []
    }

    private func makeListener(port: UInt16, host: String?, interface: NWInterface?) throws -> NWListener {
        let tcp = NWProtocolTCP.Options(); tcp.noDelay = true
        let p = NWParameters(tls: nil, tcp: tcp)
        p.allowLocalEndpointReuse = true
        p.serviceClass = .interactiveVideo
        if let interface { p.requiredInterface = interface }
        if let host {   // the port is part of the local endpoint then; giving it twice is EINVAL
            p.requiredLocalEndpoint = .hostPort(host: NWEndpoint.Host(host), port: NWEndpoint.Port(rawValue: port)!)
            return try NWListener(using: p)
        }
        return try NWListener(using: p, on: NWEndpoint.Port(rawValue: port)!)
    }

    private func service() -> NWListener.Service {
        let d = sink.display
        let txt = NWTXTRecord(["v": "\(PL.protoVersion)", "id": config.receiverID.wire, "name": config.name,
                               "w": "\(d.w)", "h": "\(d.h)", "hz": "\(d.hz)", "fmt": "nv12,bgra",
                               "vp": "\(config.videoPort)", "ap": "\(config.audioPort)", "busy": session == nil ? "0" : "1"])
        return NWListener.Service(name: config.name, type: PL.mdnsService, txtRecord: txt)
    }

    private func updateBusy() {
        guard config.advertise, let c = listeners.first else { return }
        c.service = service()
    }

    // MARK: control channel

    final class Session {
        let control: NWConnection
        var senderID: String?
        var senderName = "Mac"
        let receiverNonce = PLCrypto.randomNonce()
        var pairing: (transcript: Data, psk: Data)?
        var sessionID: UUID?
        var sessionKey: Data?
        var stripes = 1
        var started = false
        var assembler: FrameAssembler?
        var stats = SessionStats()
        var channels: [NWConnection] = []
        var lastRx = Date()
        var inputAllowed = false
        var senderFiles = false, filesOnly = false
        var rxBySeq: [UInt64: UInt64] = [:]
        var lastVBlankSent: UInt64 = 0
        var buffer = Data()
        var audio = AudioReceiveState()
        var levelsHoldUntil: [String: Date] = [:]
        var lastReported: (b: Double?, v: Double?, m: Bool?) = (nil, nil, nil)
        init(_ c: NWConnection) { control = c }
    }

    private func acceptControl(_ c: NWConnection) {
        c.start(queue: q)
        if session != nil || !receiving {
            c.send(content: try? ControlFrame.encode(ErrorMsg(code: "busy")), completion: .contentProcessed { _ in c.cancel() })
            return
        }
        let s = Session(c)
        session = s
        ReceiverLog.write("control connection from \(c.endpoint)")
        updateBusy()
        readControl(s)
    }

    private func readControl(_ s: Session) {
        s.control.receive(minimumIncompleteLength: 1, maximumLength: 1 << 20) { [weak self] d, _, done, e in
            guard let self, self.session === s else { return }
            if let d, !d.isEmpty {
                s.lastRx = Date()
                s.buffer.append(d)
                do {
                    while let json = try ControlFrame.split(&s.buffer) {
                        let t = try ControlFrame.type(of: json)
                        self.handleControl(s, t, json)
                        guard self.session === s else { return }
                    }
                } catch { self.violation(s, "control framing: \(error)"); return }
            }
            if e != nil || done { self.endSession(e.map { "control channel error: \($0)" } ?? "sender closed the connection"); return }
            self.readControl(s)
        }
    }

    private func send<T: Encodable>(_ s: Session, _ m: T) {
        if let d = try? ControlFrame.encode(m) { s.control.send(content: d, completion: .idempotent) }
    }

    private func sendJSON(_ s: Session, _ obj: [String: Any]) {
        guard let j = try? JSONSerialization.data(withJSONObject: obj), let d = try? ControlFrame.encode(json: j) else { return }
        s.control.send(content: d, completion: .idempotent)
    }

    private func violation(_ s: Session, _ why: String) {
        ReceiverLog.write("protocol error: \(why)")
        send(s, ErrorMsg(code: "protocol", msg: why))
        endSession("protocol error: \(why)")
    }

    private func handleControl(_ s: Session, _ type: String, _ json: Data) {
        do {
            switch type {
            case "hello":
                let h = try ControlFrame.decode(Hello.self, json)
                guard h.proto == Int(PL.protoVersion) else { send(s, ErrorMsg(code: "proto", msg: "receiver speaks protocol \(PL.protoVersion)")); endSession("protocol version \(h.proto)"); return }
                guard UUID(uuidString: h.sender_id) != nil else { violation(s, "bad sender_id"); return }
                s.senderID = h.sender_id; s.senderName = h.name
                s.stripes = max(1, min(config.stripes, h.max_stripes))
                let filesOn = config.files && FilesSettings.enabled
                s.senderFiles = h.caps.contains("files"); s.filesOnly = h.files_only ?? false
                if s.filesOnly && !(filesOn && s.senderFiles) {
                    send(s, ErrorMsg(code: "no_files", msg: "file exchange is off on this Mac"))
                    endSession("files-only session without file exchange"); return
                }
                let ack = HelloAck(receiver_id: config.receiverID.wire, name: config.name, display: sink.display,
                                   caps: ["nv12", "bgra"] + (config.input ? ["input"] : []) + (filesOn ? ["files"] : []) + (ext?.caps ?? []), stripes: s.stripes, max_inflight: config.maxInflight,
                                   paired: peers.psk(h.sender_id) != nil, receiver_nonce: s.receiverNonce)
                send(s, ack)
                ReceiverLog.write("hello from \(h.name) (\(h.os)), paired: \(ack.paired)\(s.filesOnly ? ", files only" : "")")
            case "pair_begin":
                guard Date() >= lockoutUntil else { send(s, ErrorMsg(code: "pair_failed", msg: "locked for 10 s after a wrong code")); return }
                let m = try ControlFrame.decode(PairBegin.self, json)
                guard let sid = s.senderID, let sU = UUID(uuidString: sid) else { violation(s, "pair_begin before hello"); return }
                let priv = Curve25519.KeyAgreement.PrivateKey()
                let pn = PLCrypto.randomNonce()
                let shared = try PLCrypto.sharedSecret(privateKey: priv, peerPublic: m.sender_pub)
                let t = PLCrypto.transcript(senderID: sU, receiverID: config.receiverID, senderPub: m.sender_pub,
                                            receiverPub: priv.publicKey.rawRepresentation, senderNonce: m.sender_nonce, pairNonce: pn)
                let code = PLCrypto.sas(shared: shared, transcript: t)
                s.pairing = (t, PLCrypto.psk(shared: shared, transcript: t))
                send(s, PairOffer(receiver_pub: priv.publicKey.rawRepresentation, pair_nonce: pn))
                status.state = .pairing(sender: s.senderName, code: code)
                ReceiverLog.write("pairing with \(s.senderName): code shown on screen")
                if let f = config.sasFile { try? code.write(toFile: f, atomically: true, encoding: .utf8) }
                publish()
            case "pair_confirm":
                let m = try ControlFrame.decode(PairConfirm.self, json)
                guard let p = s.pairing, let sid = s.senderID else { violation(s, "pair_confirm without pair_begin"); return }
                guard PLCrypto.equal(m.mac, PLCrypto.pairConfirmMAC(psk: p.psk, transcript: p.transcript)) else {
                    lockoutUntil = Date().addingTimeInterval(10)
                    send(s, ErrorMsg(code: "pair_failed")); endSession("pairing failed (wrong code)"); return
                }
                peers.add(sid, psk: p.psk, name: s.senderName)
                send(s, PairDone(mac: PLCrypto.pairDoneMAC(psk: p.psk, transcript: p.transcript)))
                s.pairing = nil
                status.state = .waiting
                ReceiverLog.write("paired with \(s.senderName) (\(sid))")
                publish()
            case "pair_cancel":
                endSession("sender cancelled pairing")
            case "auth":
                let m = try ControlFrame.decode(Auth.self, json)
                guard let sid = s.senderID, let psk = peers.psk(sid),
                      PLCrypto.equal(m.mac, PLCrypto.authMAC(psk: psk, receiverNonce: s.receiverNonce, senderNonce: m.sender_nonce)) else {
                    send(s, ErrorMsg(code: "auth_failed")); endSession("authentication failed"); return
                }
                let sidU = UUID()
                s.sessionID = sidU
                s.sessionKey = PLCrypto.sessionKey(psk: psk, receiverNonce: s.receiverNonce, senderNonce: m.sender_nonce)
                send(s, AuthOK(session_id: sidU.wire, mac: PLCrypto.authOKMAC(psk: psk, receiverNonce: s.receiverNonce, senderNonce: m.sender_nonce)))
                peers.seen(sid, name: s.senderName)
                startFiles(s)
            case "start":
                guard !s.filesOnly else { violation(s, "start in a files-only session"); return }
                let m = try ControlFrame.decode(Start.self, json)
                guard s.sessionKey != nil else { violation(s, "start before auth"); return }
                let d = sink.display
                guard m.w == d.w, m.h == d.h else { violation(s, "start \(m.w)x\(m.h) does not match the display \(d.w)x\(d.h)"); return }
                s.assembler = FrameAssembler(canvasW: d.w, canvasH: d.h, stripes: s.stripes, maxInflight: config.maxInflight)
                s.stats = SessionStats()
                s.started = true
                sink.sessionStarted()
                send(s, Started())
                reportLevels(force: true)
                status.state = .connected(sender: s.senderName)
                status.senderID = s.senderID
                ReceiverLog.write("session started with \(s.senderName): \(d.w)x\(d.h) @ \(d.hz) Hz, \(s.stripes) stripe(s)")
                publish()
            case "ping":
                let m = try ControlFrame.decode(Ping.self, json)
                let t2 = PLClock.now()
                send(s, Pong(t1: m.t1, t2: t2, t3: PLClock.now()))
            case "set_brightness":
                let m = try ControlFrame.decode(SetBrightness.self, json)
                guard let c = controls else { return }
                s.levelsHoldUntil["b"] = Date().addingTimeInterval(1)
                c.setBrightness(min(1, max(0, m.value)))
                s.lastReported.b = m.value
                send(s, Brightness(value: m.value))
            case "set_volume":
                let m = try ControlFrame.decode(SetVolume.self, json)
                guard let c = controls else { return }
                s.levelsHoldUntil["v"] = Date().addingTimeInterval(1)
                c.setVolume(min(1, max(0, m.value)), muted: m.muted)
                s.lastReported.v = m.value; s.lastReported.m = m.muted
                send(s, Volume(value: m.value, muted: m.muted))
            case "input_state":
                let m = try ControlFrame.decode(InputState.self, json)
                s.inputAllowed = m.on
                status.inputAllowed = m.on; status.inputWhy = m.on ? nil : m.why; status.inputRel = m.rel
                ReceiverLog.write("input from this Mac: \(m.on ? "accepted by \(s.senderName)" : "refused by \(s.senderName) (\(m.why))")")
                publish()
            case "bye":
                endSession("bye from \(s.senderName)")
            case "error":
                endSession("error from sender: \(String(data: json, encoding: .utf8) ?? "")")
            default:
                // unknown messages are ignored (PROTOCOL.md §5)
                if let ext, let p = peer(s) { try ext.received(p, type: type, json: json) }
            }
        } catch {
            violation(s, "bad \(type): \(error)")
        }
    }

    /// Sends the current levels after `started`, and later whenever they changed on this Mac (dead-band,
    /// 1 s hold-off after the sender set them: no echo loops), like linux/receiver controls.rs.
    private func reportLevels(force: Bool) {
        guard let s = session, s.started, let c = controls else { return }
        let now = Date()
        if let b = c.brightness, now >= (s.levelsHoldUntil["b"] ?? .distantPast),
           force || s.lastReported.b.map({ abs($0 - b) >= 0.015 }) ?? true {
            s.lastReported.b = b; send(s, Brightness(value: b))
        }
        if let v = c.volume, now >= (s.levelsHoldUntil["v"] ?? .distantPast),
           force || s.lastReported.v.map({ abs($0 - v.value) >= 0.006 }) ?? true || s.lastReported.m != v.muted {
            s.lastReported.v = v.value; s.lastReported.m = v.muted; send(s, Volume(value: v.value, muted: v.muted))
        }
    }

    // MARK: video and audio channels

    private func acceptChannel(_ c: NWConnection, video: Bool) {
        let rq = DispatchQueue(label: video ? "panelin5k.video" : "panelin5k.audio", qos: .userInteractive)
        c.start(queue: rq)
        receiveExactly(c, ChannelHello.size) { [weak self] d in
            guard let self, let d, let hello = try? ChannelHello.decode(d) else { c.cancel(); return }
            self.q.async {
                guard let s = self.session, let key = s.sessionKey, hello.sessionID == s.sessionID else {   // after auth_ok; the sender opens channels before `start`
                    ReceiverLog.write("\(video ? "video" : "audio") channel rejected (no session)")
                    c.cancel(); return
                }
                // Other channels share the audio port.
                if !video, hello.channel != .audio, let ext = self.ext, let p = self.peer(s) {
                    if !ext.accept(p, hello: hello, connection: c) { ReceiverLog.write("channel \(hello.channel) rejected"); c.cancel() }
                    return
                }
                guard hello.channel == (video ? .video : .audio),
                      PLCrypto.equal(hello.token, video ? PLCrypto.videoToken(sessionKey: key, stripe: hello.stripeIndex)
                                                 : PLCrypto.audioToken(sessionKey: key)),
                      !video || Int(hello.stripeIndex) < s.stripes else {
                    ReceiverLog.write("\(video ? "video" : "audio") channel rejected (bad token)")
                    c.cancel(); return
                }
                s.channels.append(c)
                if video { self.readVideo(c, s, stripe: Int(hello.stripeIndex)) } else { self.readAudio(c, s) }
            }
        }
    }

    private func receiveExactly(_ c: NWConnection, _ n: Int, _ done: @escaping (Data?) -> Void) {
        var acc = Data()
        func step() {
            c.receive(minimumIncompleteLength: n - acc.count, maximumLength: n - acc.count) { d, _, fin, e in
                if let d { acc.append(d) }
                if acc.count == n { done(acc); return }
                if e != nil || fin { done(nil); return }
                step()
            }
        }
        step()
    }

    /// Receives `n` bytes straight into `buf` (one copy, on the stripe's queue).
    private func receiveInto(_ c: NWConnection, _ buf: PayloadBuffer, _ n: Int, _ done: @escaping (Bool) -> Void) {
        var got = 0
        func step() {
            c.receive(minimumIncompleteLength: 1, maximumLength: n - got) { d, _, fin, e in
                if let d, !d.isEmpty {
                    d.withUnsafeBytes { src in (buf.bytes + got).copyMemory(from: src.baseAddress!, byteCount: d.count) }
                    got += d.count
                }
                if got == n { done(true); return }
                if e != nil || fin { done(false); return }
                step()
            }
        }
        if n == 0 { done(true) } else { step() }
    }

    private func readVideo(_ c: NWConnection, _ s: Session, stripe: Int) {
        let alloc = sink.allocator
        func next() {
            receiveExactly(c, FrameHeader.size) { [weak self] hd in
                guard let self else { return }
                guard let hd else { self.q.async { if self.session === s { self.endSession("video stripe \(stripe) closed") } }; return }
                let h: FrameHeader
                do { h = try FrameHeader.decode(hd) } catch { self.q.async { if self.session === s { self.violation(s, "video header: \(error)") } }; return }
                let n = Int(h.payloadLen)
                let buf = alloc.allocate(n)
                self.receiveInto(c, buf, n) { ok in
                    guard ok else { self.q.async { if self.session === s { self.endSession("video stripe \(stripe) closed") } }; return }
                    let rx = PLClock.now()
                    do {
                        let rects = try PartParser.rects(in: buf, length: n, count: Int(h.rectCount), canvasW: Int(h.canvasW), canvasH: Int(h.canvasH))
                        let part = ReceivedPart(header: h, rects: rects, buffer: buf, rxNs: rx, stripe: stripe)
                        self.q.async { if self.session === s { self.handlePart(s, part) } }
                        next()
                    } catch {
                        self.q.async { if self.session === s { self.violation(s, "frame \(h.seq): \(error)") } }
                    }
                }
            }
        }
        next()
    }

    private func handlePart(_ s: Session, _ p: ReceivedPart) {
        guard s.started, var asm = s.assembler else { violation(s, "video before start"); return }
        do {
            let frames = try asm.add(p)
            s.assembler = asm
            for f in frames {
                sink.apply(f)
                let now = PLClock.now()
                s.stats.didApply(f.seq, bytes: f.bytes, at: now)
                s.rxBySeq[f.seq] = f.rxNs
                if s.rxBySeq.count > 512 { s.rxBySeq = s.rxBySeq.filter { $0.key + 256 > f.seq } }
                send(s, FrameApplied(seq: f.seq, rx_ns: f.rxNs, applied_ns: now))
            }
        } catch {
            s.assembler = asm
            violation(s, "\(error)")
        }
    }

    private func presented(_ seq: UInt64, _ t: UInt64) {
        guard let s = session, s.started else { return }
        s.stats.didPresent(seq, at: t, rxNs: s.rxBySeq.removeValue(forKey: seq))
        send(s, FramePresented(seq: seq, present_ns: t))
    }

    private func vblank(_ period: UInt64, _ last: UInt64) {
        guard let s = session, s.started else { return }
        s.stats.refreshNs = period
        if last >= s.lastVBlankSent + 1_000_000_000 {
            s.lastVBlankSent = last
            send(s, VBlank(period_ns: period, last_ns: last))
        }
    }

    private func readAudio(_ c: NWConnection, _ s: Session) {
        func next() {
            receiveExactly(c, AudioHeader.size) { [weak self] hd in
                guard let self, let hd else { return }
                guard let h = try? AudioHeader.decode(hd), h.channels >= 1, h.channels <= 8, h.sampleRate > 0,
                      Int(h.payloadLen) == Int(h.frames) * Int(h.channels) * (h.format == .s16le ? 2 : 4) else {
                    self.q.async { if self.session === s { self.violation(s, "bad audio header") } }; return
                }
                self.receiveExactly(c, Int(h.payloadLen)) { d in
                    guard let d else { return }
                    self.q.async {
                        guard self.session === s else { return }
                        s.audio.received(h)
                        self.audioOutput?.push(h, d)
                    }
                    next()
                }
            }
        }
        next()
    }

    private func peer(_ s: Session) -> ReceiverPeer? {
        guard let id = s.senderID, let key = s.sessionKey else { return nil }
        return ReceiverPeer(id: id, name: s.senderName, sessionKey: key, queue: q, control: s.control)
    }

    // MARK: file exchange (docs/file-exchange.md, PROTOCOL.md §5.7)

    /// After auth: the engine watches the drop folder, listens on the files port for what the sender pushes and pushes
    /// ours to the sender's files port. Skipped when either side did not offer `files`.
    private func startFiles(_ s: Session) {
        guard config.files, FilesSettings.enabled, s.senderFiles, exchange == nil, let id = s.sessionID, let key = s.sessionKey,
              case .hostPort(let host, _)? = s.control.currentPath?.remoteEndpoint else { return }
        let iface = config.bindHost == nil ? config.interfaceName : nil
        let creds = FilesCreds(sessionID: id, key: key, host: "\(host)", port: config.filesPort, iface: iface, peerName: s.senderName)
        let root = FilesSettings.folder
        do {
            exchange = try FileExchange(root: root, listenPort: config.filesPort, listenInterface: iface, link: { creds },
                onEvent: { [weak self] e in
                    guard let self else { return }
                    switch e {
                    case .received(let url, let from): self.q.async { self.arrived(url, from: from) }
                    case .sent(let url): ReceiverLog.write("files: sent \(url.lastPathComponent)")
                    case .failed(let url, let why): ReceiverLog.write("files: could not send \(url.lastPathComponent): \(why)")
                    }
                },
                onStatus: { [weak self] st in self?.q.async { if self?.exchange != nil { self?.status.files = st; self?.publish() } } })
            status.filesFolder = root.path
            if s.filesOnly { status.filesOnly = s.senderName }
            ReceiverLog.write("file exchange on with \(s.senderName): \(root.path)")
        } catch {
            ReceiverLog.write("file exchange could not start: \(error)")
        }
        publish()
    }

    private func stopFiles() {
        guard let e = exchange else { return }
        e.stop(); exchange = nil
        burstTimer?.cancel(); flushBurst()
    }

    private func arrived(_ url: URL, from peer: String) {
        burst.append(url); burstPeer = peer
        burstTimer?.cancel()
        let w = DispatchWorkItem { [weak self] in self?.flushBurst() }
        burstTimer = w
        q.asyncAfter(deadline: .now() + 1.5, execute: w)
    }

    private func flushBurst() {
        guard !burst.isEmpty else { return }
        let files = burst, peer = burstPeer
        burst = []
        DispatchQueue.main.async { [weak self] in self?.onFilesReceived?(peer, files) }
    }

    // MARK: teardown, liveness, stats

    private func byeAndEnd(_ reason: String) {
        guard let s = session else { return }
        send(s, Bye(reason: reason))
        q.asyncAfter(deadline: .now() + 0.2) { [weak self] in if self?.session === s { self?.endSession(reason) } }
    }

    private func endSession(_ why: String) {
        guard let s = session else { return }
        ReceiverLog.write("session ended: \(why)")
        if s.started {
            ReceiverLog.write(s.stats.summary(sender: s.senderName))
            ReceiverLog.write(s.audio.summary())
            sink.sessionEnded()
            audioOutput?.stop()
        }
        ext?.sessionEnded()
        stopFiles()
        s.channels.forEach { $0.cancel() }
        s.control.cancel()
        session = nil
        status.state = receiving ? .waiting : .off
        status.senderID = nil
        status.inputAllowed = false; status.inputWhy = nil; status.inputRel = false
        status.files = nil; status.filesFolder = nil; status.filesOnly = nil
        status.stats = SessionStats.Snapshot()
        status.audio = AudioStatus()
        updateBusy()
        publish()
    }

    private var tickCount = 0
    private func tick() {
        tickCount += 1
        if let s = session {
            // Liveness: the sender pings about once a second; 3 s of silence ends the session. Not while the code is
            // on screen: the sender is silent until its user confirms, so pairing gets 120 s like linux/receiver.
            if s.pairing != nil {
                if Date().timeIntervalSince(s.lastRx) > 120 { endSession("pairing timed out (no confirmation in 120 s)"); return }
            } else if Date().timeIntervalSince(s.lastRx) > 3 { endSession("no message from the sender for 3 s"); return }
            if s.started, tickCount % 2 == 0 {
                let (snap, json) = s.stats.take()
                if snap.active { ReceiverLog.write(SessionStats.line(snap) + " | " + sink.takeRenderStats()) }
                var j = json
                for (k, v) in s.audio.json(output: audioOutput) { j[k] = v }
                sendJSON(s, j)
                status.stats = snap
                status.audio = s.audio.status(output: audioOutput)
                publish()
            }
            if s.started { reportLevels(force: false) }
            if s.started, let ext, let p = peer(s) { ext.tick(p) }
            (audioOutput as? AudioPlayer)?.idleCheck()
        }
    }

    private func publish() {
        status.peers = peers.peers
        let st = status
        DispatchQueue.main.async { [weak self] in self?.onStatus?(st) }
    }
}

extension UUID { var wireString: String { uuidString.lowercased() } }
