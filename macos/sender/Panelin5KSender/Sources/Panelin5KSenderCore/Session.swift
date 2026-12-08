// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Control-channel handshake: hello, pairing (numeric comparison), auth (PROTOCOL.md §4).
import CryptoKit
import Foundation
import Network
import Panelin5KProtocol

public struct SessionInfo {
    public let receiverID: String
    public let receiverName: String
    public let display: DisplayInfo
    public let caps: [String]
    public let stripes: Int
    public let maxInflight: Int
    public let sessionID: UUID
    public let sessionKey: Data
}

public struct SenderIdentity {
    public var id: UUID
    public var name: String
    public var maxStripes: Int
    /// Offer file exchange (`files` capability, PROTOCOL.md §5.7).
    public var files: Bool
    /// A files-only session: no display, no video (`hello.files_only`).
    public var filesOnly: Bool
    public init(id: UUID = PeerStore.senderID(), name: String = Host.current().localizedName ?? "Mac", maxStripes: Int = 4,
                files: Bool = false, filesOnly: Bool = false) {
        self.id = id; self.name = name; self.maxStripes = maxStripes; self.files = files || filesOnly; self.filesOnly = filesOnly
    }
}

public final class SenderSession {
    public let control: ControlChannel
    public let info: SessionInfo
    var iterator: AsyncThrowingStream<(type: String, json: Data), Error>.AsyncIterator

    init(control: ControlChannel, info: SessionInfo, iterator: AsyncThrowingStream<(type: String, json: Data), Error>.AsyncIterator) {
        self.control = control; self.info = info; self.iterator = iterator
    }

    /// Waits for one of `types`; ignores unknown messages, throws on `error`.
    static func expect(_ it: inout AsyncThrowingStream<(type: String, json: Data), Error>.AsyncIterator,
                       _ types: Set<String>, timeout: Double = 10) async throws -> (type: String, json: Data) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            guard let m = try await it.next() else { throw PLError("control channel closed") }
            if types.contains(m.type) { return m }
            if m.type == "error" {
                let e = try? ControlFrame.decode(ErrorMsg.self, m.json)
                throw PLError("receiver error: \(e?.code ?? "?") \(e?.msg ?? "")")
            }
        }
        throw PLError("timeout waiting for \(types)")
    }

    /// Connects and runs hello → (pairing) → auth.
    /// `pairingCode` is asked for the 6-digit code shown on the receiver; return nil to cancel.
    public static func connect(to endpoint: NWEndpoint, interface: NWInterface?, identity: SenderIdentity,
                               pairingCode: @escaping (_ receiverName: String) async -> String?) async throws -> SenderSession {
        let conn = PLConnection(endpoint, parameters: PLNet.parameters(interface: interface), label: "control")
        try await conn.start()
        let control = ControlChannel(conn)
        control.startReading()
        var it = control.messages.makeAsyncIterator()
        var receiverID: String?
        do {
            control.send(Hello(sender_id: identity.id.wire, name: identity.name, os: "macos",
                               caps: ["nv12", "bgra", "hevc", "input"] + (identity.files ? ["files"] : []) + SenderExtensions.caps,
                               max_stripes: identity.maxStripes, files_only: identity.filesOnly))
            let ack = try ControlFrame.decode(HelloAck.self, try await expect(&it, ["hello_ack"]).json)
            guard ack.proto == Int(PL.protoVersion) else { throw PLError("protocol version mismatch (\(ack.proto))") }
            guard let receiverUUID = UUID(uuidString: ack.receiver_id) else { throw PLError("bad receiver_id") }
            receiverID = ack.receiver_id

            var psk = PeerStore.psk(for: ack.receiver_id)
            if !ack.paired || psk == nil {
                psk = try await pair(control: control, it: &it, identity: identity, receiverID: receiverUUID,
                                     receiverName: ack.name, pairingCode: pairingCode)
                PeerStore.store(psk: psk!, for: ack.receiver_id)
            }

            let sn = PLCrypto.randomNonce()
            control.send(Auth(sender_nonce: sn, mac: PLCrypto.authMAC(psk: psk!, receiverNonce: ack.receiver_nonce, senderNonce: sn)))
            let m = try await expect(&it, ["auth_ok"])
            let ok = try ControlFrame.decode(AuthOK.self, m.json)
            guard PLCrypto.equal(ok.mac, PLCrypto.authOKMAC(psk: psk!, receiverNonce: ack.receiver_nonce, senderNonce: sn)) else {
                throw PLError("receiver failed authentication")
            }
            guard let sid = UUID(uuidString: ok.session_id) else { throw PLError("bad session_id") }
            let info = SessionInfo(receiverID: ack.receiver_id, receiverName: ack.name, display: ack.display, caps: ack.caps,
                                   stripes: max(1, min(ack.stripes, identity.maxStripes)), maxInflight: max(1, ack.max_inflight),
                                   sessionID: sid,
                                   sessionKey: PLCrypto.sessionKey(psk: psk!, receiverNonce: ack.receiver_nonce, senderNonce: sn))
            return SenderSession(control: control, info: info, iterator: it)
        } catch {
            // A stale key (receiver was reset): forget it so the next attempt pairs again.
            if let receiverID, (error as? PLError)?.description.contains("auth_failed") == true { PeerStore.forget(receiverID) }
            control.close()
            throw error
        }
    }

    static func pair(control: ControlChannel, it: inout AsyncThrowingStream<(type: String, json: Data), Error>.AsyncIterator,
                     identity: SenderIdentity, receiverID: UUID, receiverName: String,
                     pairingCode: (String) async -> String?) async throws -> Data {
        let priv = Curve25519.KeyAgreement.PrivateKey()
        let sn = PLCrypto.randomNonce()
        control.send(PairBegin(sender_pub: priv.publicKey.rawRepresentation, sender_nonce: sn))
        let offer = try ControlFrame.decode(PairOffer.self, try await expect(&it, ["pair_offer"]).json)
        let shared = try PLCrypto.sharedSecret(privateKey: priv, peerPublic: offer.receiver_pub)
        let t = PLCrypto.transcript(senderID: identity.id, receiverID: receiverID, senderPub: priv.publicKey.rawRepresentation,
                                    receiverPub: offer.receiver_pub, senderNonce: sn, pairNonce: offer.pair_nonce)
        let sas = PLCrypto.sas(shared: shared, transcript: t)
        guard let typed = await pairingCode(receiverName)?.filter(\.isNumber), typed == sas else {
            control.send(PairCancel())
            throw PLError("pairing code did not match — pairing cancelled")
        }
        let psk = PLCrypto.psk(shared: shared, transcript: t)
        control.send(PairConfirm(mac: PLCrypto.pairConfirmMAC(psk: psk, transcript: t)))
        let done = try ControlFrame.decode(PairDone.self, try await expect(&it, ["pair_done"], timeout: 30).json)
        guard PLCrypto.equal(done.mac, PLCrypto.pairDoneMAC(psk: psk, transcript: t)) else { throw PLError("receiver pairing MAC invalid") }
        return psk
    }
}

extension SenderSession {
    /// Keeps a files-only session alive (the receiver drops a control channel that is silent for 3 s, PROTOCOL.md §8):
    /// pings once a second and reports why the session ended (receiver `bye`/`error`, or the connection closing).
    func keepAlive(onEnd: @escaping (String) -> Void) {
        var it = iterator
        let control = control
        let ping = Task.detached {
            while !Task.isCancelled {
                control.send(Ping(t1: PLClock.now()))
                try? await Task.sleep(nanoseconds: 1_000_000_000)
            }
        }
        Task.detached {
            var reason = "connection closed"
            do {
                while let m = try await it.next() {
                    if m.type == "bye" {
                        reason = Streamer.byePrefix + ((try? ControlFrame.decode(Bye.self, m.json))?.reason ?? "ended by the receiver"); break
                    }
                    if m.type == "error" { reason = "receiver ended the session: \(String(data: m.json, encoding: .utf8) ?? "error")"; break }
                }
            } catch { reason = "\(error)" }
            ping.cancel()
            onEnd(reason)
        }
    }
}
