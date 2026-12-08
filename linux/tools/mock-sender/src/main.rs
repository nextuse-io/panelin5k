// SPDX-License-Identifier: GPL-3.0-only
use mock_sender::{sender::pct, Config, Mode};

const USAGE: &str = "usage: mock-sender --addr <host[%iface]> [options]
  --addr A            receiver address, e.g. fe80::1%thunderbolt0 or 10.0.0.2 (required)
  --iface IF          interface to scope/bind (when --addr has no %iface)
  --mode full|rects   full: every frame a full NV12 canvas (default); rects: grey canvas + moving BGRA box deltas
  --fps N             target frame rate (default 60)
  --secs N            run time (default 10)
  --stripes N         max video stripes offered (default 4)
  --parts N           parts per full frame (default: stripes, min 2)
  --pair              (re)pair; prints the code and asks you to type the iMac's digits
  --sas DIGITS        supply the typed digits non-interactively (`any` skips the comparison: tests only)
  --no-audio          do not open the audio channel
  --tone HZ           audio: a sine tone (default: silence); --tone-gain G (default 0.1, capped at 0.2)
  --set-brightness V  send a ramp of set_brightness (100/s for 0.2 s, V/2 to V) 0.5 s after start
  --set-volume V[:mute]  the same for set_volume (0 to V; mute on the last step)
  --capture mic|camera  ask the receiver for its mic or camera (it must be switched on there) and report what arrives
  --files             offer the `files` capability and run a drop folder (default ~/Desktop/Panelin5K Drop)
  --files-only        file-exchange-only session: no video, no display takeover (implies --files)
  --files-root DIR    the drop folder
  --files-port P      this side's files listener port (default 47803; change it to keep both ends on one machine)
  --pace-lead MS      pace to the receiver's vblank messages: start each frame MS ms before its target vblank
  --control-port P  --video-port P  --audio-port P
  --state-dir DIR     where identity and keys are stored (default ~/.config/panelin5k)
  --quiet";

fn main() {
    let mut cfg = Config::default();
    let mut a = std::env::args().skip(1);
    macro_rules! val { ($f:expr) => { a.next().unwrap_or_else(|| { eprintln!("{} needs a value\n{USAGE}", $f); std::process::exit(2) }) } }
    while let Some(f) = a.next() {
        match f.as_str() {
            "--addr" => cfg.host = val!(f),
            "--iface" => cfg.iface = Some(val!(f)),
            "--mode" => cfg.mode = match val!(f).as_str() { "full" => Mode::Full, "rects" => Mode::Rects, o => { eprintln!("unknown mode {o}"); std::process::exit(2) } },
            "--fps" => cfg.fps = val!(f).parse().expect("fps"),
            "--secs" => cfg.secs = val!(f).parse().expect("secs"),
            "--stripes" => cfg.max_stripes = val!(f).parse().expect("stripes"),
            "--parts" => cfg.parts = Some(val!(f).parse().expect("parts")),
            "--pair" => cfg.pair = true,
            "--sas" => cfg.sas = Some(val!(f)),
            "--no-audio" => cfg.audio = false,
            "--tone" => cfg.tone_hz = Some(val!(f).parse().expect("tone Hz")),
            "--tone-gain" => cfg.tone_gain = val!(f).parse().expect("tone gain"),
            "--set-brightness" => cfg.set_brightness = Some(val!(f).parse().expect("brightness 0..1")),
            "--set-volume" => { let v = val!(f); let (x, m) = v.split_once(':').map_or((v.as_str(), false), |(a, b)| (a, b == "mute")); cfg.set_volume = Some((x.parse().expect("volume 0..1"), m)); }
            "--capture" => cfg.capture = Some(val!(f)),
            "--files" => cfg.files = true,
            "--files-only" => { cfg.files = true; cfg.files_only = true; }
            "--files-root" => cfg.files_root = val!(f).into(),
            "--files-port" => cfg.files_port = val!(f).parse().expect("port"),
            "--pace-lead" => cfg.pace_lead_ms = Some(val!(f).parse().expect("pace lead ms")),
            "--control-port" => cfg.control_port = val!(f).parse().expect("port"),
            "--video-port" => cfg.video_port = val!(f).parse().expect("port"),
            "--audio-port" => cfg.audio_port = val!(f).parse().expect("port"),
            "--state-dir" => cfg.state_dir = val!(f).into(),
            "--quiet" => cfg.quiet = true,
            "-h" | "--help" => { println!("{USAGE}"); return; }
            o => { eprintln!("unknown option {o}\n{USAGE}"); std::process::exit(2) }
        }
    }
    if cfg.host.is_empty() { eprintln!("{USAGE}"); std::process::exit(2); }
    match mock_sender::run(&cfg) {
        Ok(mut r) => {
            let (mut e, mut ap) = (r.e2e_ms.clone(), r.apply_ms.clone());
            println!("--- summary: {:.1}s, sent {} applied {} presented {}, {:.2} Gbit/s average, flow stalls {}, full requests {}",
                r.secs, r.sent, r.applied, r.presented, r.bytes as f64 * 8.0 / r.secs / 1e9, r.flow_stalls, r.full_requests);
            println!("    end-to-end ms p50 {:.2} p95 {:.2} p99 {:.2} | apply ms p50 {:.2} p95 {:.2} | rtt {:.3} ms | clock offset {:?} ns",
                pct(&mut e, 0.5), pct(&mut e, 0.95), pct(&mut e, 0.99), pct(&mut ap, 0.5), pct(&mut ap, 0.95),
                r.min_rtt_ns.unwrap_or(0) as f64 / 1e6, r.clock_offset_ns);
            r.e2e_ms.clear();
        }
        Err(e) => { eprintln!("mock-sender: {e}"); std::process::exit(1); }
    }
}
