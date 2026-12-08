// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Panelin5K control channel (PROTOCOL.md §4–§5): framing [u32 LE length][UTF-8 JSON object]
// and typed messages. IDs are lowercase hyphenated UUID strings; binary values are base64.
import Foundation

public enum ControlFrame {
    public static func encode(json: Data) throws -> Data {
        guard json.count <= PL.controlMaxLen else { throw WireError.tooLarge }
        var w = LEWriter()
        w.u32(UInt32(json.count)); w.bytes(json)
        return w.data
    }

    public static func encode<T: Encodable>(_ msg: T) throws -> Data {
        let enc = JSONEncoder()
        enc.outputFormatting = [.withoutEscapingSlashes]
        return try encode(json: try enc.encode(msg))
    }

    /// Splits one frame off the front of `buffer`; nil if incomplete.
    public static func split(_ buffer: inout Data) throws -> Data? {
        guard buffer.count >= 4 else { return nil }
        var r = LEReader(buffer)
        let len = Int(try r.int(UInt32.self))
        guard len <= PL.controlMaxLen else { throw WireError.tooLarge }
        guard buffer.count >= 4 + len else { return nil }
        let start = buffer.startIndex + 4
        let json = Data(buffer[start..<start + len])
        buffer = Data(buffer[(start + len)...])
        return json
    }

    public static func type(of json: Data) throws -> String {
        struct T: Decodable { let t: String }
        return try JSONDecoder().decode(T.self, from: json).t
    }

    public static func decode<T: Decodable>(_ type: T.Type, _ json: Data) throws -> T {
        try JSONDecoder().decode(type, from: json)
    }
}

public extension UUID {
    /// Wire form: lowercase, hyphenated.
    var wire: String { uuidString.lowercased() }
}

// MARK: - messages

public struct DisplayInfo: Codable, Equatable {
    public var w: Int, h: Int, hz: Int, bits: Int
    public var colorspace: String
    public var ppi: Int
    public init(w: Int, h: Int, hz: Int, bits: Int = 8, colorspace: String = "display-p3", ppi: Int = 218) {
        self.w = w; self.h = h; self.hz = hz; self.bits = bits; self.colorspace = colorspace; self.ppi = ppi
    }
}

public struct Hello: Codable, Equatable {
    public var t = "hello"
    public var proto: Int
    public var sender_id: String
    public var name: String
    public var os: String
    public var caps: [String]
    public var max_stripes: Int
    /// A files-only session (PROTOCOL.md §5.7); omitted from the JSON unless true.
    public var files_only: Bool?
    public init(sender_id: String, name: String, os: String, caps: [String], max_stripes: Int, files_only: Bool = false,
                proto: Int = Int(PL.protoVersion)) {
        self.proto = proto; self.sender_id = sender_id; self.name = name; self.os = os
        self.caps = caps; self.max_stripes = max_stripes; self.files_only = files_only ? true : nil
    }
}

public struct HelloAck: Codable, Equatable {
    public var t = "hello_ack"
    public var proto: Int
    public var receiver_id: String
    public var name: String
    public var display: DisplayInfo
    public var caps: [String]
    public var stripes: Int
    public var max_inflight: Int
    public var paired: Bool
    public var receiver_nonce: Data
    public init(receiver_id: String, name: String, display: DisplayInfo, caps: [String], stripes: Int,
                max_inflight: Int, paired: Bool, receiver_nonce: Data, proto: Int = Int(PL.protoVersion)) {
        self.proto = proto; self.receiver_id = receiver_id; self.name = name; self.display = display
        self.caps = caps; self.stripes = stripes; self.max_inflight = max_inflight; self.paired = paired
        self.receiver_nonce = receiver_nonce
    }
}

public struct ErrorMsg: Codable, Equatable {
    public var t = "error"; public var code: String; public var msg: String?
    public init(code: String, msg: String? = nil) { self.code = code; self.msg = msg }
}
public struct PairBegin: Codable, Equatable {
    public var t = "pair_begin"; public var sender_pub: Data; public var sender_nonce: Data
    public init(sender_pub: Data, sender_nonce: Data) { self.sender_pub = sender_pub; self.sender_nonce = sender_nonce }
}
public struct PairOffer: Codable, Equatable {
    public var t = "pair_offer"; public var receiver_pub: Data; public var pair_nonce: Data
    public init(receiver_pub: Data, pair_nonce: Data) { self.receiver_pub = receiver_pub; self.pair_nonce = pair_nonce }
}
public struct PairConfirm: Codable, Equatable {
    public var t = "pair_confirm"; public var mac: Data
    public init(mac: Data) { self.mac = mac }
}
public struct PairDone: Codable, Equatable {
    public var t = "pair_done"; public var mac: Data
    public init(mac: Data) { self.mac = mac }
}
public struct PairCancel: Codable, Equatable { public var t = "pair_cancel"; public init() {} }
public struct Auth: Codable, Equatable {
    public var t = "auth"; public var sender_nonce: Data; public var mac: Data
    public init(sender_nonce: Data, mac: Data) { self.sender_nonce = sender_nonce; self.mac = mac }
}
public struct AuthOK: Codable, Equatable {
    public var t = "auth_ok"; public var session_id: String; public var mac: Data
    public init(session_id: String, mac: Data) { self.session_id = session_id; self.mac = mac }
}
public struct Start: Codable, Equatable {
    public var t = "start"; public var w: Int; public var h: Int; public var hz: Int
    public init(w: Int, h: Int, hz: Int) { self.w = w; self.h = h; self.hz = hz }
}
public struct Started: Codable, Equatable { public var t = "started"; public init() {} }
public struct Bye: Codable, Equatable {
    public var t = "bye"; public var reason: String
    public init(reason: String) { self.reason = reason }
}
public struct RequestFull: Codable, Equatable { public var t = "request_full"; public init() {} }
public struct Ping: Codable, Equatable {
    public var t = "ping"; public var t1: UInt64
    public init(t1: UInt64) { self.t1 = t1 }
}
public struct Pong: Codable, Equatable {
    public var t = "pong"; public var t1: UInt64; public var t2: UInt64; public var t3: UInt64
    public init(t1: UInt64, t2: UInt64, t3: UInt64) { self.t1 = t1; self.t2 = t2; self.t3 = t3 }
}
public struct FrameApplied: Codable, Equatable {
    public var t = "frame_applied"; public var seq: UInt64; public var rx_ns: UInt64; public var applied_ns: UInt64
    public init(seq: UInt64, rx_ns: UInt64, applied_ns: UInt64) { self.seq = seq; self.rx_ns = rx_ns; self.applied_ns = applied_ns }
}
public struct FramePresented: Codable, Equatable {
    public var t = "frame_presented"; public var seq: UInt64; public var present_ns: UInt64
    public init(seq: UInt64, present_ns: UInt64) { self.seq = seq; self.present_ns = present_ns }
}
public struct VBlank: Codable, Equatable {
    public var t = "vblank"; public var period_ns: UInt64; public var last_ns: UInt64
    public init(period_ns: UInt64, last_ns: UInt64) { self.period_ns = period_ns; self.last_ns = last_ns }
}
public struct SetBrightness: Codable, Equatable {
    public var t = "set_brightness"; public var value: Double
    public init(value: Double) { self.value = value }
}
public struct Brightness: Codable, Equatable {
    public var t = "brightness"; public var value: Double
    public init(value: Double) { self.value = value }
}
public struct SetVolume: Codable, Equatable {
    public var t = "set_volume"; public var value: Double; public var muted: Bool
    public init(value: Double, muted: Bool) { self.value = value; self.muted = muted }
}
public struct Volume: Codable, Equatable {
    public var t = "volume"; public var value: Double; public var muted: Bool
    public init(value: Double, muted: Bool) { self.value = value; self.muted = muted }
}

// MARK: - input from the receiver's keyboard and mouse (PROTOCOL.md §5.5)

public struct InputActive: Codable, Equatable {
    public var t = "input_active"; public var on: Bool
    public init(on: Bool) { self.on = on }
}
/// Absolute pointer position, 0...65535 across the sender's display.
public struct InputPtr: Codable, Equatable {
    public var t = "input_ptr"; public var x: Int; public var y: Int
    public init(x: Int, y: Int) { self.x = x; self.y = y }
}
/// Relative pointer motion in 1/65535 of the display width (dx) and height (dy); only sent when `InputState.rel` is set.
public struct InputRel: Codable, Equatable {
    public var t = "input_rel"; public var dx: Int; public var dy: Int
    public init(dx: Int, dy: Int) { self.dx = dx; self.dy = dy }
}
/// 1 left, 2 right, 3 middle, 4 back, 5 forward.
public struct InputBtn: Codable, Equatable {
    public var t = "input_btn"; public var b: Int; public var d: Bool
    public init(b: Int, d: Bool) { self.b = b; self.d = d }
}
/// 1/120 of a wheel notch; positive dy scrolls down, positive dx scrolls right.
public struct InputScroll: Codable, Equatable {
    public var t = "input_scroll"; public var dx: Int; public var dy: Int
    public init(dx: Int, dy: Int) { self.dx = dx; self.dy = dy }
}
/// USB HID usage `u` on page `p` (7 keyboard, 12 consumer).
public struct InputKey: Codable, Equatable {
    public var t = "input_key"; public var u: Int; public var p: Int; public var d: Bool
    public init(u: Int, p: Int = 7, d: Bool) { self.u = u; self.p = p; self.d = d }
    enum CodingKeys: String, CodingKey { case t, u, p, d }
    public init(from dec: Decoder) throws {
        let c = try dec.container(keyedBy: CodingKeys.self)
        u = try c.decode(Int.self, forKey: .u); d = try c.decode(Bool.self, forKey: .d)
        p = try c.decodeIfPresent(Int.self, forKey: .p) ?? 7
    }
}
public struct InputRelease: Codable, Equatable { public var t = "input_release"; public init() {} }
/// Sender to receiver: input is accepted (`on`) or refused, with the reason.
public struct InputState: Codable, Equatable {
    public var t = "input_state"; public var on: Bool; public var why: String; public var rel: Bool
    public init(on: Bool, why: String = "", rel: Bool = false) { self.on = on; self.why = why; self.rel = rel }
    enum CodingKeys: String, CodingKey { case t, on, why, rel }
    public init(from dec: Decoder) throws {
        let c = try dec.container(keyedBy: CodingKeys.self)
        on = try c.decode(Bool.self, forKey: .on); why = try c.decodeIfPresent(String.self, forKey: .why) ?? ""; rel = try c.decodeIfPresent(Bool.self, forKey: .rel) ?? false
    }
}

// MARK: - microphone and camera from the receiver (PROTOCOL.md §5.6)

/// Sender to receiver: an app opened the virtual microphone (`kind` "mic") or camera ("camera").
public struct CaptureRequest: Codable, Equatable {
    public var t = "capture_request"; public var kind: String
    public var w: Int; public var h: Int; public var fps: Int; public var rate: Int; public var ch: Int
    public init(kind: String, w: Int = 0, h: Int = 0, fps: Int = 0, rate: Int = 0, ch: Int = 0) {
        self.kind = kind; self.w = w; self.h = h; self.fps = fps; self.rate = rate; self.ch = ch
    }
    enum CodingKeys: String, CodingKey { case t, kind, w, h, fps, rate, ch }
    public init(from dec: Decoder) throws {
        let c = try dec.container(keyedBy: CodingKeys.self)
        kind = try c.decode(String.self, forKey: .kind)
        w = try c.decodeIfPresent(Int.self, forKey: .w) ?? 0; h = try c.decodeIfPresent(Int.self, forKey: .h) ?? 0
        fps = try c.decodeIfPresent(Int.self, forKey: .fps) ?? 0; rate = try c.decodeIfPresent(Int.self, forKey: .rate) ?? 0
        ch = try c.decodeIfPresent(Int.self, forKey: .ch) ?? 0
    }
    public func encode(to enc: Encoder) throws {
        var c = enc.container(keyedBy: CodingKeys.self)
        try c.encode(t, forKey: .t); try c.encode(kind, forKey: .kind)
        if w != 0 { try c.encode(w, forKey: .w) }; if h != 0 { try c.encode(h, forKey: .h) }
        if fps != 0 { try c.encode(fps, forKey: .fps) }; if rate != 0 { try c.encode(rate, forKey: .rate) }
        if ch != 0 { try c.encode(ch, forKey: .ch) }
    }
}
public struct CaptureStop: Codable, Equatable {
    public var t = "capture_stop"; public var kind: String
    public init(kind: String) { self.kind = kind }
}
/// Receiver to sender: capturing (`on`) or refused, with `why` ("disabled", "no_device", "busy").
public struct CaptureState: Codable, Equatable {
    public var t = "capture_state"; public var kind: String; public var on: Bool; public var why: String
    public init(kind: String, on: Bool, why: String = "") { self.kind = kind; self.on = on; self.why = why }
    enum CodingKeys: String, CodingKey { case t, kind, on, why }
    public init(from dec: Decoder) throws {
        let c = try dec.container(keyedBy: CodingKeys.self)
        kind = try c.decode(String.self, forKey: .kind); on = try c.decode(Bool.self, forKey: .on)
        why = try c.decodeIfPresent(String.self, forKey: .why) ?? ""
    }
}

// MARK: - clock sync (PROTOCOL.md §5.3)

public struct ClockSample: Equatable {
    public let offset: Int64 // receiver - sender, ns
    public let rtt: Int64
    /// Sender time half-way through the round trip: when `offset` was true.
    public let midNs: UInt64
    public init(t1: UInt64, t2: UInt64, t3: UInt64, t4: UInt64) {
        let a = Int64(bitPattern: t2 &- t1), b = Int64(bitPattern: t3 &- t4)
        offset = (a + b) / 2
        rtt = Int64(bitPattern: t4 &- t1) - Int64(bitPattern: t3 &- t2)
        midNs = t1 &+ (t4 &- t1) / 2
    }
}

/// Clock offset with drift. The two machines' clocks drift apart by a few hundred ppm (measured 2026-12-02,
/// Mac mini M6 sender and iMac19,1 receiver: ~300 ppm), so a fixed min-RTT offset is up to 16 s stale and latency
/// figures ramp in a sawtooth. A line is fitted through the low-RTT samples of the last ~64 s and evaluated at the
/// time asked for; with too few samples it falls back to the min-RTT sample of the last 16 (PROTOCOL.md §5.3).
public struct ClockSync {
    private var window: [ClockSample] = []
    private var fit: (refNs: UInt64, a: Double, b: Double)?
    public init() {}
    public mutating func add(_ s: ClockSample) {
        window.append(s)
        if window.count > 64 { window.removeFirst() }
        refit()
    }

    private var recent: ArraySlice<ClockSample> { window.suffix(16) }
    /// The min-RTT sample of the last 16 (the plain §5.3 estimate).
    public var minRTTOffset: Int64? { recent.min(by: { $0.rtt < $1.rtt })?.offset }
    public var bestRTT: Int64? { recent.map(\.rtt).min() }
    /// Drift of the receiver clock against the sender's, in ppm (nil until there is a fit).
    public var driftPPM: Double? { fit.map { $0.b * 1e6 } }

    /// Offset (receiver - sender) at sender time `t`.
    public func offset(at t: UInt64) -> Int64? {
        guard let f = fit else { return minRTTOffset }
        return Int64((f.a + f.b * Double(Int64(bitPattern: t &- f.refNs))).rounded())
    }
    /// Offset now.
    public var offset: Int64? { offset(at: PLClock.now()) }

    /// Keeps the last good fit when a new one cannot be made (e.g. a burst of slow round trips), so the estimate
    /// does not fall back and jump; the fit is dropped only when the window is empty.
    private mutating func refit() {
        guard let minRTT = window.map(\.rtt).min() else { return }
        // Samples close to the best round trip: queueing delay biases the others.
        let good = window.filter { $0.rtt <= minRTT + max(minRTT / 2, 50_000) }
        guard good.count >= 6, let first = good.first, let last = good.last,
              last.midNs > first.midNs, last.midNs - first.midNs >= 10_000_000_000 else { return }
        let ref = first.midNs
        let xs = good.map { Double(Int64(bitPattern: $0.midNs &- ref)) }, ys = good.map { Double($0.offset) }
        let n = Double(good.count), mx = xs.reduce(0, +) / n, my = ys.reduce(0, +) / n
        var sxx = 0.0, sxy = 0.0
        for (x, y) in zip(xs, ys) { sxx += (x - mx) * (x - mx); sxy += (x - mx) * (y - my) }
        guard sxx > 0 else { return }
        let b = sxy / sxx
        guard abs(b) < 2e-3 else { return }   // > 2000 ppm is not a clock: keep the last fit
        fit = (ref, my - b * mx, b)
    }
}

// MARK: - monotonic clock (PROTOCOL.md conventions)

public enum PLClock {
    /// CLOCK_UPTIME_RAW in ns (same base as mach_absolute_time).
    @inline(__always) public static func now() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }
    private static let tb: mach_timebase_info_data_t = { var t = mach_timebase_info_data_t(); mach_timebase_info(&t); return t }()
    public static func fromMach(_ t: UInt64) -> UInt64 { t * UInt64(tb.numer) / UInt64(tb.denom) }
}
