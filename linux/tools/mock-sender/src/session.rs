// SPDX-License-Identifier: GPL-3.0-only
//! Control handshake: hello, pairing (§4.3), auth (§4.4), then channel setup and `start`.
use crate::net;
use crate::store::{random, Store};
use crate::{Config, Res};
use panelin5k_protocol::channel::{ChannelHello, ChannelKind};
use panelin5k_protocol::control::*;
use panelin5k_protocol::crypto::*;
use std::io::{Read, Write};
use std::net::TcpStream;

pub struct Session {
    pub control: TcpStream,
    pub video: Vec<TcpStream>,
    pub audio: Option<TcpStream>,
    pub stripes: usize,
    pub max_inflight: usize,
    pub display_w: u32,
    pub display_h: u32,
    pub display_hz: u32,
    pub receiver_id: String,
    pub receiver_name: String,
    pub key: [u8; 32],
    pub session_id: [u8; 16],
    pub ctl_addr: std::net::SocketAddr,
}

pub fn send(s: &mut TcpStream, m: &Control) -> Res<()> {
    s.write_all(&encode_frame(m)?)?;
    Ok(())
}

pub fn recv(s: &mut TcpStream) -> Res<Control> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_CONTROL_LEN { return Err(format!("control frame too large: {n}").into()); }
    let mut body = vec![0u8; n];
    s.read_exact(&mut body)?;
    Ok(Control::parse(&body)?)
}

/// Receive, skipping unknown messages, failing on `error`.
fn expect(s: &mut TcpStream, what: &str) -> Res<Control> {
    loop {
        match recv(s)? {
            Control::Unknown => continue,
            Control::Error { code, msg } => return Err(format!("receiver error while waiting for {what}: {code} {msg}").into()),
            m => return Ok(m),
        }
    }
}

fn read_sas(cfg: &Config, mine: &str) -> Res<bool> {
    if let Some(f) = &cfg.sas_check { return Ok((f.0)(mine)); }
    if cfg.sas.as_deref() == Some("any") { return Ok(true); } // tests only: skips the MITM check
    let typed = match &cfg.sas {
        Some(s) => s.clone(),
        None => {
            eprint!("Pairing: enter the 6 digits shown full-screen on the iMac: ");
            let mut l = String::new();
            std::io::stdin().read_line(&mut l)?;
            l.trim().to_string()
        }
    };
    Ok(typed == mine)
}

pub fn connect(cfg: &Config, store: &mut Store) -> Res<Session> {
    let ctl_addr = net::resolve(&cfg.host, cfg.control_port, cfg.iface.as_deref())?;
    let mut c = net::connect(ctl_addr, cfg.iface.as_deref(), false)?;
    let sender_id = store.sender_id();
    let files_on = cfg.files || cfg.files_only;
    let mut caps = vec!["nv12".into(), "bgra".into()];
    if files_on { caps.push("files".into()); }
    send(&mut c, &Control::Hello {
        proto: 1, sender_id: sender_id.clone(), name: cfg.name.clone(), os: "linux".into(),
        caps, max_stripes: cfg.max_stripes,
        files_only: cfg.files_only,
    })?;
    let ack = expect(&mut c, "hello_ack")?;
    let Control::HelloAck { proto, receiver_id, name, display, stripes, max_inflight, paired, receiver_nonce, .. } = ack
        else { return Err("expected hello_ack".into()) };
    if proto != 1 { return Err(format!("receiver speaks protocol {proto}").into()); }
    if stripes == 0 || stripes > cfg.max_stripes { return Err(format!("receiver chose {stripes} stripes, we offered up to {}", cfg.max_stripes).into()); }
    let receiver_nonce: [u8; 16] = b64_array(&receiver_nonce)?;
    let sid = uuid_bytes(&sender_id).ok_or("bad sender id")?;
    let rid = uuid_bytes(&receiver_id).ok_or("bad receiver id")?;

    let mut psk = store.psk(&receiver_id);
    if !paired || cfg.pair {
        let (sk, sn): ([u8; 32], [u8; 16]) = (random(), random());
        let spub = public_key(&sk);
        send(&mut c, &Control::PairBegin { sender_pub: b64_encode(&spub), sender_nonce: b64_encode(&sn) })?;
        let Control::PairOffer { receiver_pub, pair_nonce } = expect(&mut c, "pair_offer")? else { return Err("expected pair_offer".into()) };
        let (rpub, pn): ([u8; 32], [u8; 16]) = (b64_array(&receiver_pub)?, b64_array(&pair_nonce)?);
        let keys = PairKeys::derive(&x25519(&sk, &rpub), &PairInputs {
            sender_id: &sid, receiver_id: &rid, sender_pub: &spub, receiver_pub: &rpub, sender_nonce: &sn, pair_nonce: &pn });
        eprintln!("Pairing code (must match the iMac): {}", keys.sas);
        if !read_sas(cfg, &keys.sas)? {
            let _ = send(&mut c, &Control::PairCancel {});
            return Err("typed code does not match: pairing cancelled".into());
        }
        send(&mut c, &Control::PairConfirm { mac: b64_encode(&keys.sender_confirm()) })?;
        let Control::PairDone { mac } = expect(&mut c, "pair_done")? else { return Err("expected pair_done".into()) };
        if !ct_eq(&b64_array::<32>(&mac)?, &keys.receiver_confirm()) { return Err("pair_done MAC mismatch".into()); }
        store.set_psk(&receiver_id, &keys.psk)?;
        psk = Some(keys.psk);
        eprintln!("Paired with {name}.");
    } else if psk.is_none() {
        return Err("receiver is already paired with another sender; reset pairing on the receiver, or pass --pair once it offers pairing".into());
    }
    let psk = psk.ok_or("no pairing key for this receiver; run with --pair")?;

    let sn: [u8; 16] = random();
    send(&mut c, &Control::Auth { sender_nonce: b64_encode(&sn), mac: b64_encode(&auth_sender_mac(&psk, &receiver_nonce, &sn)) })?;
    let Control::AuthOk { session_id, mac } = expect(&mut c, "auth_ok")? else { return Err("expected auth_ok".into()) };
    if !ct_eq(&b64_array::<32>(&mac)?, &auth_receiver_mac(&psk, &receiver_nonce, &sn)) { return Err("auth_ok MAC mismatch".into()); }
    let session_id = uuid_bytes(&session_id).ok_or("bad session id")?;
    let key = session_key(&psk, &receiver_nonce, &sn);

    // Channels (§3): `stripes` video connections and one audio connection, each with a channel hello.
    // A file-exchange-only session skips them (and `start`) entirely: the display is not taken over.
    let (video, audio) = if cfg.files_only {
        (Vec::new(), None)
    } else {
        let mut video = Vec::new();
        let vaddr = net::with_port(ctl_addr, cfg.video_port);
        for i in 0..stripes as u8 {
            let mut s = net::connect(vaddr, cfg.iface.as_deref(), true)?;
            s.write_all(&ChannelHello { channel: ChannelKind::Video, stripe_index: i, stripe_count: stripes as u8, session_id, token: video_token(&key, i) }.encode())?;
            video.push(s);
        }
        let audio = if cfg.audio {
            let mut s = net::connect(net::with_port(ctl_addr, cfg.audio_port), cfg.iface.as_deref(), false)?;
            s.write_all(&ChannelHello { channel: ChannelKind::Audio, stripe_index: 0, stripe_count: 1, session_id, token: audio_token(&key) }.encode())?;
            Some(s)
        } else { None };
        send(&mut c, &Control::Start { w: display.w, h: display.h, hz: display.hz })?;
        loop {
            match expect(&mut c, "started")? { Control::Started {} => break, _ => continue }
        }
        (video, audio)
    };
    Ok(Session { control: c, video, audio, stripes: stripes as usize, max_inflight: max_inflight.max(1) as usize,
        display_w: display.w, display_h: display.h, display_hz: display.hz, receiver_id, receiver_name: name, key, session_id, ctl_addr })
}
