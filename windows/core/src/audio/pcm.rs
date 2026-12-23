// SPDX-License-Identifier: GPL-3.0-only
//! The pure part of the audio path (no OS calls, unit-tested): a captured block in the endpoint's mix format
//! (any rate, any channel count, float or integer) becomes the wire format of PROTOCOL.md §7: 48 kHz, stereo,
//! s16le, 240-frame (5 ms) packets, each stamped with the capture time of its first sample.
use panelin5k_protocol::audio::{AudioHeader, AUDIO_HEADER_LEN};

pub const RATE: u32 = 48_000;
pub const FRAMES: usize = 240;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample { F32, I16, I24, I32 }

impl Sample {
    pub fn bytes(self) -> usize { match self { Sample::F32 | Sample::I32 => 4, Sample::I16 => 2, Sample::I24 => 3 } }
}

/// What the endpoint's mix format looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InFormat {
    pub rate: u32,
    pub channels: usize,
    pub sample: Sample,
    /// `dwChannelMask` of the extensible format (0 = unknown: the first two channels are left and right).
    pub mask: u32,
}

impl InFormat {
    pub fn frame_bytes(&self) -> usize { self.channels * self.sample.bytes() }
}

const FL: u32 = 0x1;
const FR: u32 = 0x2;
const FC: u32 = 0x4;
const BL: u32 = 0x10;
const BR: u32 = 0x20;
const BC: u32 = 0x100;
const SL: u32 = 0x200;
const SR: u32 = 0x400;

/// Stereo coefficients (left, right) for each input channel: ITU-style downmix (centre and back/side at -3 dB,
/// no LFE), scaled down when the sum could clip. Mono goes to both sides; stereo is the identity.
pub fn downmix_table(channels: usize, mask: u32) -> Vec<(f32, f32)> {
    const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match channels {
        0 => vec![],
        1 => vec![(1.0, 1.0)],
        2 => vec![(1.0, 0.0), (0.0, 1.0)],
        n => {
            let mut t = vec![(0.0, 0.0); n];
            // The channels are stored in ascending bit order of the mask.
            let bits: Vec<u32> = (0..32).map(|b| 1u32 << b).filter(|b| mask & b != 0).collect();
            if bits.len() != n {
                // No usable mask: the first two are left and right, the rest is dropped.
                t[0] = (1.0, 0.0);
                t[1] = (0.0, 1.0);
                return t;
            }
            for (i, b) in bits.iter().enumerate() {
                t[i] = match *b {
                    FL => (1.0, 0.0),
                    FR => (0.0, 1.0),
                    FC => (K, K),
                    BL | SL => (K, 0.0),
                    BR | SR => (0.0, K),
                    BC => (K * K, K * K),
                    _ => (0.0, 0.0),
                };
            }
            let (sl, sr) = t.iter().fold((0.0f32, 0.0f32), |a, c| (a.0 + c.0, a.1 + c.1));
            let m = sl.max(sr).max(1.0);
            if m > 1.0 { for c in &mut t { c.0 /= m; c.1 /= m; } }
            t
        }
    }
}

/// Interleaved bytes of the mix format to stereo f32 frames.
pub struct ToStereo { fmt: InFormat, table: Vec<(f32, f32)> }

impl ToStereo {
    pub fn new(fmt: InFormat) -> Self { Self { fmt, table: downmix_table(fmt.channels, fmt.mask) } }

    fn sample(&self, b: &[u8]) -> f32 {
        match self.fmt.sample {
            Sample::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            Sample::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            Sample::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
            Sample::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
        }
    }

    /// Appends the frames of `bytes` (whole frames only; a partial one at the end is ignored).
    pub fn convert(&self, bytes: &[u8], out: &mut Vec<[f32; 2]>) {
        let (fb, sb) = (self.fmt.frame_bytes(), self.fmt.sample.bytes());
        if fb == 0 { return; }
        for frame in bytes.chunks_exact(fb) {
            let (mut l, mut r) = (0.0f32, 0.0f32);
            for (c, (kl, kr)) in self.table.iter().enumerate() {
                if *kl == 0.0 && *kr == 0.0 { continue; }
                let s = self.sample(&frame[c * sb..c * sb + sb]);
                l += s * kl;
                r += s * kr;
            }
            out.push([l, r]);
        }
    }
}

const TAPS: usize = 32;
const PHASES: usize = 512;

/// Streaming windowed-sinc resampler for stereo, any ratio. Band-limited to 95 % of the lower Nyquist frequency,
/// Blackman window, 32 taps, 512 phases with linear interpolation between them. Same rate: a plain copy.
pub struct Resampler {
    from: u32,
    to: u32,
    step: f64,
    /// Position of the next output sample in `buf` (in input frames).
    pos: f64,
    buf: Vec<[f32; 2]>,
    table: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let step = from as f64 / to as f64;
        let mut table = Vec::new();
        if from != to {
            let cutoff = (1.0f64 / step).min(1.0) * 0.95;
            let half = (TAPS / 2) as f64;
            let pi = std::f64::consts::PI;
            table.reserve((PHASES + 2) * TAPS);
            for p in 0..=PHASES {
                let frac = p as f64 / PHASES as f64;
                let row: Vec<f64> = (0..TAPS).map(|k| {
                    // The output position minus the position of tap k.
                    let d = frac - (k as f64 - (TAPS / 2 - 1) as f64);
                    let x = d * cutoff;
                    let sinc = if x.abs() < 1e-12 { 1.0 } else { (pi * x).sin() / (pi * x) };
                    let w = (d / half).clamp(-1.0, 1.0);
                    let win = 0.42 + 0.5 * (pi * w).cos() + 0.08 * (2.0 * pi * w).cos();
                    sinc * win
                }).collect();
                let sum: f64 = row.iter().sum();
                table.extend(row.iter().map(|v| (v / sum) as f32));
            }
            // One more row so the interpolation at the last phase has a neighbour.
            let last = table[PHASES * TAPS..(PHASES + 1) * TAPS].to_vec();
            table.extend(last);
        }
        Self { from, to, step, pos: (TAPS / 2) as f64, buf: vec![[0.0; 2]; TAPS / 2], table }
    }

    pub fn rates(&self) -> (u32, u32) { (self.from, self.to) }

    /// Appends the resampled frames of `input` to `out`.
    pub fn process(&mut self, input: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        if self.from == self.to {
            out.extend_from_slice(input);
            return;
        }
        self.buf.extend_from_slice(input);
        let lead = TAPS / 2 - 1;
        // An output sample at floor(pos) = i0 needs the inputs i0-lead ..= i0+TAPS/2.
        while (self.pos.floor() as usize) + TAPS / 2 < self.buf.len() {
            let i0 = self.pos.floor() as usize;
            let ph = (self.pos - i0 as f64) * PHASES as f64;
            let p0 = ph.floor() as usize;
            let w1 = (ph - p0 as f64) as f32;
            let (r0, r1) = (&self.table[p0 * TAPS..(p0 + 1) * TAPS], &self.table[(p0 + 1) * TAPS..(p0 + 2) * TAPS]);
            let (mut l, mut r) = (0.0f32, 0.0f32);
            for k in 0..TAPS {
                let w = r0[k] + (r1[k] - r0[k]) * w1;
                let s = self.buf[i0 + k - lead];
                l += s[0] * w;
                r += s[1] * w;
            }
            out.push([l, r]);
            self.pos += self.step;
        }
        // Forget what no later output needs.
        let keep_from = (self.pos.floor() as usize).saturating_sub(lead);
        if keep_from > 0 {
            self.buf.drain(..keep_from);
            self.pos -= keep_from as f64;
        }
    }
}

pub fn to_s16(v: f32) -> i16 { (v * 32767.0).round().clamp(-32768.0, 32767.0) as i16 }

/// Cuts s16 stereo into 240-frame packets: header (PROTOCOL.md §7) and payload as one buffer, ready to write.
pub struct Packetizer {
    seq: u32,
    pending: Vec<i16>,
    start_ns: u64,
}

impl Default for Packetizer { fn default() -> Self { Self::new() } }

impl Packetizer {
    pub fn new() -> Self { Self { seq: 0, pending: Vec::new(), start_ns: 0 } }

    /// Adds interleaved L,R samples; `ts_ns` is the capture time of the first of them. Every complete packet is
    /// handed to `emit` (header and payload in one buffer). A packet's timestamp is that of its first sample: the
    /// block's `ts_ns` when the block starts a packet, else the previous packet's start plus 5 ms.
    pub fn push(&mut self, samples: &[i16], ts_ns: u64, emit: &mut dyn FnMut(&[u8])) {
        if self.pending.is_empty() { self.start_ns = ts_ns; }
        self.pending.extend_from_slice(samples);
        let n = FRAMES * 2;
        let mut used = 0;
        let mut buf = Vec::with_capacity(AUDIO_HEADER_LEN + n * 2);
        while self.pending.len() - used >= n {
            buf.clear();
            let h = AudioHeader { format: 1, channels: 2, sample_rate: RATE, seq: self.seq, frames: FRAMES as u32, capture_ts_ns: self.start_ns, payload_len: (n * 2) as u32 };
            buf.extend_from_slice(&h.encode());
            for s in &self.pending[used..used + n] { buf.extend_from_slice(&s.to_le_bytes()); }
            emit(&buf);
            used += n;
            self.seq = self.seq.wrapping_add(1);
            self.start_ns += FRAMES as u64 * 1_000_000_000 / RATE as u64;
        }
        self.pending.drain(..used);
    }

    pub fn seq(&self) -> u32 { self.seq }

    /// Drops the samples of an unfinished packet (the sequence number goes on).
    pub fn reset_pending(&mut self) { self.pending.clear(); }
}

/// The chain for one endpoint format: bytes in, 48 kHz s16 stereo out.
pub struct Pipeline {
    to_stereo: ToStereo,
    resampler: Resampler,
    frames: Vec<[f32; 2]>,
    resampled: Vec<[f32; 2]>,
}

impl Pipeline {
    pub fn new(fmt: InFormat) -> Self {
        Self { to_stereo: ToStereo::new(fmt), resampler: Resampler::new(fmt.rate, RATE), frames: Vec::new(), resampled: Vec::new() }
    }

    /// Appends the converted `bytes` (the mix format) to `out` as interleaved s16, times `gain`.
    pub fn run(&mut self, bytes: &[u8], gain: f32, out: &mut Vec<i16>) {
        self.frames.clear();
        self.resampled.clear();
        self.to_stereo.convert(bytes, &mut self.frames);
        self.resampler.process(&self.frames, &mut self.resampled);
        out.extend(self.resampled.iter().flat_map(|f| [to_s16(f[0] * gain), to_s16(f[1] * gain)]));
    }
}

/// Gain that undoes a software volume control in a loopback capture, which Windows takes after it (measured on
/// Windows 11 with an HDMI monitor: a master volume of 0.5 gives 0.30 of the amplitude, 0.25 gives 0.09). `db` is the endpoint's own level
/// (`GetMasterVolumeLevel`), so the device's taper is exact. Limited to +30 dB so a nearly closed volume does not blow
/// noise up; the receiver then applies its own volume, which is the loudness the user chose.
pub fn compensation(db: f32) -> f32 {
    if !db.is_finite() { return if db < 0.0 { 31.6 } else { 1.0 }; }
    10f32.powf((-db).clamp(0.0, 30.0) / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, n: usize, amp: f32) -> Vec<[f32; 2]> {
        (0..n).map(|i| { let v = (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin() as f32 * amp; [v, v] }).collect()
    }
    fn rms(v: &[[f32; 2]]) -> f64 { (v.iter().map(|f| (f[0] as f64).powi(2)).sum::<f64>() / v.len() as f64).sqrt() }

    #[test]
    fn same_rate_is_a_copy() {
        let mut r = Resampler::new(48000, 48000);
        let input = sine(48000, 440.0, 1000, 0.5);
        let mut out = Vec::new();
        r.process(&input, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn resampling_keeps_level_and_count() {
        for (from, to) in [(44100u32, 48000u32), (96000, 48000), (192000, 48000), (32000, 48000), (48000, 44100)] {
            let mut r = Resampler::new(from, to);
            let input = sine(from, 1000.0, from as usize, 0.5); // one second
            let mut out = Vec::new();
            for ch in input.chunks(from as usize / 100) { r.process(ch, &mut out); } // blocks of 10 ms, as the capture delivers them
            assert!((out.len() as i64 - to as i64).abs() <= 40, "{from}->{to}: {} frames out", out.len());
            let mid = &out[out.len() / 4..out.len() * 3 / 4];
            let level = rms(mid);
            assert!((level - 0.5 / 2f64.sqrt()).abs() < 0.005, "{from}->{to}: rms {level}");
        }
    }

    #[test]
    fn resampling_is_independent_of_block_size() {
        let input = sine(44100, 997.0, 44100, 0.4);
        let mut a = Resampler::new(44100, 48000);
        let mut out_a = Vec::new();
        a.process(&input, &mut out_a);
        let mut b = Resampler::new(44100, 48000);
        let mut out_b = Vec::new();
        for ch in input.chunks(333) { b.process(ch, &mut out_b); }
        let n = out_a.len().min(out_b.len());
        assert!(n > 40000);
        for i in 0..n { assert!((out_a[i][0] - out_b[i][0]).abs() < 1e-5, "sample {i}"); }
    }

    #[test]
    fn resampled_sine_is_clean() {
        // A 1 kHz sine at 44.1 kHz resampled to 48 kHz: fit amplitude and phase of 1 kHz by correlation; what is left
        // is distortion and noise, which must be far below the signal (-60 dB).
        let mut r = Resampler::new(44100, 48000);
        let mut out = Vec::new();
        r.process(&sine(44100, 1000.0, 44100, 0.5), &mut out);
        let seg = &out[2000..out.len() - 2000];
        let w = 2.0 * std::f64::consts::PI * 1000.0 / 48000.0;
        let (mut c, mut s) = (0.0f64, 0.0f64);
        for (i, f) in seg.iter().enumerate() { c += f[0] as f64 * (w * i as f64).cos(); s += f[0] as f64 * (w * i as f64).sin(); }
        let (c, s) = (2.0 * c / seg.len() as f64, 2.0 * s / seg.len() as f64);
        let err: f64 = seg.iter().enumerate().map(|(i, f)| (f[0] as f64 - c * (w * i as f64).cos() - s * (w * i as f64).sin()).powi(2)).sum::<f64>() / seg.len() as f64;
        let amp = (c * c + s * s).sqrt();
        assert!((amp - 0.5).abs() < 0.005, "amplitude {amp}");
        assert!(err.sqrt() < 0.5 * 1e-3, "residual rms {} is above -60 dB", err.sqrt());
    }

    #[test]
    fn dc_passes_unchanged() {
        let mut r = Resampler::new(44100, 48000);
        let mut out = Vec::new();
        r.process(&vec![[0.25f32, -0.5]; 10000], &mut out);
        for f in &out[100..] { assert!((f[0] - 0.25).abs() < 1e-3 && (f[1] + 0.5).abs() < 1e-3); }
    }

    #[test]
    fn sample_formats_decode() {
        let mut o = Vec::new();
        let fmt = |s| ToStereo::new(InFormat { rate: 48000, channels: 2, sample: s, mask: 3 });
        fmt(Sample::I16).convert(&[0x00, 0x40, 0x00, 0xc0], &mut o); // 0.5, -0.5
        assert_eq!(o, vec![[0.5, -0.5]]);
        o.clear();
        fmt(Sample::I24).convert(&[0, 0, 0x40, 0, 0, 0xc0], &mut o);
        assert_eq!(o, vec![[0.5, -0.5]]);
        o.clear();
        fmt(Sample::I32).convert(&[0, 0, 0, 0x40, 0, 0, 0, 0xc0], &mut o);
        assert_eq!(o, vec![[0.5, -0.5]]);
        o.clear();
        let b: Vec<u8> = [0.25f32, -1.0].iter().flat_map(|f| f.to_le_bytes()).collect();
        fmt(Sample::F32).convert(&b, &mut o);
        assert_eq!(o, vec![[0.25, -1.0]]);
        o.clear();
        fmt(Sample::F32).convert(&b[..7], &mut o); // a partial frame is ignored
        assert!(o.is_empty());
    }

    #[test]
    fn channel_layouts_downmix() {
        let f = |ch: usize, mask: u32| ToStereo::new(InFormat { rate: 48000, channels: ch, sample: Sample::F32, mask });
        let bytes = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        let mut o = Vec::new();
        f(1, 4).convert(&bytes(&[0.5]), &mut o);
        assert_eq!(o, vec![[0.5, 0.5]], "mono to both sides");
        o.clear();
        // 5.1: FL FR FC LFE BL BR; only the front-left and the LFE play.
        f(6, 0x3f).convert(&bytes(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]), &mut o);
        assert!(o[0][0] > 0.4 && o[0][1] == 0.0, "the LFE is dropped, the front-left stays: {:?}", o[0]);
        o.clear();
        // Centre only: equal on both sides.
        f(6, 0x3f).convert(&bytes(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0]), &mut o);
        assert!((o[0][0] - o[0][1]).abs() < 1e-6 && o[0][0] > 0.2);
        // 7.1 at full scale never clips.
        o.clear();
        f(8, 0x63f).convert(&bytes(&[1.0; 8]), &mut o);
        assert!(o[0][0] <= 1.0001 && o[0][1] <= 1.0001, "{:?}", o[0]);
        // No usable mask: the first two channels.
        o.clear();
        f(4, 0).convert(&bytes(&[0.1, 0.2, 0.9, 0.9]), &mut o);
        assert_eq!(o, vec![[0.1, 0.2]]);
    }

    #[test]
    fn s16_conversion_clips_and_rounds() {
        assert_eq!(to_s16(0.0), 0);
        assert_eq!(to_s16(1.0), 32767);
        assert_eq!(to_s16(-1.0), -32767);
        assert_eq!(to_s16(2.0), 32767);
        assert_eq!(to_s16(-2.0), -32768);
    }

    #[test]
    fn packets_are_240_frames_with_a_running_seq_and_timestamps() {
        let mut p = Packetizer::new();
        let mut got: Vec<Vec<u8>> = Vec::new();
        // 700 frames in odd blocks starting at t = 1 s: two packets, 220 frames stay.
        let block = |n: usize, base: i16| (0..n).flat_map(|i| [base + i as i16, -(base + i as i16)]).collect::<Vec<i16>>();
        p.push(&block(100, 0), 1_000_000_000, &mut |b| got.push(b.to_vec()));
        assert!(got.is_empty());
        p.push(&block(300, 100), 1_020_000_000, &mut |b| got.push(b.to_vec()));
        p.push(&block(300, 400), 1_040_000_000, &mut |b| got.push(b.to_vec()));
        assert_eq!(got.len(), 2);
        for (i, b) in got.iter().enumerate() {
            assert_eq!(b.len(), 32 + 960);
            let h = AudioHeader::decode(&b[..32]).unwrap();
            assert_eq!((h.format, h.channels, h.sample_rate, h.frames, h.payload_len), (1, 2, 48000, 240, 960));
            assert_eq!(h.seq, i as u32);
            assert_eq!(h.capture_ts_ns, 1_000_000_000 + i as u64 * 5_000_000, "the first sample of the packet");
        }
        let at = |p: &[u8], i: usize| i16::from_le_bytes([p[32 + 2 * i], p[33 + 2 * i]]);
        assert_eq!((at(&got[0], 0), at(&got[0], 1), at(&got[0], 2), at(&got[0], 3)), (0, 0, 1, -1));
        assert_eq!(at(&got[1], 0), 240);
        assert_eq!(p.seq(), 2);
    }

    #[test]
    fn seq_wraps() {
        let mut p = Packetizer { seq: u32::MAX, pending: Vec::new(), start_ns: 0 };
        let mut seqs = Vec::new();
        p.push(&vec![0i16; FRAMES * 2 * 2], 5, &mut |b| seqs.push(AudioHeader::decode(&b[..32]).unwrap().seq));
        assert_eq!(seqs, vec![u32::MAX, 0]);
    }

    #[test]
    fn pipeline_44k_float_to_packets() {
        let mut pl = Pipeline::new(InFormat { rate: 44100, channels: 2, sample: Sample::F32, mask: 3 });
        let mut pk = Packetizer::new();
        let mut packets = 0usize;
        let mut out = Vec::new();
        for ch in sine(44100, 440.0, 44100, 0.5).chunks(441) {
            let bytes: Vec<u8> = ch.iter().flat_map(|f| [f[0].to_le_bytes(), f[1].to_le_bytes()].concat()).collect();
            out.clear();
            pl.run(&bytes, 1.0, &mut out);
            pk.push(&out, 0, &mut |_| packets += 1);
        }
        assert!((packets as i64 - 200).abs() <= 2, "one second is 200 packets of 5 ms, got {packets}");
    }

    #[test]
    fn compensation_undoes_the_volume() {
        assert_eq!(compensation(0.0), 1.0);
        assert_eq!(compensation(3.0), 1.0, "never attenuates");
        assert!((compensation(-6.0206) - 2.0).abs() < 1e-3);
        assert!((compensation(-20.0) - 10.0).abs() < 1e-3);
        assert!((compensation(-80.0) - 31.62).abs() < 0.01, "limited to +30 dB");
        assert!((compensation(f32::NEG_INFINITY) - 31.6).abs() < 0.01);
    }
}
