// SPDX-License-Identifier: GPL-3.0-only
//! Where does a full 5K frame's time go between the GPU and the CPU buffer? Times each step of the capture
//! thread's work on synthetic 5120x2880 textures, on the adapter that owns the primary screen.
//! `cargo run --release --example copybench`. Needs no virtual display and no elevation.
use panelin5k_windows::capture;
use panelin5k_windows::gpudiff::GpuDiff;
use std::time::Instant;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;

const W: usize = 5120;
const H: usize = 2880;
const N: usize = 40;

fn texture(dev: &ID3D11Device, usage: D3D11_USAGE, cpu: u32) -> ID3D11Texture2D {
    let d = D3D11_TEXTURE2D_DESC { Width: W as u32, Height: H as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: usage,
        BindFlags: if usage == D3D11_USAGE_DEFAULT { D3D11_BIND_SHADER_RESOURCE.0 as u32 } else { 0 }, CPUAccessFlags: cpu, MiscFlags: 0 };
    let mut t = None;
    unsafe { dev.CreateTexture2D(&d, None, Some(&mut t)).expect("texture") };
    t.unwrap()
}

/// The rows of a mapped texture into `dst`, split over `threads` threads.
fn copy_out(dst: &mut [u8], src: *const u8, pitch: usize, threads: usize) {
    let stride = W * 4;
    let rows = H.div_ceil(threads);
    let src = src as usize;
    std::thread::scope(|s| {
        for (i, band) in dst.chunks_mut(rows * stride).enumerate() {
            s.spawn(move || for (y, line) in band.chunks_mut(stride).enumerate() {
                unsafe { std::ptr::copy_nonoverlapping((src + (i * rows + y) * pitch) as *const u8, line.as_mut_ptr(), stride) };
            });
        }
    });
}

fn ms(t: Instant) -> f64 { t.elapsed().as_secs_f64() * 1e3 }

fn main() {
    let outs = capture::list_outputs().expect("outputs");
    let out = outs.iter().find(|o| o.primary()).unwrap_or(&outs[0]);
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1().unwrap() };
    let adapter: IDXGIAdapter = unsafe { factory.EnumAdapters1(out.adapter).unwrap() }.cast().unwrap();
    let (mut dev, mut ctx) = (None, None);
    unsafe { D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)).unwrap() };
    let (dev, ctx) = (dev.unwrap(), ctx.unwrap());
    println!("{W}x{H} on {}, mean of {N} frames", out.adapter_name);

    // Two different pictures, so every frame really changes.
    let src: Vec<ID3D11Texture2D> = (0..2u8).map(|k| {
        let t = texture(&dev, D3D11_USAGE_DEFAULT, 0);
        let px: Vec<u8> = (0..W * H * 4).map(|i| ((i / 7) as u8).wrapping_add(k * 91)).collect();
        unsafe { ctx.UpdateSubresource(&t, 0, None, px.as_ptr() as *const _, (W * 4) as u32, 0) };
        t
    }).collect();
    let staging = texture(&dev, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32);
    let mut dst = vec![0u8; W * H * 4];

    for threads in [1usize, 2, 4, 8] {
        let (mut wait, mut copy) = (0.0, 0.0);
        for n in 0..N {
            unsafe { ctx.CopyResource(&staging, &src[n % 2]) };
            let t = Instant::now();
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe { ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap() };
            wait += ms(t);
            let t = Instant::now();
            copy_out(&mut dst, m.pData as *const u8, m.RowPitch as usize, threads);
            copy += ms(t);
            unsafe { ctx.Unmap(&staging, 0) };
        }
        println!("{threads} thread(s): GPU copy + map {:5.2} ms | memory copy {:5.2} ms", wait / N as f64, copy / N as f64);
    }

    let mut g = GpuDiff::new(&dev, &ctx, W, H).expect("gpu diff");
    let all = vec![1u32; g.tx * g.ty];
    let mut diff = 0.0;
    for n in 0..N {
        unsafe { ctx.CopyResource(&g.cur, &src[n % 2]) };
        let t = Instant::now();
        g.changed_tiles(&all).unwrap();
        diff += ms(t);
        g.commit_all();
    }
    println!("GPU tile diff, whole frame changed: {:5.2} ms (includes the copy into the diff texture)", diff / N as f64);
}
