// SPDX-License-Identifier: GPL-3.0-only
//! Captures the real screen of this PC (Desktop Duplication, whatever GPU it has) and streams it through the
//! shared frame loop to an in-process fake receiver that parses every frame part and acknowledges it.
//! Skipped (passes with a note) when the PC has no attachable output, e.g. a service session or a headless CI runner.
use panelin5k_windows::ctl::Ctl;
use panelin5k_windows::link::{self, Hello, Sas, Store, Target};
use panelin5k_windows::planner::PlannerConfig;
use panelin5k_windows::stream::{self, StreamOpts};
use panelin5k_windows::capture;
use panelin5k_protocol::channel::{ChannelHello, CHANNEL_HELLO_LEN};
use panelin5k_protocol::control::*;
use panelin5k_protocol::crypto::*;
use panelin5k_protocol::frame::*;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

const RID: &str = "11111111-2222-4333-8444-555555555555";

#[derive(Default)]
struct Seen { frames: u64, parts: u64, bytes: u64, first_flags: Option<u16>, first_canvas: Option<(u16, u16)>, rects: u64 }

#[test]
fn real_screen_streams_to_a_receiver() {
    let outs = match capture::list_outputs() { Ok(o) if !o.is_empty() => o, other => { eprintln!("SKIPPED: no capturable output ({other:?})"); return; } };
    let out = outs.iter().find(|o| o.primary()).unwrap_or(&outs[0]).clone();
    eprintln!("capturing {} {}x{} on {}", out.name, out.w, out.h, out.adapter_name);
    let (w, h) = (out.w as u32, out.h as u32);

    let ctl_l = TcpListener::bind("127.0.0.1:0").unwrap();
    let vid_l = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = Target { host: "127.0.0.1".into(), iface: None, control_port: ctl_l.local_addr().unwrap().port(),
        video_port: vid_l.local_addr().unwrap().port(), audio_port: 0 };
    let dir = std::env::temp_dir().join(format!("panelin5k-windows-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = Store::open(&dir).unwrap();
    let psk: [u8; 32] = link::random();
    store.set_psk(RID, "Test iMac", &psk).unwrap();
    let sid = store.sender_id();

    let seen = Arc::new(Mutex::new(Seen::default()));
    let done = Arc::new(AtomicBool::new(false));
    let applied = Arc::new(AtomicU64::new(0));
    let (s2, d2, a2) = (seen.clone(), done.clone(), applied.clone());
    let receiver = thread::spawn(move || {
        let (mut c, _) = ctl_l.accept().unwrap();
        let Ok(Control::Hello { sender_id, .. }) = link::recv(&mut c) else { panic!("hello") };
        assert_eq!(sender_id, sid);
        let rnonce: [u8; 16] = link::random();
        link::send(&mut c, &Control::HelloAck { proto: 1, receiver_id: RID.into(), name: "Test iMac".into(),
            display: Display { w, h, hz: 60, bits: 8, colorspace: "srgb".into(), ppi: 218 },
            caps: vec![], stripes: 1, max_inflight: 2, paired: true, receiver_nonce: b64_encode(&rnonce) }).unwrap();
        let Ok(Control::Auth { sender_nonce, mac }) = link::recv(&mut c) else { panic!("auth") };
        let sn: [u8; 16] = b64_array(&sender_nonce).unwrap();
        assert!(ct_eq(&b64_array::<32>(&mac).unwrap(), &auth_sender_mac(&psk, &rnonce, &sn)));
        let session_id = [9u8; 16];
        link::send(&mut c, &Control::AuthOk { session_id: "09090909-0909-0909-0909-090909090909".into(),
            mac: b64_encode(&auth_receiver_mac(&psk, &rnonce, &sn)) }).unwrap();
        let key = session_key(&psk, &rnonce, &sn);
        let (mut v, _) = vid_l.accept().unwrap();
        let mut b = [0u8; CHANNEL_HELLO_LEN];
        v.read_exact(&mut b).unwrap();
        let ch = ChannelHello::decode(&b).unwrap();
        assert_eq!((ch.session_id, ch.token), (session_id, video_token(&key, 0)));
        let Ok(Control::Start { .. }) = link::recv(&mut c) else { panic!("start") };
        link::send(&mut c, &Control::Started {}).unwrap();

        // Video: parse every part, acknowledge each completed frame.
        let mut ctl_w = c.try_clone().unwrap();
        let vt = thread::spawn(move || {
            let mut hb = [0u8; FRAME_HEADER_LEN];
            while v.read_exact(&mut hb).is_ok() {
                let h = FrameHeader::decode(&hb).expect("valid frame header");
                let mut payload = vec![0u8; h.payload_len as usize];
                v.read_exact(&mut payload).unwrap();
                // Walk the rect descriptors: lengths must add up exactly.
                let (mut off, mut n) = (0usize, 0u64);
                for _ in 0..h.rect_count {
                    let d = RectDesc::decode(&payload[off..off + RECT_DESC_LEN], h.canvas_w, h.canvas_h).expect("valid rect desc");
                    off += RECT_DESC_LEN + d.data_len as usize;
                    n += 1;
                }
                assert_eq!(off, payload.len(), "rect payload length");
                let mut s = s2.lock().unwrap();
                s.parts += 1; s.bytes += (FRAME_HEADER_LEN + payload.len()) as u64; s.rects += n;
                if s.first_flags.is_none() { s.first_flags = Some(h.flags); s.first_canvas = Some((h.canvas_w, h.canvas_h)); }
                if h.part_index + 1 == h.part_count {
                    s.frames += 1;
                    drop(s);
                    a2.fetch_add(1, Ordering::Relaxed);
                    let t = link::now_ns();
                    let _ = link::send(&mut ctl_w, &Control::FrameApplied { seq: h.seq, rx_ns: t, applied_ns: t });
                }
            }
        });
        // Control: answer pings until the sender says bye.
        loop {
            match link::recv(&mut c) {
                Ok(Control::Ping { t1 }) => { let t = link::now_ns(); let _ = link::send(&mut c, &Control::Pong { t1, t2: t, t3: t }); }
                Ok(Control::Bye { .. }) | Err(_) => break,
                Ok(_) => {}
            }
        }
        d2.store(true, Ordering::SeqCst);
        drop(c);
        let _ = vt.join();
    });

    let hello = Hello { name: "Test PC".into(), max_stripes: 1, pair: false, files: false, files_only: false, sas: Sas::Fixed("x".into()) };
    let a = link::handshake(&target, &hello, &mut store).expect("handshake");
    let cap = capture::start(&out).expect("capture start");
    let sess = link::start(a, &target, false).expect("start");
    let opts = StreamOpts { secs: 3.0, quiet: true, refine_quiet_ms: 50, planner: PlannerConfig::default(),
        stop: Arc::new(AtomicBool::new(false)), pace_lead_ms: None, ctl: Some(Ctl::new()), scale: 1.0, stall_timeout_s: 3.0 };
    let r = stream::run(sess, cap, &opts).expect("stream");
    receiver.join().unwrap();
    let s = seen.lock().unwrap();
    eprintln!("sender: {} frames sent, {} captured; receiver saw {} frames / {} parts / {} rects / {:.2} MB, first flags {:?}",
        r.sent, r.captured, s.frames, s.parts, s.rects, s.bytes as f64 / 1e6, s.first_flags);
    assert!(s.frames >= 1, "the receiver got at least the first full frame");
    assert!(s.first_flags.unwrap() & FLAG_FULL != 0, "first frame is a full frame");
    assert_eq!(s.first_canvas, Some((w as u16, h as u16)));
    assert!(s.bytes as usize >= (w * h) as usize * 3 / 2, "a full NV12 frame is at least w*h*1.5 bytes");
    assert_eq!(r.sent, s.frames);
    let _ = std::fs::remove_dir_all(&dir);
    let _: Option<TcpStream> = None;
}

