// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Panelin5K pairing and auth (PROTOCOL.md §4.3, §4.4) using CryptoKit.
import CryptoKit
import Foundation

public enum PLCrypto {
    static func hmac(_ key: Data, _ parts: Data...) -> Data {
        var h = HMAC<SHA256>(key: SymmetricKey(data: key))
        for p in parts { h.update(data: p) }
        return Data(h.finalize())
    }

    static func hkdf(ikm: Data, salt: Data, info: String) -> Data {
        let k = HKDF<SHA256>.deriveKey(inputKeyMaterial: SymmetricKey(data: ikm), salt: salt,
                                       info: Data(info.utf8), outputByteCount: 32)
        return k.withUnsafeBytes { Data($0) }
    }

    static func ascii(_ s: String) -> Data { Data(s.utf8) }

    public static func sharedSecret(privateKey: Curve25519.KeyAgreement.PrivateKey, peerPublic: Data) throws -> Data {
        let pub = try Curve25519.KeyAgreement.PublicKey(rawRepresentation: peerPublic)
        return try privateKey.sharedSecretFromKeyAgreement(with: pub).withUnsafeBytes { Data($0) }
    }

    public static func transcript(senderID: UUID, receiverID: UUID, senderPub: Data, receiverPub: Data,
                                  senderNonce: Data, pairNonce: Data) -> Data {
        var h = SHA256()
        for p in [ascii("PanelLink pair v1"), senderID.rawBytes, receiverID.rawBytes,
                  senderPub, receiverPub, senderNonce, pairNonce] { h.update(data: p) }
        return Data(h.finalize())
    }

    public static func sas(shared: Data, transcript: Data) -> String {
        let m = hmac(shared, ascii("sas"), transcript)
        let v = m.prefix(4).reduce(UInt32(0)) { ($0 << 8) | UInt32($1) } % 1_000_000
        return String(format: "%06u", v)
    }

    public static func psk(shared: Data, transcript: Data) -> Data {
        hkdf(ikm: shared, salt: transcript, info: "PanelLink psk v1")
    }

    public static func pairConfirmMAC(psk: Data, transcript: Data) -> Data { hmac(psk, ascii("sender-confirm"), transcript) }
    public static func pairDoneMAC(psk: Data, transcript: Data) -> Data { hmac(psk, ascii("receiver-confirm"), transcript) }

    public static func authMAC(psk: Data, receiverNonce: Data, senderNonce: Data) -> Data {
        hmac(psk, ascii("auth-sender"), receiverNonce, senderNonce)
    }

    public static func authOKMAC(psk: Data, receiverNonce: Data, senderNonce: Data) -> Data {
        hmac(psk, ascii("auth-receiver"), senderNonce, receiverNonce)
    }

    public static func sessionKey(psk: Data, receiverNonce: Data, senderNonce: Data) -> Data {
        hkdf(ikm: psk, salt: receiverNonce + senderNonce, info: "PanelLink session v1")
    }

    public static func videoToken(sessionKey: Data, stripe: UInt8) -> Data { hmac(sessionKey, ascii("video"), Data([stripe])) }
    public static func audioToken(sessionKey: Data) -> Data { hmac(sessionKey, ascii("audio")) }
    public static func micToken(sessionKey: Data) -> Data { hmac(sessionKey, ascii("mic")) }
    public static func cameraToken(sessionKey: Data) -> Data { hmac(sessionKey, ascii("camera")) }
    public static func filesToken(sessionKey: Data) -> Data { hmac(sessionKey, ascii("files")) }

    /// Constant-time comparison for MACs/tokens.
    public static func equal(_ a: Data, _ b: Data) -> Bool {
        guard a.count == b.count else { return false }
        return zip(a, b).reduce(UInt8(0)) { $0 | ($1.0 ^ $1.1) } == 0
    }

    public static func randomNonce() -> Data {
        var d = Data(count: 16)
        d.withUnsafeMutableBytes { _ = SecRandomCopyBytes(kSecRandomDefault, 16, $0.baseAddress!) }
        return d
    }
}
