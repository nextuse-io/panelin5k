// SPDX-License-Identifier: GPL-3.0-only
//! The Windows side of the audio path: WASAPI loopback of the default render endpoint and its master volume.
//! COM is initialised (multithreaded) on each thread that touches these objects, by [`ComGuard`].
use super::pcm::{InFormat, Sample};
use super::{Backend, Capture, Level, VolumeDevice};
use crate::link::now_ns;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::implement;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl};
use windows::Win32::Media::Audio::*;

const ENDPOINT_HARDWARE_SUPPORT_VOLUME: u32 = 0x1;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub struct Wasapi;

/// COM for the current thread, for as long as it lives.
pub struct ComGuard(bool);

impl ComGuard {
    pub fn new() -> Self {
        // S_OK and S_FALSE (already initialised) both have to be balanced; a different apartment model (an error) is left alone.
        let r = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(r.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) { if self.0 { unsafe { CoUninitialize() } } }
}

thread_local! { static COM: ComGuard = ComGuard::new(); }

fn e(what: &str, err: windows::core::Error) -> String { format!("{what}: {err}") }

fn default_device() -> Result<IMMDevice, String> {
    COM.with(|_| ());
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|x| e("device enumerator", x))?;
        en.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|x| e("no default output device", x))
    }
}

fn device_id(d: &IMMDevice) -> String {
    unsafe {
        match d.GetId() {
            Ok(p) => { let s = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as *const _)); s }
            Err(_) => String::new(),
        }
    }
}

impl Backend for Wasapi {
    fn open_capture(&self) -> Result<Box<dyn Capture>, String> { Ok(Box::new(Loopback::open()?)) }
    fn open_volume(&self) -> Result<Box<dyn VolumeDevice>, String> { Ok(Box::new(EndpointVolume::open()?)) }
    fn default_id(&self) -> Option<String> { default_device().ok().map(|d| device_id(&d)) }
}

/// The mix format of the endpoint as the converter wants it.
fn parse_format(p: *const WAVEFORMATEX) -> Result<InFormat, String> {
    unsafe {
        let f = std::ptr::read_unaligned(p);
        let (tag, ch, rate, bits) = (f.wFormatTag, f.nChannels as usize, f.nSamplesPerSec, f.wBitsPerSample);
        let (mut float, mut mask) = (tag == 3, 0u32);
        if tag == 0xFFFE {
            let x = std::ptr::read_unaligned(p as *const WAVEFORMATEXTENSIBLE);
            let (sub, m) = (x.SubFormat, x.dwChannelMask); // copies: the struct is packed
            float = sub.data1 == 3;
            if sub.data1 != 1 && sub.data1 != 3 { return Err(format!("unsupported sample format {:08x}", sub.data1)); }
            mask = m;
        } else if tag != 1 && tag != 3 {
            return Err(format!("unsupported format tag {tag}"));
        }
        let sample = match (float, bits) {
            (true, 32) => Sample::F32,
            (false, 16) => Sample::I16,
            (false, 24) => Sample::I24,
            (false, 32) => Sample::I32,
            _ => return Err(format!("unsupported sample size {bits} bits (float: {float})")),
        };
        if ch == 0 || rate == 0 { return Err("the endpoint reports no channels".into()); }
        Ok(InFormat { rate, channels: ch, sample, mask })
    }
}

fn qpc_100ns() -> u64 {
    unsafe {
        let (mut f, mut c) = (0i64, 0i64);
        let _ = QueryPerformanceFrequency(&mut f);
        let _ = QueryPerformanceCounter(&mut c);
        if f <= 0 { return 0; }
        (c as u128 * 10_000_000 / f as u128) as u64
    }
}

pub struct Loopback { client: IAudioClient, cap: IAudioCaptureClient, fmt: InFormat, id: String }

impl Loopback {
    pub fn open() -> Result<Self, String> {
        let dev = default_device()?;
        let id = device_id(&dev);
        unsafe {
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).map_err(|x| e("activating the output device", x))?;
            let mf = client.GetMixFormat().map_err(|x| e("mix format", x))?;
            let fmt = parse_format(mf);
            // Shared mode, loopback: what the Windows mixer plays on this device. 200 ms buffer, polled every few ms.
            let init = fmt.as_ref().ok().map(|_| client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, mf, None));
            CoTaskMemFree(Some(mf as *const _));
            let fmt = fmt?;
            init.unwrap().map_err(|x| e("starting loopback capture", x))?;
            let cap: IAudioCaptureClient = client.GetService().map_err(|x| e("capture service", x))?;
            client.Start().map_err(|x| e("start", x))?;
            Ok(Self { client, cap, fmt, id })
        }
    }
}

impl Drop for Loopback {
    fn drop(&mut self) { unsafe { let _ = self.client.Stop(); } }
}

// COM objects of a multithreaded apartment are usable from any thread of it.
unsafe impl Send for Loopback {}

impl Capture for Loopback {
    fn format(&self) -> InFormat { self.fmt }
    fn id(&self) -> String { self.id.clone() }

    fn read(&mut self, f: &mut dyn FnMut(&[u8], bool, u64)) -> Result<(), String> {
        unsafe {
            loop {
                let n = self.cap.GetNextPacketSize().map_err(|x| e("packet size", x))?;
                if n == 0 { return Ok(()); }
                let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut::<u8>(), 0u32, 0u32, 0u64);
                self.cap.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc)).map_err(|x| e("reading audio", x))?;
                if frames > 0 {
                    // The first frame was captured `age` ago (the device clock is QPC in 100 ns units).
                    let age_ns = qpc_100ns().saturating_sub(qpc).saturating_mul(100);
                    let ts = if qpc != 0 && age_ns < 500_000_000 { now_ns().saturating_sub(age_ns) } else { now_ns() };
                    let bytes = std::slice::from_raw_parts(data, frames as usize * self.fmt.frame_bytes());
                    f(bytes, flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0, ts);
                }
                self.cap.ReleaseBuffer(frames).map_err(|x| e("releasing audio", x))?;
            }
        }
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct Changed(Arc<AtomicBool>);

impl IAudioEndpointVolumeCallback_Impl for Changed_Impl {
    fn OnNotify(&self, _data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        self.0.store(true, Ordering::SeqCst);
        Ok(())
    }
}

pub struct EndpointVolume { vol: IAudioEndpointVolume, cb: IAudioEndpointVolumeCallback, changed: Arc<AtomicBool>, id: String }

unsafe impl Send for EndpointVolume {}

impl EndpointVolume {
    pub fn open() -> Result<Self, String> {
        let dev = default_device()?;
        let id = device_id(&dev);
        unsafe {
            let vol: IAudioEndpointVolume = dev.Activate(CLSCTX_ALL, None).map_err(|x| e("endpoint volume", x))?;
            let changed = Arc::new(AtomicBool::new(false));
            let cb: IAudioEndpointVolumeCallback = Changed(changed.clone()).into();
            vol.RegisterControlChangeNotify(&cb).map_err(|x| e("volume notifications", x))?;
            Ok(Self { vol, cb, changed, id })
        }
    }
}

impl Drop for EndpointVolume {
    fn drop(&mut self) { unsafe { let _ = self.vol.UnregisterControlChangeNotify(&self.cb); } }
}

impl VolumeDevice for EndpointVolume {
    fn id(&self) -> String { self.id.clone() }
    fn get(&self) -> Option<Level> {
        unsafe {
            let v = self.vol.GetMasterVolumeLevelScalar().ok()?;
            let m = self.vol.GetMute().ok()?.as_bool();
            Some(Level::new(v, m))
        }
    }
    fn gain_db(&self) -> Option<f32> {
        unsafe {
            // bit 0: the device does the volume itself, so the loopback is not attenuated and must not be boosted
            if self.vol.QueryHardwareSupport().is_ok_and(|m| m & ENDPOINT_HARDWARE_SUPPORT_VOLUME != 0) { return None; }
            self.vol.GetMasterVolumeLevel().ok()
        }
    }
    fn set(&self, l: Level) {
        unsafe {
            let _ = self.vol.SetMasterVolumeLevelScalar(l.value, std::ptr::null());
            let _ = self.vol.SetMute(l.muted, std::ptr::null());
        }
    }
    fn take_changed(&self) -> bool { self.changed.swap(false, Ordering::SeqCst) }
}
