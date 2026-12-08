// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import CryptoKit
import XCTest
@testable import Panelin5KProtocol

/// Golden-vector conformance (PROTOCOL.md §9). Vectors: protocol/vectors/.
final class VectorTests: XCTestCase {
    static let dir = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("protocol/vectors")

    var vec: [String: Any] = [:]

    override func setUpWithError() throws {
        let d = try Data(contentsOf: Self.dir.appendingPathComponent("vectors.json"))
        vec = try JSONSerialization.jsonObject(with: d) as! [String: Any]
    }

    func file(_ name: String) throws -> Data { try Data(contentsOf: Self.dir.appendingPathComponent(name)) }
    func hex(_ s: String) -> Data {
        var d = Data(); var i = s.startIndex
        while i < s.endIndex { let j = s.index(i, offsetBy: 2); d.append(UInt8(s[i..<j], radix: 16)!); i = j }
        return d
    }
    func obj(_ k: String) -> [String: Any] { vec[k] as! [String: Any] }

    func testFrameRects() throws {
        let bytes = try file("frame_rects.bin")
        let h = try FrameHeader.decode(bytes.prefix(64))
        XCTAssertEqual(h, FrameHeader(kind: .rects, flags: .full, seq: 1, captureTsNs: 1_000_000_000,
                                      sendTsNs: 1_000_500_000, canvasW: 5120, canvasH: 2880,
                                      partIndex: 0, partCount: 1, rectCount: 2, payloadLen: 60))
        let rects = try RectsPayload.decode(bytes.dropFirst(64), count: 2, canvasW: 5120, canvasH: 2880)
        let exp = obj("frame_rects")["rects"] as! [[String: Any]]
        XCTAssertEqual(rects.count, 2)
        for (r, e) in zip(rects, exp) {
            XCTAssertEqual(Int(r.desc.x), e["x"] as? Int); XCTAssertEqual(Int(r.desc.y), e["y"] as? Int)
            XCTAssertEqual(Int(r.desc.format.rawValue), e["format"] as? Int)
            XCTAssertEqual(r.data, hex(e["data_hex"] as! String))
        }
        XCTAssertEqual(h.encode() + RectsPayload.encode(rects), bytes)
    }

    func testFrameHEVCParams() throws {
        let bytes = try file("frame_hevc_params.bin")
        let h = try FrameHeader.decode(bytes.prefix(64))
        XCTAssertEqual(h.kind, .hevcParams); XCTAssertEqual(h.flags, .idr); XCTAssertEqual(h.seq, 42)
        XCTAssertEqual(h.partCount, 2)
        XCTAssertEqual(Data(bytes.dropFirst(64)), hex(obj("frame_hevc_params")["payload_hex"] as! String))
        XCTAssertEqual(h.encode(), bytes.prefix(64))
    }

    func testAudio() throws {
        let bytes = try file("audio.bin")
        let h = try AudioHeader.decode(bytes.prefix(32))
        XCTAssertEqual(h, AudioHeader(format: .s16le, channels: 2, sampleRate: 48000, seq: 7, frames: 2,
                                      captureTsNs: 123456789, payloadLen: 8))
        XCTAssertEqual(h.encode(), bytes.prefix(32))
    }

    func testCamera() throws {
        let bytes = try file("camera.bin")
        let h = try CameraHeader.decode(bytes.prefix(32))
        XCTAssertEqual(h, CameraHeader(width: 1280, height: 720, seq: 9, captureTsNs: 987654321, payloadLen: 4))
        XCTAssertEqual(h.encode(), bytes.prefix(32))
    }

    func testControlCapture() throws {
        var buf = try file("control_capture.bin")
        var types: [String] = []
        while let json = try ControlFrame.split(&buf) {
            let type = try ControlFrame.type(of: json)
            types.append(type)
            switch type {
            case "capture_request":
                let r = try ControlFrame.decode(CaptureRequest.self, json)
                XCTAssertTrue(r == CaptureRequest(kind: "camera", w: 1280, h: 720, fps: 30) || r == CaptureRequest(kind: "mic", rate: 48000, ch: 1))
            case "capture_state": XCTAssertEqual(try ControlFrame.decode(CaptureState.self, json), CaptureState(kind: "mic", on: false, why: "disabled"))
            case "capture_stop": XCTAssertEqual(try ControlFrame.decode(CaptureStop.self, json), CaptureStop(kind: "camera"))
            default: XCTFail("unexpected \(type)")
            }
        }
        XCTAssertEqual(types.count, 4)
    }

    func testChannelHello() throws {
        let bytes = try file("channel_hello_video1.bin")
        let c = obj("channel_hello_video1")
        let h = try ChannelHello.decode(bytes)
        XCTAssertEqual(h.channel, .video); XCTAssertEqual(h.stripeIndex, 1); XCTAssertEqual(h.stripeCount, 2)
        XCTAssertEqual(h.sessionID, UUID(uuidString: c["session_id"] as! String))
        XCTAssertEqual(h.token, hex(c["token_hex"] as! String))
        XCTAssertEqual(h.encode(), bytes)
    }

    func testControlHello() throws {
        var buf = try file("control_hello.bin")
        let json = try XCTUnwrap(try ControlFrame.split(&buf))
        XCTAssertTrue(buf.isEmpty)
        XCTAssertEqual(try ControlFrame.type(of: json), "hello")
        let h = try JSONDecoder().decode(Hello.self, from: json)
        XCTAssertEqual(h.sender_id, "11111111-2222-3333-4444-555555555555")
        XCTAssertEqual(h.max_stripes, 4)
        XCTAssertEqual(h.caps, ["nv12", "bgra", "hevc"])
    }

    func testChannelHelloFiles() throws {
        let bytes = try file("channel_hello_files.bin")
        let c = obj("channel_hello_files")
        let h = try ChannelHello.decode(bytes)
        XCTAssertEqual(h.channel, .files); XCTAssertEqual(h.stripeIndex, 0); XCTAssertEqual(h.stripeCount, 1)
        XCTAssertEqual(h.sessionID, UUID(uuidString: c["session_id"] as! String))
        XCTAssertEqual(h.token, hex(c["token_hex"] as! String))
        XCTAssertEqual(h.encode(), bytes)
    }

    func testHelloFilesOnly() throws {
        var buf = try file("control_hello_files_only.bin")
        let json = try XCTUnwrap(try ControlFrame.split(&buf))
        let h = try JSONDecoder().decode(Hello.self, from: json)
        XCTAssertEqual(h.files_only, true)
        XCTAssertEqual(h, Hello(sender_id: "11111111-2222-3333-4444-555555555555", name: "Mac mini", os: "macos",
                                caps: ["nv12", "bgra", "hevc"], max_stripes: 4, files_only: true))
        // false is omitted from the wire, like an absent field
        let plain = try ControlFrame.encode(Hello(sender_id: "x", name: "n", os: "macos", caps: [], max_stripes: 1))
        XCTAssertFalse(String(decoding: plain, as: UTF8.self).contains("files_only"))
    }

    func testFilesRecords() throws {
        var offer = try file("files_record_offer.bin")
        let v = obj("files_record_offer")["json"] as! [String: Any]
        guard case .json(let j)? = try FilesRecord.split(&offer) else { return XCTFail("kind 0") }
        XCTAssertTrue(offer.isEmpty)
        XCTAssertEqual(try FileMsg.parse(j), .offer(id: 1, path: v["path"] as! String, size: 6, mtimeNs: 1_700_000_000_000_000_000,
                                                    baseMtimeNs: 1_690_000_000_000_000_000))
        // our own encoding parses back to the same message (key order may differ from the golden file)
        let m = FileMsg.offer(id: 1, path: "notes/hello.txt", size: 6, mtimeNs: 1_700_000_000_000_000_000, baseMtimeNs: nil)
        var enc = try m.record()
        guard case .json(let j2)? = try FilesRecord.split(&enc) else { return XCTFail("round trip") }
        XCTAssertEqual(try FileMsg.parse(j2), m)
        XCTAssertFalse(String(decoding: j2, as: UTF8.self).contains("base_mtime_ns"))

        let bytes = try file("files_record_data.bin")
        var buf = bytes
        guard case .data(let h, let d)? = try FilesRecord.split(&buf) else { return XCTFail("kind 1") }
        XCTAssertEqual(h, FileDataHeader(fileID: 1, offset: 0, dataLen: 3))
        XCTAssertEqual(d, hex(obj("files_record_data")["payload_hex"] as! String))
        XCTAssertEqual(try FilesRecord.data(h, d).encode(), bytes)
    }

    func testFilesRecordLimits() throws {
        var short = Data([5, 0, 0, 0, 1])
        XCTAssertNil(try FilesRecord.split(&short))                       // incomplete
        var big = Data(withUnsafeBytes(of: UInt32(FilesWire.maxRecordLen + 1).littleEndian) { Data($0) })
        XCTAssertThrowsError(try FilesRecord.split(&big))                 // too long
        var badKind = Data([1, 0, 0, 0, 9])
        XCTAssertThrowsError(try FilesRecord.split(&badKind))
        XCTAssertThrowsError(try FilesRecord.data(FileDataHeader(fileID: 1, offset: 0, dataLen: 4), Data([1])).encode())
        XCTAssertTrue(FilesWire.validPath("a/b.txt")); XCTAssertTrue(FilesWire.validPath("ü/ß"))
        for bad in ["", "/a", "../a", "a/../b", "a//b", "a/./b", "a\\b", "a\u{0}b"] { XCTAssertFalse(FilesWire.validPath(bad), bad) }
        XCTAssertEqual(FilesWire.partialName(URL(fileURLWithPath: "/d/x.txt")).path, "/d/.x.txt.panelin5k-partial")
    }

    func testControlInput() throws {
        var buf = try file("control_input.bin")
        var types: [String] = []
        while let json = try ControlFrame.split(&buf) {
            let type = try ControlFrame.type(of: json)
            types.append(type)
            switch type {
            case "input_active": XCTAssertEqual(try ControlFrame.decode(InputActive.self, json), InputActive(on: true))
            case "input_ptr": XCTAssertEqual(try ControlFrame.decode(InputPtr.self, json), InputPtr(x: 32768, y: 16384))
            case "input_rel": XCTAssertEqual(try ControlFrame.decode(InputRel.self, json), InputRel(dx: -256, dy: 128))
            case "input_btn": XCTAssertEqual(try ControlFrame.decode(InputBtn.self, json), InputBtn(b: 1, d: true))
            case "input_scroll": XCTAssertEqual(try ControlFrame.decode(InputScroll.self, json), InputScroll(dx: 0, dy: -120))
            case "input_key": XCTAssertEqual(try ControlFrame.decode(InputKey.self, json), InputKey(u: 4, p: 7, d: true))
            case "input_release": XCTAssertEqual(try ControlFrame.decode(InputRelease.self, json), InputRelease())
            case "input_state": XCTAssertEqual(try ControlFrame.decode(InputState.self, json), InputState(on: false, why: "accessibility", rel: true))
            default: XCTFail("unexpected \(type)")
            }
        }
        XCTAssertEqual(types.count, 8)
        XCTAssertEqual(try ControlFrame.decode(InputKey.self, Data(#"{"t":"input_key","u":4,"d":false}"#.utf8)).p, 7)
    }

    func testCrypto() throws {
        let c = obj("crypto")
        let sPriv = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: hex(c["sender_priv_hex"] as! String))
        let rPriv = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: hex(c["receiver_priv_hex"] as! String))
        XCTAssertEqual(sPriv.publicKey.rawRepresentation, hex(c["sender_pub_hex"] as! String))
        XCTAssertEqual(rPriv.publicKey.rawRepresentation, hex(c["receiver_pub_hex"] as! String))

        let shared = try PLCrypto.sharedSecret(privateKey: sPriv, peerPublic: rPriv.publicKey.rawRepresentation)
        XCTAssertEqual(shared, hex(c["shared_hex"] as! String))

        let t = PLCrypto.transcript(senderID: UUID(uuidString: c["sender_id"] as! String)!,
                                    receiverID: UUID(uuidString: c["receiver_id"] as! String)!,
                                    senderPub: sPriv.publicKey.rawRepresentation,
                                    receiverPub: rPriv.publicKey.rawRepresentation,
                                    senderNonce: hex(c["sender_nonce_hex"] as! String),
                                    pairNonce: hex(c["pair_nonce_hex"] as! String))
        XCTAssertEqual(t, hex(c["transcript_hex"] as! String))
        XCTAssertEqual(PLCrypto.sas(shared: shared, transcript: t), c["sas"] as! String)

        let psk = PLCrypto.psk(shared: shared, transcript: t)
        XCTAssertEqual(psk, hex(c["psk_hex"] as! String))
        XCTAssertEqual(PLCrypto.pairConfirmMAC(psk: psk, transcript: t), hex(c["pair_confirm_mac_hex"] as! String))
        XCTAssertEqual(PLCrypto.pairDoneMAC(psk: psk, transcript: t), hex(c["pair_done_mac_hex"] as! String))

        let rn = hex(c["receiver_nonce_hex"] as! String), sn = hex(c["auth_sender_nonce_hex"] as! String)
        XCTAssertEqual(PLCrypto.authMAC(psk: psk, receiverNonce: rn, senderNonce: sn), hex(c["auth_mac_hex"] as! String))
        XCTAssertEqual(PLCrypto.authOKMAC(psk: psk, receiverNonce: rn, senderNonce: sn), hex(c["auth_ok_mac_hex"] as! String))
        let sk = PLCrypto.sessionKey(psk: psk, receiverNonce: rn, senderNonce: sn)
        XCTAssertEqual(sk, hex(c["session_key_hex"] as! String))
        for (i, tok) in (c["video_token_hex"] as! [String]).enumerated() {
            XCTAssertEqual(PLCrypto.videoToken(sessionKey: sk, stripe: UInt8(i)), hex(tok))
        }
        XCTAssertEqual(PLCrypto.audioToken(sessionKey: sk), hex(c["audio_token_hex"] as! String))
        XCTAssertEqual(PLCrypto.micToken(sessionKey: sk), hex(c["mic_token_hex"] as! String))
        XCTAssertEqual(PLCrypto.cameraToken(sessionKey: sk), hex(c["camera_token_hex"] as! String))
        XCTAssertEqual(PLCrypto.filesToken(sessionKey: sk), hex(c["files_token_hex"] as! String))
        // base64 convention check (JSONEncoder Data default = standard base64 with padding)
        XCTAssertEqual(PLCrypto.authMAC(psk: psk, receiverNonce: rn, senderNonce: sn).base64EncodedString(),
                       c["auth_mac_b64"] as! String)
    }

    func testControlEncodeRoundTrip() throws {
        let h = Hello(sender_id: UUID(uuidString: "11111111-2222-3333-4444-555555555555")!.wire, name: "Mac mini",
                      os: "macos", caps: ["nv12", "bgra", "hevc"], max_stripes: 4)
        var buf = try ControlFrame.encode(h)
        let json = try XCTUnwrap(try ControlFrame.split(&buf))
        XCTAssertEqual(try ControlFrame.decode(Hello.self, json), h)
        // the golden file decodes to the same value (key order may differ)
        var golden = try file("control_hello.bin")
        XCTAssertEqual(try ControlFrame.decode(Hello.self, try XCTUnwrap(try ControlFrame.split(&golden))), h)
    }

    func testRejectsBadRects() {
        // odd NV12 rect
        let bad = RectsPayload.encode([Rect(desc: RectDesc(x: 1, y: 0, w: 2, h: 2, format: .nv12, dataLen: 6), data: Data(count: 6))])
        XCTAssertThrowsError(try RectsPayload.decode(bad, count: 1, canvasW: 16, canvasH: 16))
        // out of bounds
        let oob = RectsPayload.encode([Rect(desc: RectDesc(x: 14, y: 0, w: 4, h: 2, format: .bgra8, dataLen: 32), data: Data(count: 32))])
        XCTAssertThrowsError(try RectsPayload.decode(oob, count: 1, canvasW: 16, canvasH: 16))
    }

    func testClockSync() {
        // receiver clock = sender + 1000, one-way 50 each direction, 10 processing
        let s = ClockSample(t1: 0, t2: 1050, t3: 1060, t4: 110)
        XCTAssertEqual(s.offset, 1000); XCTAssertEqual(s.rtt, 100)
    }
}
