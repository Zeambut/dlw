use crate::engine::d3d_shader::ColorGradePass;
use crate::model::{MonitorTarget, ScalingMode, WallpaperCustomization};
use crate::windows_desktop::{
    create_desktop_host_window, destroy_host_window, resize_desktop_host_window,
    resolve_target_rect,
};
use anyhow::{anyhow, Result};
use crossbeam_channel::{unbounded, Sender};
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::AnimationDecoder;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView,
    ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_WRITE_DISCARD,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DYNAMIC,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_DISPLAYCHANGE,
};

const MAX_ANIM_FRAMES: usize = 240;

struct DecodedFrame {
    bgra: Vec<u8>,
    delay: Duration,
}

struct DecodedImage {
    width: u32,
    height: u32,
    frames: Vec<DecodedFrame>,
}

fn rgba_to_bgra(mut rgba: Vec<u8>) -> Vec<u8> {
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    rgba
}

fn load_media_frames(path: &Path) -> Result<DecodedImage> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "gif" {
        let file = File::open(path)?;
        let decoder = GifDecoder::new(BufReader::new(file))?;
        let raw_frames = decoder.into_frames();
        let mut frames = Vec::new();
        let mut width = 0u32;
        let mut height = 0u32;

        for frame_res in raw_frames.take(MAX_ANIM_FRAMES) {
            let frame = frame_res?;
            let (num, den) = frame.delay().numer_denom_ms();
            let ms = if den == 0 {
                100
            } else {
                ((num as f64) / (den as f64)).round() as u64
            };
            let delay = Duration::from_millis(ms.max(20));
            let img = frame.into_buffer();
            width = img.width();
            height = img.height();
            frames.push(DecodedFrame {
                bgra: rgba_to_bgra(img.into_raw()),
                delay,
            });
        }
        if !frames.is_empty() && width > 0 && height > 0 {
            return Ok(DecodedImage {
                width,
                height,
                frames,
            });
        }
    }

    if ext == "webp" {
        let file = File::open(path)?;
        let decoder = WebPDecoder::new(BufReader::new(file))?;
        if decoder.has_animation() {
            let raw_frames = decoder.into_frames();
            let mut frames = Vec::new();
            let mut width = 0u32;
            let mut height = 0u32;

            for frame_res in raw_frames.take(MAX_ANIM_FRAMES) {
                let frame = frame_res?;
                let (num, den) = frame.delay().numer_denom_ms();
                let ms = if den == 0 {
                    60
                } else {
                    ((num as f64) / (den as f64)).round() as u64
                };
                let delay = Duration::from_millis(ms.max(20));
                let img = frame.into_buffer();
                width = img.width();
                height = img.height();
                frames.push(DecodedFrame {
                    bgra: rgba_to_bgra(img.into_raw()),
                    delay,
                });
            }
            if !frames.is_empty() && width > 0 && height > 0 {
                return Ok(DecodedImage {
                    width,
                    height,
                    frames,
                });
            }
        }
    }

    let dyn_img = image::open(path)?;
    let rgba = dyn_img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return Err(anyhow!("Image has zero dimensions"));
    }
    Ok(DecodedImage {
        width,
        height,
        frames: vec![DecodedFrame {
            bgra: rgba_to_bgra(rgba.into_raw()),
            delay: Duration::from_secs(1),
        }],
    })
}

fn compute_uv_transform(
    scaling: ScalingMode,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    ken_burns: bool,
    elapsed_secs: f32,
) -> ([f32; 2], [f32; 2]) {
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let dw = dst_w.max(1) as f32;
    let dh = dst_h.max(1) as f32;

    let src_aspect = sw / sh;
    let dst_aspect = dw / dh;

    let (mut sx, mut sy) = match scaling {
        ScalingMode::Stretch => (1.0, 1.0),
        ScalingMode::Fill => {
            if src_aspect > dst_aspect {
                (dst_aspect / src_aspect, 1.0)
            } else {
                (1.0, src_aspect / dst_aspect)
            }
        }
        ScalingMode::Fit => {
            if src_aspect > dst_aspect {
                (1.0, src_aspect / dst_aspect)
            } else {
                (dst_aspect / src_aspect, 1.0)
            }
        }
    };

    let mut ox = 0.0f32;
    let mut oy = 0.0f32;

    if ken_burns {
        // Gentle 24-second zoom & pan cycle (1.00x -> 1.12x zoom, smooth sinusoidal drift)
        let t = elapsed_secs * 0.26;
        let zoom_factor = 1.0 + 0.06 * (1.0 - t.cos()); // 1.00..1.12
        sx /= zoom_factor;
        sy /= zoom_factor;
        let max_pan = (1.0 - 1.0 / zoom_factor) * 0.45;
        ox = (t * 0.7).sin() * max_pan;
        oy = (t * 0.5).cos() * max_pan;
    }

    ([sx, sy], [ox, oy])
}

enum ImageCmd {
    SetPaused(bool),
    UpdateCustom(WallpaperCustomization),
    Stop,
}

pub struct ImageBackend {
    cmd_tx: Sender<ImageCmd>,
    worker: Option<JoinHandle<()>>,
}

impl ImageBackend {
    pub fn start(
        source: String,
        custom: WallpaperCustomization,
        target: MonitorTarget,
    ) -> Result<Self> {
        let path = Path::new(&source);
        if !path.is_file() {
            return Err(anyhow!("Image file not found: {source}"));
        }

        let (cmd_tx, cmd_rx) = unbounded::<ImageCmd>();
        let (init_tx, init_rx) = unbounded::<Result<()>>();

        let worker = std::thread::Builder::new()
            .name("dlw-image-engine".into())
            .spawn(move || {
                let media = match load_media_frames(Path::new(&source)) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = init_tx.send(Err(anyhow!("Failed to decode image: {e}")));
                        return;
                    }
                };

                let (hwnd, mut width, mut height) =
                    match create_desktop_host_window("DLW Image Host", target) {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };

                let init_d3d = || -> Result<(
                    ID3D11Device,
                    ID3D11DeviceContext,
                    IDXGISwapChain1,
                    ColorGradePass,
                    ID3D11Texture2D,
                    ID3D11ShaderResourceView,
                )> {
                    unsafe {
                        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
                        let mut device: Option<ID3D11Device> = None;
                        let mut ctx: Option<ID3D11DeviceContext> = None;
                        D3D11CreateDevice(
                            None,
                            D3D_DRIVER_TYPE_HARDWARE,
                            windows::Win32::Foundation::HMODULE::default(),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            Some(&feature_levels),
                            D3D11_SDK_VERSION,
                            Some(&mut device),
                            None,
                            Some(&mut ctx),
                        )?;
                        let device = device.ok_or_else(|| anyhow!("D3D11 device null"))?;
                        let ctx = ctx.ok_or_else(|| anyhow!("D3D11 ctx null"))?;
                        let grade = ColorGradePass::new(&device)?;

                        let dxgi_dev: IDXGIDevice = device.cast()?;
                        let adapter = dxgi_dev.GetAdapter()?;
                        let factory: IDXGIFactory2 = adapter.GetParent()?;

                        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                            Width: width.max(1) as u32,
                            Height: height.max(1) as u32,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            Stereo: false.into(),
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                            BufferCount: 2,
                            Scaling: DXGI_SCALING_STRETCH,
                            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                            Flags: 0,
                        };
                        let swapchain =
                            factory.CreateSwapChainForHwnd(&device, hwnd, &sc_desc, None, None)?;

                        let tex_desc = D3D11_TEXTURE2D_DESC {
                            Width: media.width,
                            Height: media.height,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_DYNAMIC,
                            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                            MiscFlags: 0,
                        };
                        let mut tex: Option<ID3D11Texture2D> = None;
                        device.CreateTexture2D(&tex_desc, None, Some(&mut tex))?;
                        let tex = tex.ok_or_else(|| anyhow!("CreateTexture2D image null"))?;
                        let mut srv: Option<ID3D11ShaderResourceView> = None;
                        device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
                        let srv = srv.ok_or_else(|| anyhow!("CreateShaderResourceView image null"))?;

                        Ok((device, ctx, swapchain, grade, tex, srv))
                    }
                };

                let (device, ctx, swapchain, grade, tex, srv) = match init_d3d() {
                    Ok(v) => v,
                    Err(e) => {
                        destroy_host_window(hwnd);
                        let _ = init_tx.send(Err(e));
                        return;
                    }
                };

                let _ = init_tx.send(Ok(()));

                let mut custom = custom;
                let mut paused = false;
                let mut frame_idx = 0usize;
                let mut uploaded_frame = usize::MAX;
                let mut next_frame_at = Instant::now();
                let mut anim_elapsed = 0.0f32;
                let mut last_tick = Instant::now();
                let mut force_redraw = true;
                let mut last_display_check = Instant::now();
                let is_animated = media.frames.len() > 1;

                'render: loop {
                    unsafe {
                        let mut msg = MSG::default();
                        while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                            if msg.message == WM_DISPLAYCHANGE {
                                let (_, _, nw, nh) = resize_desktop_host_window(hwnd, target);
                                if nw != width || nh != height {
                                    width = nw;
                                    height = nh;
                                    let _ = swapchain.ResizeBuffers(
                                        2,
                                        width.max(1) as u32,
                                        height.max(1) as u32,
                                        DXGI_FORMAT_B8G8R8A8_UNORM,
                                        DXGI_SWAP_CHAIN_FLAG(0),
                                    );
                                    force_redraw = true;
                                }
                            }
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    if last_display_check.elapsed() >= Duration::from_secs(2) {
                        last_display_check = Instant::now();
                        let (_, _, nw, nh) = resolve_target_rect(target);
                        if nw != width || nh != height {
                            let (_, _, rw, rh) = resize_desktop_host_window(hwnd, target);
                            width = rw;
                            height = rh;
                            unsafe {
                                let _ = swapchain.ResizeBuffers(
                                    2,
                                    width.max(1) as u32,
                                    height.max(1) as u32,
                                    DXGI_FORMAT_B8G8R8A8_UNORM,
                                    DXGI_SWAP_CHAIN_FLAG(0),
                                );
                            }
                            force_redraw = true;
                        }
                    }

                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            ImageCmd::SetPaused(p) => {
                                paused = p;
                                last_tick = Instant::now();
                            }
                            ImageCmd::UpdateCustom(c) => {
                                custom = c;
                                force_redraw = true;
                            }
                            ImageCmd::Stop => break 'render,
                        }
                    }

                    let now = Instant::now();
                    let dt = now.duration_since(last_tick).as_secs_f32().min(0.1);
                    last_tick = now;

                    if !paused {
                        let speed = custom.playback_speed.clamp(0.25, 4.0);
                        if custom.ken_burns {
                            anim_elapsed += dt * speed;
                            force_redraw = true;
                        }
                        if custom.parallax > 0.005 || custom.audio_reactive > 0.005 {
                            force_redraw = true;
                        }
                        if is_animated && now >= next_frame_at {
                            let delay = media.frames[frame_idx].delay;
                            let scaled_ms = ((delay.as_secs_f64() * 1000.0) / (speed as f64))
                                .clamp(16.0, 5000.0) as u64;
                            next_frame_at = now + Duration::from_millis(scaled_ms);
                            frame_idx = (frame_idx + 1) % media.frames.len();
                            force_redraw = true;
                        }
                    }

                    if uploaded_frame != frame_idx {
                        let frame = &media.frames[frame_idx];
                        let row_bytes = (media.width as usize) * 4;
                        unsafe {
                            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                            if ctx
                                .Map(&tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                                .is_ok()
                            {
                                let dst_pitch = mapped.RowPitch as usize;
                                let dst_base = mapped.pData as *mut u8;
                                for y in 0..(media.height as usize) {
                                    let src_row = &frame.bgra[y * row_bytes..(y + 1) * row_bytes];
                                    std::ptr::copy_nonoverlapping(
                                        src_row.as_ptr(),
                                        dst_base.add(y * dst_pitch),
                                        row_bytes,
                                    );
                                }
                                ctx.Unmap(&tex, 0);
                            }
                        }
                        uploaded_frame = frame_idx;
                        force_redraw = true;
                    }

                    if force_redraw {
                        let (uv_scale, uv_offset) = compute_uv_transform(
                            custom.scaling,
                            media.width,
                            media.height,
                            width.max(1) as u32,
                            height.max(1) as u32,
                            custom.ken_burns,
                            anim_elapsed,
                        );
                        unsafe {
                            if let Ok(bb) = swapchain.GetBuffer::<ID3D11Texture2D>(0) {
                                let _ = grade.render_srv_to_backbuffer_with_uv(
                                    &device,
                                    &ctx,
                                    &srv,
                                    &bb,
                                    width.max(1) as u32,
                                    height.max(1) as u32,
                                    &custom,
                                    uv_scale,
                                    uv_offset,
                                );
                                let _ = swapchain.Present(1, DXGI_PRESENT(0));
                            }
                        }
                        force_redraw = false;
                    }

                    let continuous = !paused
                        && (custom.ken_burns
                            || custom.parallax > 0.005
                            || custom.audio_reactive > 0.005);
                    if continuous {
                        std::thread::sleep(Duration::from_millis(16));
                    } else if is_animated && !paused {
                        std::thread::sleep(Duration::from_millis(10));
                    } else {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }

                drop(srv);
                drop(tex);
                drop(grade);
                drop(swapchain);
                drop(ctx);
                drop(device);
                destroy_host_window(hwnd);
            })
            .map_err(|e| anyhow!("Failed to spawn DLW image thread: {e}"))?;

        match init_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                worker: Some(worker),
            }),
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(e)
            }
            Err(_) => Err(anyhow!("Timed out initializing DLW Image engine")),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.cmd_tx.send(ImageCmd::SetPaused(paused));
    }

    pub fn update_customization(&self, custom: WallpaperCustomization) {
        let _ = self.cmd_tx.send(ImageCmd::UpdateCustom(custom));
    }

    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(ImageCmd::Stop);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ImageBackend {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Launches a fullscreen topmost screensaver preview using the given image/GIF/WebP
/// (or extracted video frame). Exits immediately on any keypress or mouse movement.
pub fn spawn_screensaver_preview(source: String, mut custom: WallpaperCustomization) -> Result<()> {
    let path = Path::new(&source);
    if !path.is_file() {
        return Err(anyhow!("Screensaver media not found: {source}"));
    }
    custom.ken_burns = true;

    std::thread::Builder::new()
        .name("dlw-screensaver".into())
        .spawn(move || {
            let Ok(media) = load_media_frames(Path::new(&source)) else {
                return;
            };
            let Ok((hwnd, width, height)) =
                crate::windows_desktop::create_screensaver_overlay("DLW Screensaver")
            else {
                return;
            };

            let init_d3d = || -> Result<(
                ID3D11Device,
                ID3D11DeviceContext,
                IDXGISwapChain1,
                ColorGradePass,
                ID3D11Texture2D,
                ID3D11ShaderResourceView,
            )> {
                unsafe {
                    let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
                    let mut device: Option<ID3D11Device> = None;
                    let mut ctx: Option<ID3D11DeviceContext> = None;
                    D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_HARDWARE,
                        windows::Win32::Foundation::HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&feature_levels),
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut ctx),
                    )?;
                    let device = device.ok_or_else(|| anyhow!("D3D11 device null"))?;
                    let ctx = ctx.ok_or_else(|| anyhow!("D3D11 ctx null"))?;
                    let grade = ColorGradePass::new(&device)?;

                    let dxgi_dev: IDXGIDevice = device.cast()?;
                    let adapter = dxgi_dev.GetAdapter()?;
                    let factory: IDXGIFactory2 = adapter.GetParent()?;

                    let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                        Width: width.max(1) as u32,
                        Height: height.max(1) as u32,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        Stereo: false.into(),
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        Scaling: DXGI_SCALING_STRETCH,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                        AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                        Flags: 0,
                    };
                    let swapchain =
                        factory.CreateSwapChainForHwnd(&device, hwnd, &sc_desc, None, None)?;

                    let tex_desc = D3D11_TEXTURE2D_DESC {
                        Width: media.width,
                        Height: media.height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_DYNAMIC,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut tex: Option<ID3D11Texture2D> = None;
                    device.CreateTexture2D(&tex_desc, None, Some(&mut tex))?;
                    let tex = tex.ok_or_else(|| anyhow!("CreateTexture2D null"))?;
                    let mut srv: Option<ID3D11ShaderResourceView> = None;
                    device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
                    let srv = srv.ok_or_else(|| anyhow!("CreateShaderResourceView null"))?;

                    Ok((device, ctx, swapchain, grade, tex, srv))
                }
            };

            let Ok((device, ctx, swapchain, grade, tex, srv)) = init_d3d() else {
                destroy_host_window(hwnd);
                return;
            };

            let start_pos = crate::windows_desktop::normalized_cursor_pos();
            let started_at = Instant::now();
            let mut frame_idx = 0usize;
            let mut uploaded = usize::MAX;
            let mut next_frame_at = Instant::now();
            let is_animated = media.frames.len() > 1;

            'ss: loop {
                unsafe {
                    use windows::Win32::UI::WindowsAndMessaging::{
                        WM_KEYDOWN, WM_LBUTTONDOWN, WM_RBUTTONDOWN,
                    };
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                        if matches!(msg.message, WM_KEYDOWN | WM_LBUTTONDOWN | WM_RBUTTONDOWN) {
                            break 'ss;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                // Grace period of 450ms after clicking the Preview button, then exit on mouse move or key
                if started_at.elapsed() > Duration::from_millis(450) {
                    let cur = crate::windows_desktop::normalized_cursor_pos();
                    if (cur.0 - start_pos.0).abs() > 0.015 || (cur.1 - start_pos.1).abs() > 0.015 {
                        break 'ss;
                    }
                }

                let now = Instant::now();
                if is_animated && now >= next_frame_at {
                    let delay = media.frames[frame_idx].delay;
                    next_frame_at = now + delay;
                    frame_idx = (frame_idx + 1) % media.frames.len();
                }

                if uploaded != frame_idx {
                    let frame = &media.frames[frame_idx];
                    let row_bytes = (media.width as usize) * 4;
                    unsafe {
                        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                        if ctx
                            .Map(&tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                            .is_ok()
                        {
                            let dst_pitch = mapped.RowPitch as usize;
                            let dst_base = mapped.pData as *mut u8;
                            for y in 0..(media.height as usize) {
                                let src_row = &frame.bgra[y * row_bytes..(y + 1) * row_bytes];
                                std::ptr::copy_nonoverlapping(
                                    src_row.as_ptr(),
                                    dst_base.add(y * dst_pitch),
                                    row_bytes,
                                );
                            }
                            ctx.Unmap(&tex, 0);
                        }
                    }
                    uploaded = frame_idx;
                }

                let (uv_scale, uv_offset) = compute_uv_transform(
                    custom.scaling,
                    media.width,
                    media.height,
                    width.max(1) as u32,
                    height.max(1) as u32,
                    true,
                    started_at.elapsed().as_secs_f32(),
                );
                unsafe {
                    if let Ok(bb) = swapchain.GetBuffer::<ID3D11Texture2D>(0) {
                        let _ = grade.render_srv_to_backbuffer_with_uv(
                            &device,
                            &ctx,
                            &srv,
                            &bb,
                            width.max(1) as u32,
                            height.max(1) as u32,
                            &custom,
                            uv_scale,
                            uv_offset,
                        );
                        let _ = swapchain.Present(1, DXGI_PRESENT(0));
                    }
                }

                std::thread::sleep(Duration::from_millis(16));
            }

            drop(srv);
            drop(tex);
            drop(grade);
            drop(swapchain);
            drop(ctx);
            drop(device);
            destroy_host_window(hwnd);
        })
        .map_err(|e| anyhow!("Failed to spawn screensaver preview: {e}"))?;

    Ok(())
}
