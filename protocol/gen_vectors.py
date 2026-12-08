#!/usr/bin/env python3
"""Generate Panelin5K protocol golden vectors (PROTOCOL.md §9).

Standard library only. Run from the repo root:
    python3 protocol/gen_vectors.py            # write protocol/vectors/
    python3 protocol/gen_vectors.py --check    # verify the files are up to date
"""
import base64
import hashlib
import hmac
import json
import struct
import sys
import uuid
from pathlib import Path

OUT = Path(__file__).resolve().parent / "vectors"

# ---------------------------------------------------------------- X25519 (RFC 7748)
P = 2**255 - 19
A24 = 121665


def _clamp(k: bytes) -> int:
    b = bytearray(k)
    b[0] &= 248
    b[31] &= 127
    b[31] |= 64
    return int.from_bytes(b, "little")


def x25519(k: bytes, u: bytes) -> bytes:
    k_int = _clamp(k)
    ub = bytearray(u)
    ub[31] &= 127
    x1 = int.from_bytes(ub, "little")
    x2, z2, x3, z3, swap = 1, 0, x1, 1, 0
    for t in reversed(range(255)):
        kt = (k_int >> t) & 1
        swap ^= kt
        if swap:
            x2, x3, z2, z3 = x3, x2, z3, z2
        swap = kt
        a, b = (x2 + z2) % P, (x2 - z2) % P
        aa, bb = a * a % P, b * b % P
        e = (aa - bb) % P
        c, d = (x3 + z3) % P, (x3 - z3) % P
        da, cb = d * a % P, c * b % P
        x3 = (da + cb) ** 2 % P
        z3 = x1 * (da - cb) ** 2 % P
        x2 = aa * bb % P
        z2 = e * (aa + A24 * e) % P
    if swap:
        x2, x3, z2, z3 = x3, x2, z3, z2
    return (x2 * pow(z2, P - 2, P) % P).to_bytes(32, "little")


BASE = (9).to_bytes(32, "little")

# RFC 7748 §6.1 self-check
_a = bytes.fromhex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
assert x25519(_a, BASE).hex() == "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"


# ---------------------------------------------------------------- crypto helpers
def hm(key: bytes, msg: bytes) -> bytes:
    return hmac.new(key, msg, hashlib.sha256).digest()


def hkdf(ikm: bytes, salt: bytes, info: bytes, length: int = 32) -> bytes:
    prk = hm(salt, ikm)
    okm, t, i = b"", b"", 1
    while len(okm) < length:
        t = hm(prk, t + info + bytes([i]))
        okm += t
        i += 1
    return okm[:length]


# ---------------------------------------------------------------- binary encoders
def frame_header(kind, flags, seq, cap, send, cw, ch, pidx, pcount, rects, plen):
    h = b"PLFR" + struct.pack("<BBHQQQHHHHHHI", 1, kind, flags, seq, cap, send,
                              cw, ch, pidx, pcount, rects, 0, plen) + bytes(16)
    assert len(h) == 64
    return h


def rect_desc(x, y, w, h, fmt, dlen):
    d = struct.pack("<HHHHB3xI", x, y, w, h, fmt, dlen)
    assert len(d) == 16
    return d


def channel_hello(channel, sidx, scount, session_id: bytes, token: bytes):
    b = b"PLCHAN01" + struct.pack("<BBB5x", channel, sidx, scount) + session_id + token
    assert len(b) == 64
    return b


def audio_header(fmt, ch, rate, seq, frames, cap, plen):
    b = b"PLAU" + struct.pack("<BBBxIIIQI", 1, fmt, ch, rate, seq, frames, cap, plen)
    assert len(b) == 32
    return b


def camera_header(codec, w, h, seq, cap, plen):
    b = b"PLCM" + struct.pack("<BBxxHHIIQI", 1, codec, w, h, seq, 0, cap, plen)
    assert len(b) == 32
    return b


def control_frame(obj) -> bytes:
    js = json.dumps(obj, separators=(",", ":"), sort_keys=False).encode()
    return struct.pack("<I", len(js)) + js


def b64(b: bytes) -> str:
    return base64.b64encode(b).decode()


# ---------------------------------------------------------------- build vectors
def build():
    files, vec = {}, {}

    # --- video: a RECTS frame with one NV12 4x2 rect and one BGRA 2x2 rect
    nv12 = bytes(range(8)) + bytes([128, 129, 130, 131])           # Y 4x2, CbCr 2 pairs x 1 row
    bgra = bytes([0x10, 0x20, 0x30, 0xFF] * 4)                       # 2x2
    payload = (rect_desc(0, 0, 4, 2, 1, len(nv12)) + nv12 +
               rect_desc(10, 6, 2, 2, 2, len(bgra)) + bgra)
    hdr = frame_header(kind=1, flags=0b001, seq=1, cap=1_000_000_000, send=1_000_500_000,
                       cw=5120, ch=2880, pidx=0, pcount=1, rects=2, plen=len(payload))
    files["frame_rects.bin"] = hdr + payload
    vec["frame_rects"] = {
        "file": "frame_rects.bin",
        "header": {"magic": "PLFR", "version": 1, "kind": 1, "flags": 1, "seq": 1,
                   "capture_ts_ns": 1_000_000_000, "send_ts_ns": 1_000_500_000,
                   "canvas_w": 5120, "canvas_h": 2880, "part_index": 0, "part_count": 1,
                   "rect_count": 2, "payload_len": len(payload)},
        "rects": [
            {"x": 0, "y": 0, "w": 4, "h": 2, "format": 1, "data_hex": nv12.hex()},
            {"x": 10, "y": 6, "w": 2, "h": 2, "format": 2, "data_hex": bgra.hex()},
        ],
    }

    # --- video: HEVC params part (part 0 of 2), payload is opaque bytes
    hevc = bytes.fromhex("00000001400c01") + bytes.fromhex("0000000142010101")
    files["frame_hevc_params.bin"] = frame_header(2, 0b100, 42, 5, 6, 5120, 2880, 0, 2, 0, len(hevc)) + hevc
    vec["frame_hevc_params"] = {
        "file": "frame_hevc_params.bin",
        "header": {"kind": 2, "flags": 4, "seq": 42, "capture_ts_ns": 5, "send_ts_ns": 6,
                   "canvas_w": 5120, "canvas_h": 2880, "part_index": 0, "part_count": 2,
                   "rect_count": 0, "payload_len": len(hevc)},
        "payload_hex": hevc.hex(),
    }

    # --- audio: 2 frames stereo s16le
    pcm = struct.pack("<4h", 1, -1, 32767, -32768)
    files["audio.bin"] = audio_header(1, 2, 48000, 7, 2, 123456789, len(pcm)) + pcm
    vec["audio"] = {"file": "audio.bin",
                    "header": {"magic": "PLAU", "version": 1, "format": 1, "channels": 2,
                               "sample_rate": 48000, "seq": 7, "frames": 2,
                               "capture_ts_ns": 123456789, "payload_len": len(pcm)},
                    "payload_hex": pcm.hex()}

    # --- camera frame (PROTOCOL.md §7.1): a tiny stand-in payload, the header is what is tested
    jpg = bytes([0xFF, 0xD8, 0xFF, 0xD9])
    files["camera.bin"] = camera_header(1, 1280, 720, 9, 987654321, len(jpg)) + jpg
    vec["camera"] = {"file": "camera.bin",
                     "header": {"magic": "PLCM", "version": 1, "codec": 1, "width": 1280, "height": 720,
                                "seq": 9, "capture_ts_ns": 987654321, "payload_len": len(jpg)},
                     "payload_hex": jpg.hex()}

    # --- control framing (byte-exact: compact JSON, key order as written)
    hello = {"t": "hello", "proto": 1, "sender_id": "11111111-2222-3333-4444-555555555555",
             "name": "Mac mini", "os": "macos", "caps": ["nv12", "bgra", "hevc"], "max_stripes": 4}
    files["control_hello.bin"] = control_frame(hello)
    vec["control_hello"] = {"file": "control_hello.bin", "json": hello,
                            "note": "decoders must accept any key order/whitespace; this file is the compact encoding"}

    # --- input messages (PROTOCOL.md §5.5): five frames back to back
    inputs = [{"t": "input_active", "on": True}, {"t": "input_ptr", "x": 32768, "y": 16384},
              {"t": "input_rel", "dx": -256, "dy": 128}, {"t": "input_btn", "b": 1, "d": True}, {"t": "input_scroll", "dx": 0, "dy": -120},
              {"t": "input_key", "u": 4, "p": 7, "d": True}, {"t": "input_release"},
              {"t": "input_state", "on": False, "why": "accessibility", "rel": True}]
    files["control_input.bin"] = b"".join(control_frame(m) for m in inputs)
    vec["control_input"] = {"file": "control_input.bin", "json": inputs,
                            "note": "concatenated control frames, compact JSON in this key order"}

    # --- capture messages (PROTOCOL.md §5.6)
    caps = [{"t": "capture_request", "kind": "camera", "w": 1280, "h": 720, "fps": 30},
            {"t": "capture_request", "kind": "mic", "rate": 48000, "ch": 1},
            {"t": "capture_state", "kind": "mic", "on": False, "why": "disabled"},
            {"t": "capture_stop", "kind": "camera"}]
    files["control_capture.bin"] = b"".join(control_frame(m) for m in caps)
    vec["control_capture"] = {"file": "control_capture.bin", "json": caps,
                              "note": "concatenated control frames, compact JSON in this key order"}

    # --- hello with files_only (PROTOCOL.md §4.2/§5.7): the field defaults to false when absent
    hello_files = dict(hello, files_only=True)
    files["control_hello_files_only.bin"] = control_frame(hello_files)
    vec["control_hello_files_only"] = {"file": "control_hello_files_only.bin", "json": hello_files,
                                       "note": "a files-only session announces itself in hello"}

    # --- files records (PROTOCOL.md §5.7): [u32 LE length][kind byte][payload]
    def file_record(kind, payload):
        b = struct.pack("<I", 1 + len(payload)) + bytes([kind]) + payload
        assert len(b) == 5 + len(payload)
        return b

    offer = {"t": "file_offer", "id": 1, "path": "notes/hello.txt", "size": 6, "mtime_ns": 1700000000000000000,
             "base_mtime_ns": 1690000000000000000}
    offer_json = json.dumps(offer, separators=(",", ":"), sort_keys=False).encode()
    files["files_record_offer.bin"] = file_record(0, offer_json)
    vec["files_record_offer"] = {"file": "files_record_offer.bin", "kind": 0, "json": offer,
                                 "note": "files-connection JSON record (kind 0); base_mtime_ns marks an edit round-trip (§5.7), may be absent"}

    data = bytes([0x50, 0x61, 0x6E])
    hdr = struct.pack("<IQI", 1, 0, len(data))
    files["files_record_data.bin"] = file_record(1, hdr + data)
    vec["files_record_data"] = {"file": "files_record_data.bin", "kind": 1,
                                "data_header": {"file_id": 1, "offset": 0, "data_len": len(data)},
                                "payload_hex": data.hex(),
                                "note": "files-connection data record (kind 1): 16-byte header + bytes"}

    # --- crypto: pairing + auth + tokens with fixed keys
    sender_id = uuid.UUID("11111111-2222-3333-4444-555555555555").bytes
    receiver_id = uuid.UUID("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee").bytes
    s_priv = bytes(range(1, 33))
    r_priv = bytes(range(33, 65))
    s_pub, r_pub = x25519(s_priv, BASE), x25519(r_priv, BASE)
    shared = x25519(s_priv, r_pub)
    assert shared == x25519(r_priv, s_pub)
    sender_nonce = bytes([0x5A] * 16)
    pair_nonce = bytes([0xA5] * 16)
    transcript = hashlib.sha256(b"PanelLink pair v1" + sender_id + receiver_id + s_pub + r_pub
                                + sender_nonce + pair_nonce).digest()
    sas_int = int.from_bytes(hm(shared, b"sas" + transcript)[:4], "big") % 1_000_000
    sas = f"{sas_int:06d}"
    psk = hkdf(shared, transcript, b"PanelLink psk v1")
    pair_confirm = hm(psk, b"sender-confirm" + transcript)
    pair_done = hm(psk, b"receiver-confirm" + transcript)

    receiver_nonce = bytes([0x01] * 16)
    auth_sender_nonce = bytes([0x02] * 16)
    auth_mac = hm(psk, b"auth-sender" + receiver_nonce + auth_sender_nonce)
    auth_ok_mac = hm(psk, b"auth-receiver" + auth_sender_nonce + receiver_nonce)
    session_key = hkdf(psk, receiver_nonce + auth_sender_nonce, b"PanelLink session v1")
    video_tokens = [hm(session_key, b"video" + bytes([i])) for i in range(4)]
    audio_token = hm(session_key, b"audio")
    mic_token = hm(session_key, b"mic")
    camera_token = hm(session_key, b"camera")
    files_token = hm(session_key, b"files")
    session_id = uuid.UUID("99999999-8888-7777-6666-555555555555").bytes

    files["channel_hello_files.bin"] = channel_hello(5, 0, 1, session_id, files_token)
    vec["channel_hello_files"] = {"file": "channel_hello_files.bin", "channel": 5,
                                  "stripe_index": 0, "stripe_count": 1,
                                  "session_id": str(uuid.UUID(bytes=session_id)),
                                  "token_hex": files_token.hex()}

    files["channel_hello_video1.bin"] = channel_hello(1, 1, 2, session_id, video_tokens[1])
    vec["channel_hello_video1"] = {"file": "channel_hello_video1.bin", "channel": 1,
                                   "stripe_index": 1, "stripe_count": 2,
                                   "session_id": str(uuid.UUID(bytes=session_id)),
                                   "token_hex": video_tokens[1].hex()}

    vec["crypto"] = {
        "sender_id": str(uuid.UUID(bytes=sender_id)),
        "receiver_id": str(uuid.UUID(bytes=receiver_id)),
        "sender_priv_hex": s_priv.hex(), "receiver_priv_hex": r_priv.hex(),
        "sender_pub_hex": s_pub.hex(), "receiver_pub_hex": r_pub.hex(),
        "shared_hex": shared.hex(),
        "sender_nonce_hex": sender_nonce.hex(), "pair_nonce_hex": pair_nonce.hex(),
        "transcript_hex": transcript.hex(), "sas": sas, "psk_hex": psk.hex(),
        "pair_confirm_mac_hex": pair_confirm.hex(), "pair_done_mac_hex": pair_done.hex(),
        "receiver_nonce_hex": receiver_nonce.hex(), "auth_sender_nonce_hex": auth_sender_nonce.hex(),
        "auth_mac_hex": auth_mac.hex(), "auth_ok_mac_hex": auth_ok_mac.hex(),
        "session_key_hex": session_key.hex(),
        "video_token_hex": [t.hex() for t in video_tokens],
        "audio_token_hex": audio_token.hex(),
        "mic_token_hex": mic_token.hex(),
        "camera_token_hex": camera_token.hex(),
        "files_token_hex": files_token.hex(),
        "auth_mac_b64": b64(auth_mac),
    }
    return files, vec


def main():
    files, vec = build()
    vec_json = (json.dumps(vec, indent=2, sort_keys=True) + "\n").encode()
    files["vectors.json"] = vec_json
    if "--check" in sys.argv:
        stale = [n for n, d in files.items() if not (OUT / n).exists() or (OUT / n).read_bytes() != d]
        if stale:
            print("stale vectors:", ", ".join(stale))
            sys.exit(1)
        print("vectors up to date")
        return
    OUT.mkdir(parents=True, exist_ok=True)
    for n, d in files.items():
        (OUT / n).write_bytes(d)
    print(f"wrote {len(files)} files to {OUT}")


if __name__ == "__main__":
    main()
