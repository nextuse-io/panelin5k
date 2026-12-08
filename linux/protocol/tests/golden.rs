// SPDX-License-Identifier: GPL-3.0-only
//! Every golden vector in protocol/vectors/ (PROTOCOL.md §9).
use panelin5k_protocol::{audio::*, camera::*, channel::*, control::*, crypto::*, frame::*};
use serde_json::Value;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol/vectors")
}
fn vectors() -> Value {
    serde_json::from_slice(&std::fs::read(dir().join("vectors.json")).unwrap()).unwrap()
}
fn file(v: &Value) -> Vec<u8> {
    std::fs::read(dir().join(v["file"].as_str().unwrap())).unwrap()
}
fn hx<const N: usize>(v: &Value) -> [u8; N] {
    hex::decode(v.as_str().unwrap()).unwrap().try_into().unwrap()
}

#[test]
fn control_hello() {
    let v = &vectors()["control_hello"];
    let bytes = file(v);
    let (json, used) = decode_frame(&bytes).unwrap().unwrap();
    assert_eq!(used, bytes.len());
    let msg = Control::parse(json).unwrap();
    assert_eq!(
        msg,
        Control::Hello {
            proto: 1,
            sender_id: v["json"]["sender_id"].as_str().unwrap().into(),
            name: "Mac mini".into(),
            os: "macos".into(),
            caps: vec!["nv12".into(), "bgra".into(), "hevc".into()],
            max_stripes: 4,
            files_only: false,
        }
    );
    // Compact re-encode must match byte for byte (field order as in the vector).
    assert_eq!(encode_frame(&msg).unwrap(), bytes);
    // Decoding tolerates reordered keys, whitespace and unknown fields.
    let loose = br#"{ "max_stripes": 4, "extra": 1, "t": "hello", "proto": 1, "caps": [], "os": "x", "name": "n", "sender_id": "s" }"#;
    assert!(matches!(Control::parse(loose).unwrap(), Control::Hello { files_only: false, .. }));
    assert_eq!(Control::parse(br#"{"t":"from_the_future","a":1}"#).unwrap(), Control::Unknown);
}

#[test]
fn control_hello_files_only() {
    let v = &vectors()["control_hello_files_only"];
    let bytes = file(v);
    let (json, used) = decode_frame(&bytes).unwrap().unwrap();
    assert_eq!(used, bytes.len());
    let msg = Control::parse(json).unwrap();
    assert_eq!(msg, Control::Hello {
        proto: 1,
        sender_id: v["json"]["sender_id"].as_str().unwrap().into(),
        name: "Mac mini".into(),
        os: "macos".into(),
        caps: vec!["nv12".into(), "bgra".into(), "hevc".into()],
        max_stripes: 4,
        files_only: true,
    });
    assert_eq!(encode_frame(&msg).unwrap(), bytes);
}

#[test]
fn files_records() {
    use panelin5k_protocol::files::*;
    // JSON record
    let v = &vectors()["files_record_offer"];
    let bytes = file(v);
    let (r, used) = decode_record(&bytes).unwrap().unwrap();
    assert_eq!(used, bytes.len());
    let Record::Json(j) = &r else { panic!("expected a JSON record") };
    assert_eq!(FileMsg::parse(j).unwrap(), FileMsg::FileOffer {
        id: 1, path: "notes/hello.txt".into(), size: 6, mtime_ns: 1_700_000_000_000_000_000,
        base_mtime_ns: Some(1_690_000_000_000_000_000),
    });
    assert_eq!(encode_record(&r, &mut Vec::new()).is_err(), false);
    let mut out = Vec::new();
    encode_record(&r, &mut out).unwrap();
    assert_eq!(out, bytes);

    // Data record
    let v = &vectors()["files_record_data"];
    let bytes = file(v);
    let (r, used) = decode_record(&bytes).unwrap().unwrap();
    assert_eq!(used, bytes.len());
    assert_eq!(r, Record::Data {
        header: DataHeader { file_id: 1, offset: 0, data_len: 3 },
        data: hex::decode(v["payload_hex"].as_str().unwrap()).unwrap(),
    });
    encode_record(&r, &mut out).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn channel_hello_files() {
    let v = &vectors()["channel_hello_files"];
    let bytes = file(v);
    let h = ChannelHello::decode(&bytes).unwrap();
    assert_eq!(h.channel, ChannelKind::Files);
    assert_eq!(h.stripe_index, 0);
    assert_eq!(h.stripe_count, 1);
    assert_eq!(h.session_id, uuid_bytes(v["session_id"].as_str().unwrap()).unwrap());
    assert_eq!(h.token, hx::<32>(&v["token_hex"]));
    assert_eq!(h.encode().to_vec(), bytes);
}

#[test]
fn control_framing_limits() {
    assert!(decode_frame(&[1, 0]).unwrap().is_none());
    assert!(decode_frame(&[5, 0, 0, 0, b'{']).unwrap().is_none());
    assert!(decode_frame(&(MAX_CONTROL_LEN as u32 + 1).to_le_bytes()).is_err());
}

#[test]
fn channel_hello_video1() {
    let v = &vectors()["channel_hello_video1"];
    let bytes = file(v);
    let h = ChannelHello::decode(&bytes).unwrap();
    assert_eq!(h.channel, ChannelKind::Video);
    assert_eq!(h.stripe_index as u64, v["stripe_index"].as_u64().unwrap());
    assert_eq!(h.stripe_count as u64, v["stripe_count"].as_u64().unwrap());
    assert_eq!(h.session_id, uuid_bytes(v["session_id"].as_str().unwrap()).unwrap());
    assert_eq!(h.token, hx::<32>(&v["token_hex"]));
    assert_eq!(h.encode().to_vec(), bytes);
}

#[test]
fn frame_rects() {
    let v = &vectors()["frame_rects"];
    let bytes = file(v);
    let h = FrameHeader::decode(&bytes).unwrap();
    let j = &v["header"];
    assert_eq!(h.kind, FrameKind::Rects);
    assert_eq!(h.flags as u64, j["flags"].as_u64().unwrap());
    assert_eq!(h.seq, j["seq"].as_u64().unwrap());
    assert_eq!(h.capture_ts_ns, j["capture_ts_ns"].as_u64().unwrap());
    assert_eq!(h.send_ts_ns, j["send_ts_ns"].as_u64().unwrap());
    assert_eq!((h.canvas_w, h.canvas_h), (5120, 2880));
    assert_eq!((h.part_index, h.part_count, h.rect_count), (0, 1, 2));
    assert_eq!(h.payload_len as u64, j["payload_len"].as_u64().unwrap());
    assert_eq!(h.encode().to_vec(), bytes[..FRAME_HEADER_LEN]);

    let payload = &bytes[FRAME_HEADER_LEN..];
    let rects = parse_rects(&h, payload).unwrap();
    let want = v["rects"].as_array().unwrap();
    assert_eq!(rects.len(), want.len());
    let mut rebuilt = Vec::new();
    for ((d, data), w) in rects.iter().zip(want) {
        assert_eq!(d.x as u64, w["x"].as_u64().unwrap());
        assert_eq!(d.y as u64, w["y"].as_u64().unwrap());
        assert_eq!(d.w as u64, w["w"].as_u64().unwrap());
        assert_eq!(d.h as u64, w["h"].as_u64().unwrap());
        assert_eq!(d.format as u64, w["format"].as_u64().unwrap());
        assert_eq!(hex::encode(data), w["data_hex"].as_str().unwrap());
        rebuilt.extend_from_slice(&d.encode());
        rebuilt.extend_from_slice(data);
    }
    assert_eq!(rebuilt, payload);
}

#[test]
fn frame_rects_rejects_bad_input() {
    let bytes = file(&vectors()["frame_rects"]);
    let h = FrameHeader::decode(&bytes).unwrap();
    let payload = &bytes[FRAME_HEADER_LEN..];
    // truncated, trailing garbage
    assert!(parse_rects(&h, &payload[..payload.len() - 1]).is_err());
    let mut longer = payload.to_vec();
    longer.push(0);
    assert!(parse_rects(&h, &longer).is_err());
    // overlap: move rect 2 onto rect 1
    let mut ov = payload.to_vec();
    let second = RECT_DESC_LEN + 12;
    ov[second..second + 4].copy_from_slice(&[0, 0, 0, 0]);
    assert!(parse_rects(&h, &ov).is_err());
    // out of bounds
    let mut oob = payload.to_vec();
    oob[0..2].copy_from_slice(&5120u16.to_le_bytes());
    assert!(parse_rects(&h, &oob).is_err());
    // bad magic / version / oversize payload
    let mut bad = bytes[..FRAME_HEADER_LEN].to_vec();
    bad[0] = b'X';
    assert!(FrameHeader::decode(&bad).is_err());
    let mut bad = bytes[..FRAME_HEADER_LEN].to_vec();
    bad[4] = 2;
    assert!(FrameHeader::decode(&bad).is_err());
    let mut bad = bytes[..FRAME_HEADER_LEN].to_vec();
    bad[44..48].copy_from_slice(&((64u32 << 20) + 1).to_le_bytes());
    assert!(FrameHeader::decode(&bad).is_err());
}

#[test]
fn frame_hevc_params() {
    let v = &vectors()["frame_hevc_params"];
    let bytes = file(v);
    let h = FrameHeader::decode(&bytes).unwrap();
    let j = &v["header"];
    assert_eq!(h.kind, FrameKind::HevcParams);
    assert_eq!(h.flags as u64, j["flags"].as_u64().unwrap());
    assert_eq!(h.flags & FLAG_IDR, FLAG_IDR);
    assert_eq!(h.seq, 42);
    assert_eq!((h.part_index, h.part_count, h.rect_count), (0, 2, 0));
    assert_eq!(hex::encode(&bytes[FRAME_HEADER_LEN..]), v["payload_hex"].as_str().unwrap());
    assert_eq!(h.payload_len as usize, bytes.len() - FRAME_HEADER_LEN);
    assert_eq!(h.encode().to_vec(), bytes[..FRAME_HEADER_LEN]);
}

#[test]
fn audio() {
    let v = &vectors()["audio"];
    let bytes = file(v);
    let h = AudioHeader::decode(&bytes).unwrap();
    let j = &v["header"];
    assert_eq!(h.format as u64, j["format"].as_u64().unwrap());
    assert_eq!(h.channels as u64, j["channels"].as_u64().unwrap());
    assert_eq!(h.sample_rate as u64, j["sample_rate"].as_u64().unwrap());
    assert_eq!(h.seq as u64, j["seq"].as_u64().unwrap());
    assert_eq!(h.frames as u64, j["frames"].as_u64().unwrap());
    assert_eq!(h.capture_ts_ns, j["capture_ts_ns"].as_u64().unwrap());
    assert_eq!(h.encode().to_vec(), bytes[..AUDIO_HEADER_LEN]);
    assert_eq!(hex::encode(&bytes[AUDIO_HEADER_LEN..]), v["payload_hex"].as_str().unwrap());
}

#[test]
fn camera() {
    let v = &vectors()["camera"];
    let bytes = file(v);
    let h = CameraHeader::decode(&bytes).unwrap();
    let j = &v["header"];
    assert_eq!(h.codec as u64, j["codec"].as_u64().unwrap());
    assert_eq!(h.width as u64, j["width"].as_u64().unwrap());
    assert_eq!(h.height as u64, j["height"].as_u64().unwrap());
    assert_eq!(h.seq as u64, j["seq"].as_u64().unwrap());
    assert_eq!(h.capture_ts_ns, j["capture_ts_ns"].as_u64().unwrap());
    assert_eq!(h.encode().to_vec(), bytes[..CAMERA_HEADER_LEN]);
    assert_eq!(hex::encode(&bytes[CAMERA_HEADER_LEN..]), v["payload_hex"].as_str().unwrap());
}

#[test]
fn control_capture() {
    let v = &vectors()["control_capture"];
    let bytes = file(v);
    let msgs = v["json"].as_array().unwrap();
    let (mut off, mut n) = (0usize, 0usize);
    while off < bytes.len() {
        let len = u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as usize;
        let body = &bytes[off + 4..off + 4 + len];
        let c = Control::parse(body).unwrap();
        assert!(!matches!(c, Control::Unknown), "message {n} parsed as Unknown");
        let expect: serde_json::Value = msgs[n].clone();
        let got: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(got, expect);
        off += 4 + len;
        n += 1;
    }
    assert_eq!(n, msgs.len());
}

#[test]
fn crypto() {
    let c = &vectors()["crypto"];
    let sender_priv = hx::<32>(&c["sender_priv_hex"]);
    let receiver_priv = hx::<32>(&c["receiver_priv_hex"]);
    let sender_pub = public_key(&sender_priv);
    let receiver_pub = public_key(&receiver_priv);
    assert_eq!(sender_pub, hx::<32>(&c["sender_pub_hex"]));
    assert_eq!(receiver_pub, hx::<32>(&c["receiver_pub_hex"]));

    let shared = x25519(&sender_priv, &receiver_pub);
    assert_eq!(shared, x25519(&receiver_priv, &sender_pub));
    assert_eq!(shared, hx::<32>(&c["shared_hex"]));

    let sender_id = uuid_bytes(c["sender_id"].as_str().unwrap()).unwrap();
    let receiver_id = uuid_bytes(c["receiver_id"].as_str().unwrap()).unwrap();
    let sender_nonce = hx::<16>(&c["sender_nonce_hex"]);
    let pair_nonce = hx::<16>(&c["pair_nonce_hex"]);
    let keys = PairKeys::derive(
        &shared,
        &PairInputs {
            sender_id: &sender_id,
            receiver_id: &receiver_id,
            sender_pub: &sender_pub,
            receiver_pub: &receiver_pub,
            sender_nonce: &sender_nonce,
            pair_nonce: &pair_nonce,
        },
    );
    assert_eq!(keys.transcript, hx::<32>(&c["transcript_hex"]));
    assert_eq!(keys.sas, c["sas"].as_str().unwrap());
    assert_eq!(keys.psk, hx::<32>(&c["psk_hex"]));
    assert_eq!(keys.sender_confirm(), hx::<32>(&c["pair_confirm_mac_hex"]));
    assert_eq!(keys.receiver_confirm(), hx::<32>(&c["pair_done_mac_hex"]));

    // Auth uses its own nonce set in the vectors.
    let receiver_nonce = hx::<16>(&c["receiver_nonce_hex"]);
    let auth_nonce = hx::<16>(&c["auth_sender_nonce_hex"]);
    let mac = auth_sender_mac(&keys.psk, &receiver_nonce, &auth_nonce);
    assert_eq!(mac, hx::<32>(&c["auth_mac_hex"]));
    assert_eq!(b64_encode(&mac), c["auth_mac_b64"].as_str().unwrap());
    assert_eq!(auth_receiver_mac(&keys.psk, &receiver_nonce, &auth_nonce), hx::<32>(&c["auth_ok_mac_hex"]));

    let sk = session_key(&keys.psk, &receiver_nonce, &auth_nonce);
    assert_eq!(sk, hx::<32>(&c["session_key_hex"]));
    for (i, t) in c["video_token_hex"].as_array().unwrap().iter().enumerate() {
        assert_eq!(video_token(&sk, i as u8), hx::<32>(t), "video token {i}");
    }
    assert_eq!(audio_token(&sk), hx::<32>(&c["audio_token_hex"]));
    assert_eq!(mic_token(&sk), hx::<32>(&c["mic_token_hex"]));
    assert_eq!(camera_token(&sk), hx::<32>(&c["camera_token_hex"]));
    assert_eq!(files_token(&sk), hx::<32>(&c["files_token_hex"]));
}

#[test]
fn control_input() {
    let v = &vectors()["control_input"];
    let bytes = file(v);
    let mut off = 0;
    let mut msgs = Vec::new();
    while let Some((json, used)) = decode_frame(&bytes[off..]).unwrap() {
        let m = Control::parse(json).unwrap();
        assert_eq!(encode_frame(&m).unwrap(), bytes[off..off + used], "re-encode must match byte for byte");
        msgs.push(m);
        off += used;
    }
    assert_eq!(off, bytes.len());
    assert_eq!(msgs, vec![
        Control::InputActive { on: true },
        Control::InputPtr { x: 32768, y: 16384 },
        Control::InputRel { dx: -256, dy: 128 },
        Control::InputBtn { b: 1, d: true },
        Control::InputScroll { dx: 0, dy: -120 },
        Control::InputKey { u: 4, p: 7, d: true },
        Control::InputRelease {},
        Control::InputState { on: false, why: "accessibility".into(), rel: true },
    ]);
}
