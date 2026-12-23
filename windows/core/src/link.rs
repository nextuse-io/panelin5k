// SPDX-License-Identifier: GPL-3.0-only
//! Connection setup and the control handshake (PROTOCOL.md §1, §3, §4) on Windows: scoped IPv6
//! link-local, hello, pairing (X25519 numeric comparison), auth, channels, start.
//! Port of `linux/sender/src/link.rs`. Differences: the clock is QueryPerformanceCounter (via
//! `Instant`), the identity and pairing keys live DPAPI-protected under `%LOCALAPPDATA%\Panelin5K`,
//! interface names resolve through IP Helper, there is no `SO_BINDTODEVICE` (the scope id pins
//! link-local routes), and hello says `os: "windows"`.
use crate::Res;
use panelin5k_protocol::channel::{ChannelHello, ChannelKind};
use panelin5k_protocol::control::*;
use panelin5k_protocol::crypto::*;
use serde_json::{json, Value};
use socket2::{Domain, Protocol, SockAddr, Socket, TcpKeepalive, Type};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

// ---------- clock ----------

/// Monotonic nanoseconds since the first call (the protocol only needs a steady local clock;
/// the receiver's offset comes from the ping/pong exchange, PROTOCOL.md §5.3).
pub fn now_ns() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_nanos() as u64 + 1_000_000_000
}

/// Clock offset (receiver - sender) from the pings of the last minute (PROTOCOL.md §5.3).
/// The clocks drift (tens to hundreds of ppm), so the newest-minimum-RTT sample goes stale: a line is
/// fitted through the low-RTT samples and read at the current time. Fewer than 8 samples, or less
/// than 8 s of spread, fall back to the minimum-RTT sample.
#[derive(Default)]
pub struct ClockSync { samples: std::collections::VecDeque<(i64, i64, i64)> } // (rtt, offset, t4)

impl ClockSync {
    pub fn add(&mut self, t1: u64, t2: u64, t3: u64, t4: u64) {
        let (t1, t2, t3, t4) = (t1 as i64, t2 as i64, t3 as i64, t4 as i64);
        self.samples.push_back(((t4 - t1) - (t3 - t2), ((t2 - t1) + (t3 - t4)) / 2, t4));
        if self.samples.len() > 60 { self.samples.pop_front(); }
    }
    pub fn offset(&self) -> Option<i64> { self.offset_at(now_ns() as i64) }
    pub fn offset_at(&self, at: i64) -> Option<i64> {
        let best = self.samples.iter().min_by_key(|s| s.0)?;
        let keep: Vec<&(i64, i64, i64)> = self.samples.iter().filter(|s| s.0 <= best.0 * 2 + 200_000).collect();
        let (first, last) = (keep.iter().map(|s| s.2).min()?, keep.iter().map(|s| s.2).max()?);
        if keep.len() < 8 || last - first < 8_000_000_000 { return Some(best.1); }
        let n = keep.len() as f64;
        let (mx, my) = (keep.iter().map(|s| (s.2 - first) as f64).sum::<f64>() / n, keep.iter().map(|s| s.1 as f64).sum::<f64>() / n);
        let (mut sxx, mut sxy) = (0.0, 0.0);
        for s in &keep { let (dx, dy) = ((s.2 - first) as f64 - mx, s.1 as f64 - my); sxx += dx * dx; sxy += dx * dy; }
        let slope = (sxy / sxx).clamp(-1e-3, 1e-3);
        Some((my + slope * ((at - first) as f64 - mx)).round() as i64)
    }
    pub fn min_rtt_ns(&self) -> Option<i64> { self.samples.iter().map(|s| s.0).min() }
}

#[cfg(test)]
mod clock_tests {
    use super::*;
    #[test]
    fn follows_a_drifting_clock() {
        let mut c = ClockSync::default();
        // receiver runs 300 ppm fast, offset 5 s at t=0, 0.2 ms RTT, one ping per second for 40 s
        let off = |t: i64| 5_000_000_000 + t * 3 / 10_000;
        for i in 0..40i64 {
            let t1 = 1_000_000_000 + i * 1_000_000_000;
            let t2 = t1 + 100_000 + off(t1);
            c.add(t1 as u64, t2 as u64, t2 as u64, (t1 + 200_000) as u64);
        }
        let at = 39_000_000_000i64 + 1_000_000_000 + 30_000_000;
        let err = (c.offset_at(at).unwrap() - off(at)).abs();
        assert!(err < 100_000, "error {err} ns");
    }
}

// ---------- DPAPI ----------

mod dpapi {
    use std::io;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};

    const ENTROPY: &[u8] = b"Panelin5K sender store v1";

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB { CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 } }

    fn run(data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
        let (input, entropy) = (blob(data), blob(ENTROPY));
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe {
            if protect {
                CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null(), std::ptr::null(), 0, &mut out)
            } else {
                CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, std::ptr::null(), std::ptr::null(), 0, &mut out)
            }
        };
        if ok == 0 { return Err(io::Error::last_os_error()); }
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
        unsafe { LocalFree(out.pbData as _) };
        Ok(v)
    }
    pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> { run(data, true) }
    pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> { run(data, false) }
}

// ---------- identity and keys ----------

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).expect("os randomness");
    b
}

fn uuid_v4() -> String {
    let mut b: [u8; 16] = random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// `%LOCALAPPDATA%\Panelin5K\sender.dat` (DPAPI, current user): sender id and one pairing key per receiver id.
pub struct Store { path: PathBuf, v: Value }

impl Store {
    pub fn default_dir() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        base.join("Panelin5K")
    }
    pub fn open(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("sender.dat");
        let mut v = Self::read(&path).unwrap_or_else(|| json!({}));
        if v.get("sender_id").is_none() { v["sender_id"] = json!(uuid_v4()); }
        if v.get("peers").is_none() { v["peers"] = json!({}); }
        let s = Self { path, v };
        s.save()?;
        Ok(s)
    }
    fn read(path: &Path) -> Option<Value> {
        let raw = std::fs::read(path).ok()?;
        serde_json::from_slice(&dpapi::unprotect(&raw).ok()?).ok()
    }
    pub fn sender_id(&self) -> String { self.v["sender_id"].as_str().unwrap().to_string() }
    pub fn psk(&mut self, rid: &str) -> Option<[u8; 32]> {
        self.reload();
        self.v["peers"][rid]["psk"].as_str().and_then(|s| b64_array::<32>(s).ok())
    }
    fn reload(&mut self) {
        if let Some(v) = Self::read(&self.path) {
            if v.get("sender_id").is_some() { self.v = v; }
        }
        if self.v.get("peers").is_none() { self.v["peers"] = json!({}); }
    }
    pub fn set_psk(&mut self, rid: &str, name: &str, psk: &[u8; 32]) -> io::Result<()> {
        self.reload();
        self.v["peers"][rid] = json!({ "psk": b64_encode(psk), "name": name });
        self.save()
    }
    pub fn forget(&mut self, rid: &str) -> io::Result<bool> {
        self.reload();
        let had = self.v["peers"].as_object_mut().map(|m| m.remove(rid).is_some()).unwrap_or(false);
        self.save()?;
        Ok(had)
    }
    /// Reads the file again first: another handle (a session thread that just paired) may have changed it.
    pub fn reload_peers(&mut self) -> Vec<(String, String)> { self.reload(); self.peers() }
    pub fn peers(&self) -> Vec<(String, String)> {
        self.v["peers"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v["name"].as_str().unwrap_or("").to_string())).collect()).unwrap_or_default()
    }
    fn save(&self) -> io::Result<()> {
        let tmp = self.path.with_extension("dat.tmp");
        let sealed = dpapi::protect(serde_json::to_string(&self.v).unwrap().as_bytes())?;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&sealed)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(tmp, &self.path) // replaces an existing file on Windows
    }
}

// ---------- sockets ----------

/// Parse `host` or `host%iface` (e.g. `fe80::1%Ethernet 3`); `iface` can also come separately.
pub fn resolve(host: &str, port: u16, iface: Option<&str>) -> io::Result<SocketAddr> {
    let (h, scope) = match host.split_once('%') { Some((h, s)) => (h, Some(s)), None => (host, iface) };
    let ip: IpAddr = h.trim_matches(|c| c == '[' || c == ']').parse()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, format!("bad address {h}: {e}")))?;
    Ok(match ip {
        IpAddr::V6(v6) => {
            let scope_id = match scope {
                Some(s) => if_index(s)?,
                None if is_link_local(&v6) => return Err(io::Error::new(io::ErrorKind::InvalidInput, "link-local address needs %iface or --iface")),
                None => 0,
            };
            SocketAddr::V6(SocketAddrV6::new(v6, port, 0, scope_id))
        }
        v4 => SocketAddr::new(v4, port),
    })
}

pub fn is_link_local(a: &Ipv6Addr) -> bool { (a.segments()[0] & 0xffc0) == 0xfe80 }

/// Interface index from a number or a friendly name (`Ethernet 3`).
pub fn if_index(name: &str) -> io::Result<u32> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{ConvertInterfaceAliasToLuid, ConvertInterfaceLuidToIndex};
    use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
    if let Ok(n) = name.parse::<u32>() { return Ok(n); }
    let w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut luid: NET_LUID_LH = unsafe { std::mem::zeroed() };
    let not_found = || io::Error::new(io::ErrorKind::NotFound, format!("no such interface {name}"));
    if unsafe { ConvertInterfaceAliasToLuid(w.as_ptr(), &mut luid) } != 0 { return Err(not_found()); }
    let mut idx = 0u32;
    if unsafe { ConvertInterfaceLuidToIndex(&luid, &mut idx) } != 0 || idx == 0 { return Err(not_found()); }
    Ok(idx)
}

/// Connect with the protocol's socket options. `video` raises the buffers to 8 MiB.
pub fn connect(addr: SocketAddr, video: bool) -> io::Result<TcpStream> {
    let s = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    s.set_nodelay(true)?;
    if video {
        s.set_send_buffer_size(8 << 20)?;
        s.set_recv_buffer_size(8 << 20)?;
    }
    s.set_tcp_keepalive(&TcpKeepalive::new().with_time(Duration::from_secs(2)).with_interval(Duration::from_secs(1)))?;
    s.connect_timeout(&SockAddr::from(addr), Duration::from_secs(3))?;
    Ok(s.into())
}

fn with_port(a: SocketAddr, port: u16) -> SocketAddr {
    let mut a = a;
    a.set_port(port);
    a
}

// ---------- control framing ----------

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

fn expect(s: &mut TcpStream, what: &str) -> Res<Control> {
    loop {
        match recv(s)? {
            Control::Unknown => continue,
            Control::Error { code, msg } => return Err(format!("receiver error while waiting for {what}: {code} {msg}").into()),
            m => return Ok(m),
        }
    }
}

// ---------- handshake ----------

pub struct Target {
    pub host: String,
    pub iface: Option<String>,
    pub control_port: u16,
    pub video_port: u16,
    pub audio_port: u16,
}

/// How the pairing code typed by the user is obtained: from stdin, a fixed string, or a callback (tests).
pub enum Sas {
    Prompt,
    Fixed(String),
    /// Called with (the sender's own code, the receiver's name); returns whether the user typed the same.
    Check(Box<dyn Fn(&str, &str) -> bool + Send>),
}

pub struct Hello { pub name: String, pub max_stripes: u32, pub pair: bool, pub sas: Sas,
    /// Offer the `files` capability (file exchange); the receiver still decides.
    pub files: bool,
    /// A session for file exchange only: no screen, the receiver does not go fullscreen.
    pub files_only: bool }

/// The receiver's panel from hello_ack; `ppi` sizes the virtual display's EDID (0 when the receiver did not say).
pub struct Display { pub w: u32, pub h: u32, pub hz: u32, pub ppi: u32 }

/// After hello/auth: channels not yet open, `start` not yet sent (the caller creates the virtual display first).
pub struct Authed {
    pub control: TcpStream,
    pub ctl_addr: SocketAddr,
    pub session_id: [u8; 16],
    pub key: [u8; 32],
    pub stripes: usize,
    pub max_inflight: usize,
    pub display: Display,
    pub receiver_id: String,
    pub receiver_name: String,
    pub receiver_caps: Vec<String>,
}

pub struct Session {
    pub control: TcpStream,
    pub video: Vec<TcpStream>,
    pub audio: Option<TcpStream>,
    pub stripes: usize,
    pub max_inflight: usize,
    pub display: Display,
    pub receiver_id: String,
    pub receiver_name: String,
    pub receiver_caps: Vec<String>,
}

fn check_sas(sas: &Sas, mine: &str, receiver: &str) -> Res<bool> {
    Ok(match sas {
        Sas::Check(f) => f(mine, receiver),
        Sas::Fixed(s) => s.trim() == mine,
        Sas::Prompt => {
            eprint!("Pairing: type the 6 digits shown full-screen on the receiver: ");
            let mut l = String::new();
            std::io::stdin().read_line(&mut l)?;
            l.trim() == mine
        }
    })
}

pub fn handshake(t: &Target, hello: &Hello, store: &mut Store) -> Res<Authed> {
    let ctl_addr = resolve(&t.host, t.control_port, t.iface.as_deref())?;
    let mut c = connect(ctl_addr, false).map_err(|e| format!("cannot connect to {ctl_addr}: {e}"))?;
    c.set_read_timeout(Some(Duration::from_secs(120)))?; // pairing waits for a human
    let sender_id = store.sender_id();
    let mut caps = vec!["nv12".to_string(), "bgra".into(), "input".into()];
    if hello.files { caps.push("files".into()); }
    send(&mut c, &Control::Hello {
        proto: 1, sender_id: sender_id.clone(), name: hello.name.clone(), os: "windows".into(),
        caps, max_stripes: hello.max_stripes,
        files_only: hello.files_only,
    })?;
    let Control::HelloAck { proto, receiver_id, name, display, caps, stripes, max_inflight, paired, receiver_nonce } = expect(&mut c, "hello_ack")?
        else { return Err("expected hello_ack".into()) };
    if proto != 1 { return Err(format!("receiver speaks protocol {proto}").into()); }
    if stripes == 0 || stripes > hello.max_stripes { return Err(format!("receiver chose {stripes} stripes, we offered up to {}", hello.max_stripes).into()); }
    let receiver_nonce: [u8; 16] = b64_array(&receiver_nonce)?;
    let sid = uuid_bytes(&sender_id).ok_or("bad sender id")?;
    let rid = uuid_bytes(&receiver_id).ok_or("bad receiver id")?;

    let mut psk = store.psk(&receiver_id);
    if !paired || hello.pair || psk.is_none() {
        if paired && psk.is_none() && !hello.pair {
            eprintln!("The receiver knows this sender but the key is missing here: pairing again.");
        }
        let (sk, sn): ([u8; 32], [u8; 16]) = (random(), random());
        let spub = public_key(&sk);
        send(&mut c, &Control::PairBegin { sender_pub: b64_encode(&spub), sender_nonce: b64_encode(&sn) })?;
        let Control::PairOffer { receiver_pub, pair_nonce } = expect(&mut c, "pair_offer")? else { return Err("expected pair_offer".into()) };
        let (rpub, pn): ([u8; 32], [u8; 16]) = (b64_array(&receiver_pub)?, b64_array(&pair_nonce)?);
        let keys = PairKeys::derive(&x25519(&sk, &rpub), &PairInputs {
            sender_id: &sid, receiver_id: &rid, sender_pub: &spub, receiver_pub: &rpub, sender_nonce: &sn, pair_nonce: &pn });
        if !check_sas(&hello.sas, &keys.sas, &name)? {
            let _ = send(&mut c, &Control::PairCancel {});
            return Err("the typed code does not match: pairing cancelled".into());
        }
        send(&mut c, &Control::PairConfirm { mac: b64_encode(&keys.sender_confirm()) })?;
        let Control::PairDone { mac } = expect(&mut c, "pair_done")? else { return Err("expected pair_done".into()) };
        if !ct_eq(&b64_array::<32>(&mac)?, &keys.receiver_confirm()) { return Err("pair_done MAC mismatch".into()); }
        store.set_psk(&receiver_id, &name, &keys.psk)?;
        psk = Some(keys.psk);
        eprintln!("Paired with {name}.");
    }
    let psk = psk.ok_or("no pairing key for this receiver")?;

    let sn: [u8; 16] = random();
    send(&mut c, &Control::Auth { sender_nonce: b64_encode(&sn), mac: b64_encode(&auth_sender_mac(&psk, &receiver_nonce, &sn)) })?;
    let ok = match expect(&mut c, "auth_ok") {
        Err(e) if e.to_string().contains("auth") => return Err(format!("{e} (the receiver may have forgotten this sender: run with --pair)").into()),
        r => r?,
    };
    let Control::AuthOk { session_id, mac } = ok else { return Err("expected auth_ok".into()) };
    if !ct_eq(&b64_array::<32>(&mac)?, &auth_receiver_mac(&psk, &receiver_nonce, &sn)) { return Err("auth_ok MAC mismatch".into()); }
    let session_id = uuid_bytes(&session_id).ok_or("bad session id")?;
    let key = session_key(&psk, &receiver_nonce, &sn);
    c.set_read_timeout(None)?;
    Ok(Authed { control: c, ctl_addr, session_id, key, stripes: stripes as usize, max_inflight: max_inflight.max(1) as usize,
        display: Display { w: display.w, h: display.h, hz: display.hz, ppi: display.ppi }, receiver_id, receiver_name: name, receiver_caps: caps })
}

/// What a feature needs to open the receiver's capture channels (microphone and camera, PROTOCOL.md §5.6) in one
/// session. The session key never appears in logs.
#[derive(Clone)]
pub struct CaptureLink { addr: SocketAddr, session_id: [u8; 16], key: [u8; 32], pub mic: bool, pub camera: bool }

impl std::fmt::Debug for CaptureLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "CaptureLink({}, mic {}, camera {})", self.addr, self.mic, self.camera) }
}

impl CaptureLink {
    /// A link to an address that speaks the capture channels (tests and tools; sessions use [`CaptureLink::of`]).
    pub fn new(addr: SocketAddr, session_id: [u8; 16], key: [u8; 32], mic: bool, camera: bool) -> Self { Self { addr, session_id, key, mic, camera } }

    /// `Some` when the receiver lists `mic` or `camera` in its capabilities.
    pub fn of(a: &Authed, t: &Target) -> Option<CaptureLink> {
        let has = |c: &str| a.receiver_caps.iter().any(|x| x == c);
        (has("mic") || has("camera")).then(|| CaptureLink { addr: with_port(a.ctl_addr, t.audio_port), session_id: a.session_id, key: a.key, mic: has("mic"), camera: has("camera") })
    }

    /// Opens the capture channel of `kind` (`Mic` or `Camera`): a connection to the audio port that starts with the channel hello. The receiver writes, the sender reads.
    pub fn open(&self, kind: ChannelKind) -> io::Result<TcpStream> {
        let token = match kind { ChannelKind::Mic => mic_token(&self.key), ChannelKind::Camera => camera_token(&self.key),
            _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a capture channel")) };
        let mut s = connect(self.addr, false)?;
        s.write_all(&ChannelHello { channel: kind, stripe_index: 0, stripe_count: 1, session_id: self.session_id, token }.encode())?;
        Ok(s)
    }
}

/// Opens the channels (§3) and sends `start` (canvas = the receiver's display, v1).
pub fn start(a: Authed, t: &Target, audio: bool) -> Res<Session> {
    let Authed { mut control, ctl_addr, session_id, key, stripes, max_inflight, display, receiver_id, receiver_name, receiver_caps } = a;
    let mut video = Vec::new();
    for i in 0..stripes as u8 {
        let mut s = connect(with_port(ctl_addr, t.video_port), true)?;
        s.write_all(&ChannelHello { channel: ChannelKind::Video, stripe_index: i, stripe_count: stripes as u8, session_id, token: video_token(&key, i) }.encode())?;
        video.push(s);
    }
    let audio = if audio {
        let mut s = connect(with_port(ctl_addr, t.audio_port), false)?;
        s.write_all(&ChannelHello { channel: ChannelKind::Audio, stripe_index: 0, stripe_count: 1, session_id, token: audio_token(&key) }.encode())?;
        Some(s)
    } else { None };
    send(&mut control, &Control::Start { w: display.w, h: display.h, hz: display.hz })?;
    loop { if let Control::Started {} = expect(&mut control, "started")? { break; } }
    Ok(Session { control, video, audio, stripes, max_inflight, display, receiver_id, receiver_name, receiver_caps })
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn capture_channel_hello_carries_the_camera_token() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let (key, session_id) = ([7u8; 32], [9u8; 16]);
        let link = CaptureLink { addr: l.local_addr().unwrap(), session_id, key, mic: true, camera: true };
        let t = std::thread::spawn(move || { let (mut s, _) = l.accept().unwrap(); let mut b = [0u8; panelin5k_protocol::channel::CHANNEL_HELLO_LEN]; s.read_exact(&mut b).unwrap(); b });
        let _s = link.open(ChannelKind::Camera).unwrap();
        let h = ChannelHello::decode(&t.join().unwrap()).unwrap();
        assert_eq!((h.channel, h.stripe_index, h.stripe_count, h.session_id, h.token), (ChannelKind::Camera, 0, 1, session_id, camera_token(&key)));
        assert!(link.open(ChannelKind::Video).is_err());
    }
}
