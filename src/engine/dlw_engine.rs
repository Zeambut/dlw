use crate::engine::d3d_shader::ColorGradePass;
use crate::model::{MonitorTarget, ScalingMode, WallpaperCustomization};
use crate::windows_desktop::{
    create_desktop_host_window, destroy_host_window, ensure_desktop_host_attached,
    is_battery_or_power_saver, is_host_monitor_covered, resize_desktop_host_window,
    resolve_target_rect, trim_process_memory,
};
use anyhow::{anyhow, Result};
use crossbeam_channel::{unbounded, Sender};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, BSTR};
use windows::Win32::Foundation::{RECT, S_OK};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIDevice1, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFAttributes, IMFDXGIDeviceManager, IMFMediaEngine,
    IMFMediaEngineClassFactory, IMFMediaEngineNotify, IMFMediaEngineNotify_Impl,
    MFCreateAttributes, MFCreateDXGIDeviceManager, MFShutdown, MFStartup, MFVideoNormalizedRect,
    MFARGB, MFSTARTUP_NOSOCKET, MF_MEDIA_ENGINE_CALLBACK, MF_MEDIA_ENGINE_DXGI_MANAGER,
    MF_MEDIA_ENGINE_EVENT_CANPLAY, MF_MEDIA_ENGINE_EVENT_ERROR,
    MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, MF_VERSION,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_DISPLAYCHANGE,
};

#[implement(IMFMediaEngineNotify)]
struct MediaEngineCallback {
    can_play: Arc<AtomicBool>,
    has_error: Arc<AtomicBool>,
}

impl IMFMediaEngineNotify_Impl for MediaEngineCallback_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 as u32
        {
            self.can_play.store(true, Ordering::Release);
        } else if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
            self.has_error.store(true, Ordering::Release);
        }
        Ok(())
    }
}

enum DlwEngineCmd {
    SetPaused(bool),
    SetMuted(bool),
    SetVolume(u8),
    UpdateCustom(WallpaperCustomization),
    Stop,
}

/// DLW Engine — Built-in zero-copy GPU video engine (Direct3D 11 + DXVA Media Foundation).
/// Decodes hardware video directly in VRAM and transfers frames straight to the DXGI SwapChain
/// with zero CPU pixel copies, zero FFmpeg, zero WebView2, and zero external executables.
pub struct DlwEngine {
    cmd_tx: Sender<DlwEngineCmd>,
    worker: Option<JoinHandle<()>>,
}

fn path_to_file_url(path: &str) -> String {
    let abs = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string());
    let cleaned = abs.trim_start_matches(r"\\?\").replace('\\', "/");
    let encoded = cleaned
        .replace('%', "%25")
        .replace(' ', "%20")
        .replace('#', "%23")
        .replace('?', "%3F");
    format!("file:///{encoded}")
}

fn compute_rects(
    scaling: ScalingMode,
    vid_w: u32,
    vid_h: u32,
    win_w: i32,
    win_h: i32,
) -> (MFVideoNormalizedRect, RECT) {
    let full_src = MFVideoNormalizedRect {
        left: 0.0,
        top: 0.0,
        right: 1.0,
        bottom: 1.0,
    };
    let full_dst = RECT {
        left: 0,
        top: 0,
        right: win_w.max(1),
        bottom: win_h.max(1),
    };

    if vid_w == 0 || vid_h == 0 || win_w <= 0 || win_h <= 0 {
        return (full_src, full_dst);
    }

    let vid_aspect = vid_w as f32 / vid_h as f32;
    let win_aspect = win_w as f32 / win_h as f32;

    match scaling {
        ScalingMode::Stretch => (full_src, full_dst),
        ScalingMode::Fill => {
            if win_aspect > vid_aspect {
                // Screen wider than video -> crop top/bottom of normalized source
                let visible_h = (vid_aspect / win_aspect).clamp(0.01, 1.0);
                let margin = (1.0 - visible_h) * 0.5;
                (
                    MFVideoNormalizedRect {
                        left: 0.0,
                        top: margin,
                        right: 1.0,
                        bottom: 1.0 - margin,
                    },
                    full_dst,
                )
            } else {
                // Screen taller than video -> crop left/right of normalized source
                let visible_w = (win_aspect / vid_aspect).clamp(0.01, 1.0);
                let margin = (1.0 - visible_w) * 0.5;
                (
                    MFVideoNormalizedRect {
                        left: margin,
                        top: 0.0,
                        right: 1.0 - margin,
                        bottom: 1.0,
                    },
                    full_dst,
                )
            }
        }
        ScalingMode::Fit => {
            if win_aspect > vid_aspect {
                let target_w = ((win_h as f32) * vid_aspect).round() as i32;
                let pad_x = (win_w - target_w) / 2;
                (
                    full_src,
                    RECT {
                        left: pad_x,
                        top: 0,
                        right: pad_x + target_w,
                        bottom: win_h,
                    },
                )
            } else {
                let target_h = ((win_w as f32) / vid_aspect).round() as i32;
                let pad_y = (win_h - target_h) / 2;
                (
                    full_src,
                    RECT {
                        left: 0,
                        top: pad_y,
                        right: win_w,
                        bottom: pad_y + target_h,
                    },
                )
            }
        }
    }
}

fn is_dxgi_device_lost(hr: i32) -> bool {
    matches!(
        hr as u32,
        0x887A_0005 // DXGI_ERROR_DEVICE_REMOVED
        | 0x887A_0006 // DXGI_ERROR_DEVICE_HUNG
        | 0x887A_0007 // DXGI_ERROR_DEVICE_RESET
        | 0x887A_0020 // DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

impl DlwEngine {
    pub fn start(
        video_path: String,
        muted: bool,
        volume: u8,
        initial_custom: WallpaperCustomization,
        monitor_target: MonitorTarget,
    ) -> Result<Self> {
        if !Path::new(&video_path).is_file() {
            return Err(anyhow!("Video file not found: {video_path}"));
        }

        let (cmd_tx, cmd_rx) = unbounded::<DlwEngineCmd>();
        let (ready_tx, ready_rx) = unbounded::<Result<()>>();

        let worker = std::thread::Builder::new()
            .name("dlw-engine".into())
            .spawn(move || {
                let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                let mf_ok = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_ok() };
                if !mf_ok {
                    let _ = ready_tx.send(Err(anyhow!("MFStartup failed")));
                    if com_ok {
                        unsafe { CoUninitialize() };
                    }
                    return;
                }

                let (hwnd, mut width, mut height) =
                    match create_desktop_host_window("DlwEngineHost", monitor_target) {
                        Ok(h) => h,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            unsafe {
                                let _ = MFShutdown();
                                if com_ok {
                                    CoUninitialize();
                                }
                            }
                            return;
                        }
                    };

                let mut last_rect = resolve_target_rect(monitor_target);
                let can_play = Arc::new(AtomicBool::new(false));
                let has_error = Arc::new(AtomicBool::new(false));

                let mut cur_muted = muted;
                let mut cur_volume = volume;

                let init_pipeline = |cur_w: i32,
                                     cur_h: i32,
                                     p_muted: bool,
                                     p_volume: u8,
                                     p_speed: f32,
                                     resume_secs: Option<f64>|
                 -> Result<(
                    ID3D11Device,
                    ID3D11DeviceContext,
                    IDXGISwapChain1,
                    IMFMediaEngine,
                    Option<ColorGradePass>,
                )> {
                    can_play.store(false, Ordering::Release);
                    has_error.store(false, Ordering::Release);
                    unsafe {
                        // 1. Create hardware D3D11 device with Video + BGRA support
                        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
                        let mut device: Option<ID3D11Device> = None;
                        let mut device_ctx: Option<ID3D11DeviceContext> = None;
                        D3D11CreateDevice(
                            None,
                            D3D_DRIVER_TYPE_HARDWARE,
                            Default::default(),
                            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            Some(&feature_levels),
                            D3D11_SDK_VERSION,
                            Some(&mut device),
                            None,
                            Some(&mut device_ctx),
                        )?;
                        let device =
                            device.ok_or_else(|| anyhow!("D3D11CreateDevice returned null"))?;
                        let device_ctx = device_ctx
                            .ok_or_else(|| anyhow!("D3D11CreateDevice context null"))?;

                        // Required for Media Foundation multithreaded GPU video decode
                        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                            let _ = mt.SetMultithreadProtected(true);
                        }

                        // Compile lightweight VRAM color-grading pixel shader
                        let grade_pass = match ColorGradePass::new(&device) {
                            Ok(p) => Some(p),
                            Err(e) => {
                                log::warn!("ColorGradePass init failed (continuing without shader): {e}");
                                None
                            }
                        };

                        // 2. Bind D3D11 device to MF DXGI Device Manager (zero-copy VRAM sharing)
                        let mut reset_token = 0u32;
                        let mut dxgi_mgr: Option<IMFDXGIDeviceManager> = None;
                        MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_mgr)?;
                        let dxgi_mgr =
                            dxgi_mgr.ok_or_else(|| anyhow!("MFCreateDXGIDeviceManager null"))?;
                        dxgi_mgr.ResetDevice(&device, reset_token)?;

                        // 3. Create Flip-Discard DXGI SwapChain directly on the desktop host HWND
                        let dxgi_device: IDXGIDevice = device.cast()?;
                        // Keep GPU frame queue minimal (1) to minimize Shared GPU memory / system RAM on Intel UHD
                        if let Ok(dxgi_dev1) = dxgi_device.cast::<IDXGIDevice1>() {
                            let _ = dxgi_dev1.SetMaximumFrameLatency(1);
                        }
                        let adapter = dxgi_device.GetAdapter()?;
                        let factory: IDXGIFactory2 = adapter.GetParent()?;

                        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
                            Width: cur_w.max(1) as u32,
                            Height: cur_h.max(1) as u32,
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

                        let swap_chain = factory.CreateSwapChainForHwnd(
                            &device,
                            hwnd,
                            &sc_desc,
                            None,
                            None,
                        )?;

                        // 4. Create IMFMediaEngine bound to our DXGI Device Manager
                        let class_factory: IMFMediaEngineClassFactory = CoCreateInstance(
                            &CLSID_MFMediaEngineClassFactory,
                            None,
                            CLSCTX_INPROC_SERVER,
                        )?;

                        let mut attrs: Option<IMFAttributes> = None;
                        MFCreateAttributes(&mut attrs, 3)?;
                        let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes null"))?;

                        let cb: IMFMediaEngineNotify = MediaEngineCallback {
                            can_play: Arc::clone(&can_play),
                            has_error: Arc::clone(&has_error),
                        }
                        .into();

                        attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &cb)?;
                        attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &dxgi_mgr)?;
                        attrs.SetUINT32(
                            &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                            DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
                        )?;

                        let media_engine = class_factory.CreateInstance(0, &attrs)?;

                        let _ = media_engine.SetLoop(true);
                        let _ = media_engine.SetMuted(p_muted);
                        let _ = media_engine.SetVolume((p_volume as f64 / 100.0).clamp(0.0, 1.0));
                        let init_rate = p_speed.clamp(0.25, 2.0) as f64;
                        let _ = media_engine.SetDefaultPlaybackRate(init_rate);
                        let _ = media_engine.SetPlaybackRate(init_rate);

                        let url = path_to_file_url(&video_path);
                        media_engine.SetSource(&BSTR::from(&url))?;
                        let _ = media_engine.Load();
                        if let Some(secs) = resume_secs {
                            if secs.is_finite() && secs > 0.1 {
                                let _ = media_engine.SetCurrentTime(secs);
                            }
                        }
                        let _ = media_engine.Play();

                        // Briefly probe up to 1.8s so unsupported codecs (e.g. AV1 without MS extension)
                        // trigger an immediate fallback to the anti-FFmpeg software decoder!
                        let probe_start = Instant::now();
                        while probe_start.elapsed() < Duration::from_millis(1800) {
                            if can_play.load(Ordering::Acquire) {
                                break;
                            }
                            if has_error.load(Ordering::Acquire) {
                                let _ = media_engine.Shutdown();
                                return Err(anyhow!(
                                    "Windows Media Foundation could not decode this video codec"
                                ));
                            }
                            let mut msg = MSG::default();
                            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                            std::thread::sleep(Duration::from_millis(15));
                        }

                        Ok((device, device_ctx, swap_chain, media_engine, grade_pass))
                    }
                };

                let (
                    mut device,
                    mut device_ctx,
                    mut swap_chain,
                    mut media_engine,
                    mut grade_pass,
                ) = match init_pipeline(
                    width,
                    height,
                    cur_muted,
                    cur_volume,
                    initial_custom.playback_speed,
                    None,
                ) {
                        Ok(v) => {
                            let _ = ready_tx.send(Ok(()));
                            v
                        }
                        Err(e) => {
                            destroy_host_window(hwnd);
                            let _ = ready_tx.send(Err(anyhow!("DLW Engine init failed: {e}")));
                            unsafe {
                                let _ = MFShutdown();
                                if com_ok {
                                    CoUninitialize();
                                }
                            }
                            return;
                        }
                    };

                let mut custom = initial_custom;
                let mut paused = false;
                let mut occluded_paused = false;
                let mut mf_paused = false;
                let mut uncovered_since: Option<Instant> = None;
                let mut force_redraw = false;
                let mut vid_w = 0u32;
                let mut vid_h = 0u32;
                let mut logged_video_info = false;
                let mut last_resize_check = Instant::now();
                let mut last_frame_at = Instant::now();
                let mut last_recover_at = Instant::now();
                let mut last_device_rebuild_at = Instant::now() - Duration::from_secs(10);
                let mut transfer_failures: u32 = 0;
                let mut last_pts: Option<i64> = None;
                let mut power_saver_active = is_battery_or_power_saver();
                let mut last_power_check = Instant::now();
                let mut last_cover_check = Instant::now();
                let mut battery_frame_toggle = false;
                trim_process_memory();
                let border = MFARGB {
                    rgbBlue: 0,
                    rgbGreen: 0,
                    rgbRed: 0,
                    rgbAlpha: 255,
                };

                loop {
                    while let Ok(cmd) = cmd_rx.try_recv() {
                        match cmd {
                            DlwEngineCmd::SetPaused(p) => {
                                paused = p;
                                unsafe {
                                    if p {
                                        if !mf_paused {
                                            let _ = media_engine.Pause();
                                            mf_paused = true;
                                        }
                                        uncovered_since = None;
                                    } else if !occluded_paused {
                                        // Only resume if the monitor is NOT covered by a maximized/fullscreen window.
                                        // Prevents Pause/Play thrashing when a small window (e.g. Task Manager) is
                                        // foreground above a maximized browser.
                                        uncovered_since = None;
                                        if media_engine.IsEnded().as_bool() {
                                            let _ = media_engine.SetCurrentTime(0.0);
                                        }
                                        if mf_paused {
                                            let _ = media_engine.Play();
                                            mf_paused = false;
                                        }
                                        last_frame_at = Instant::now();
                                        last_recover_at = Instant::now();
                                    }
                                }
                            }
                            DlwEngineCmd::SetMuted(m) => {
                                cur_muted = m;
                                unsafe {
                                    let _ = media_engine.SetMuted(m);
                                }
                            }
                            DlwEngineCmd::SetVolume(vol) => {
                                cur_volume = vol;
                                unsafe {
                                    let _ =
                                        media_engine.SetVolume((vol as f64 / 100.0).clamp(0.0, 1.0));
                                }
                            }
                            DlwEngineCmd::UpdateCustom(c) => {
                                let was_grading = ColorGradePass::is_grading_active(&custom);
                                let old_speed = custom.playback_speed;
                                custom = c;
                                force_redraw = true;
                                if was_grading && !ColorGradePass::is_grading_active(&custom) {
                                    if let Some(ref mut gp) = grade_pass {
                                        gp.clear_stage();
                                    }
                                }
                                // Apply playback speed live on the Media Foundation presentation clock
                                // without requiring Stop -> Start!
                                if (custom.playback_speed - old_speed).abs() > 0.005 {
                                    let rate = custom.playback_speed.clamp(0.25, 2.0) as f64;
                                    unsafe {
                                        let cur = media_engine.GetCurrentTime();
                                        let _ = media_engine.SetDefaultPlaybackRate(rate);
                                        let res = media_engine.SetPlaybackRate(rate);
                                        if res.is_err()
                                            || (media_engine.GetPlaybackRate() - rate).abs() > 0.05
                                        {
                                            // Reload topology in-place at the same timestamp so MF applies the new rate
                                            let _ = media_engine.Load();
                                            let _ = media_engine.SetDefaultPlaybackRate(rate);
                                            let _ = media_engine.SetPlaybackRate(rate);
                                            if cur.is_finite() && cur > 0.0 {
                                                let _ = media_engine.SetCurrentTime(cur);
                                            }
                                        } else if cur.is_finite() && cur >= 0.0 {
                                            // Nudge presentation clock so new rate takes effect immediately
                                            let _ = media_engine.SetCurrentTime(cur);
                                        }
                                        if !paused {
                                            let _ = media_engine.Play();
                                            last_frame_at = Instant::now();
                                            last_recover_at = Instant::now();
                                        }
                                    }
                                }
                            }
                            DlwEngineCmd::Stop => {
                                unsafe {
                                    let _ = media_engine.Shutdown();
                                }
                                drop(grade_pass);
                                drop(media_engine);
                                drop(swap_chain);
                                drop(device_ctx);
                                drop(device);
                                destroy_host_window(hwnd);
                                unsafe {
                                    let _ = MFShutdown();
                                    if com_ok {
                                        CoUninitialize();
                                    }
                                }
                                return;
                            }
                        }
                    }

                    let mut display_changed = false;
                    unsafe {
                        let mut msg = MSG::default();
                        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                            if msg.message == WM_DISPLAYCHANGE {
                                display_changed = true;
                            }
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    // Auto-Resize & self-healing WorkerW re-attachment watchdog (handles Windows 11
                    // lock/unlock, sleep/wake, Explorer refresh, and display hotplug cleanly)
                    if display_changed || last_resize_check.elapsed() >= Duration::from_millis(2500) {
                        last_resize_check = Instant::now();
                        power_saver_active = is_battery_or_power_saver();
                        if ensure_desktop_host_attached(hwnd, monitor_target) && !paused && !occluded_paused {
                            force_redraw = true;
                        }
                        let new_rect = resolve_target_rect(monitor_target);
                        if new_rect != last_rect && new_rect.2 > 0 && new_rect.3 > 0 {
                            last_rect = resize_desktop_host_window(hwnd, monitor_target);
                            width = last_rect.2;
                            height = last_rect.3;
                            if let Some(ref mut gp) = grade_pass {
                                gp.clear_stage();
                            }
                            unsafe {
                                device_ctx.OMSetRenderTargets(Some(&[None]), None);
                                let _ = swap_chain.ResizeBuffers(
                                    0,
                                    width.max(1) as u32,
                                    height.max(1) as u32,
                                    DXGI_FORMAT_B8G8R8A8_UNORM,
                                    DXGI_SWAP_CHAIN_FLAG(0),
                                );
                            }
                            if !paused && !occluded_paused {
                                force_redraw = true;
                            }
                        }
                    }

                    if paused && !force_redraw {
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }

                    // Actively scan Z-order on this monitor for any maximized/fullscreen covering window
                    // (even when a small window like Task Manager is foreground above a maximized browser)
                    let cover_interval = if occluded_paused {
                        Duration::from_millis(500)
                    } else {
                        Duration::from_millis(350)
                    };
                    if !paused && last_cover_check.elapsed() >= cover_interval {
                        last_cover_check = Instant::now();
                        let covered = is_host_monitor_covered(hwnd);
                        if covered {
                            uncovered_since = None;
                            if !occluded_paused {
                                occluded_paused = true;
                                if !mf_paused {
                                    unsafe {
                                        let _ = media_engine.Pause();
                                    }
                                    mf_paused = true;
                                }
                            }
                        } else if occluded_paused {
                            let since = *uncovered_since.get_or_insert_with(Instant::now);
                            if since.elapsed() >= Duration::from_millis(250) {
                                occluded_paused = false;
                                uncovered_since = None;
                                if mf_paused {
                                    unsafe {
                                        let _ = media_engine.Play();
                                    }
                                    mf_paused = false;
                                }
                                last_frame_at = Instant::now();
                                last_recover_at = Instant::now();
                                force_redraw = true;
                            }
                        }
                    }

                    // If paused due to covering window or occlusion, sleep without decoding
                    if occluded_paused && !force_redraw {
                        std::thread::sleep(Duration::from_millis(200));
                        continue;
                    }

                    if last_power_check.elapsed() >= Duration::from_millis(2500) {
                        last_power_check = Instant::now();
                        power_saver_active = is_battery_or_power_saver();
                    }

                    unsafe {
                        let ready = can_play.load(Ordering::Acquire);
                        if vid_w == 0 && ready {
                            let _ = media_engine
                                .GetNativeVideoSize(Some(&mut vid_w), Some(&mut vid_h));
                            if !logged_video_info && vid_w > 0 {
                                logged_video_info = true;
                                log::info!(
                                    "DLW video ready: {}x{} | accel=DXVA/D3D11 zero-copy",
                                    vid_w,
                                    vid_h
                                );
                                trim_process_memory();
                            }
                            if !paused && !occluded_paused && media_engine.IsPaused().as_bool() {
                                let _ = media_engine.Play();
                            }
                        }

                        // Self-healing playback watchdog (only when not paused, with safe 4s cooldown
                        // and NO mid-stream SetCurrentTime seek that would cause 4K keyframe stutter)
                        if !paused && !occluded_paused && ready && last_recover_at.elapsed() >= Duration::from_secs(4) {
                            if media_engine.IsEnded().as_bool() {
                                last_recover_at = Instant::now();
                                last_frame_at = Instant::now();
                                let _ = media_engine.SetCurrentTime(0.0);
                                let _ = media_engine.Play();
                            } else if media_engine.IsPaused().as_bool()
                                || last_frame_at.elapsed() >= Duration::from_secs(3)
                            {
                                last_recover_at = Instant::now();
                                last_frame_at = Instant::now();
                                let _ = media_engine.Play();
                            }
                        }

                        // Zero-copy VRAM transfer: let Media Foundation's native PTS clock drive pacing
                        // (no manual sleep gate against native_frame_interval, which causes jitter/drops at 1.00x).
                        // Strictly check hr == S_OK (ignore S_FALSE!).
                        let tick_pts = if !paused && !occluded_paused {
                            let mut pts: i64 = 0;
                            let hr = (media_engine.vtable().OnVideoStreamTick)(
                                media_engine.as_raw(),
                                &mut pts,
                            );
                            if hr == S_OK {
                                Some(pts)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        let has_new_frame = tick_pts.is_some() && tick_pts != last_pts;
                        let is_high_fps = match (tick_pts, last_pts) {
                            (Some(cur), Some(prev)) => cur.saturating_sub(prev) < 250_000,
                            _ => false,
                        };
                        if has_new_frame && !force_redraw && power_saver_active && is_high_fps {
                            battery_frame_toggle = !battery_frame_toggle;
                            if battery_frame_toggle {
                                last_pts = tick_pts;
                                last_frame_at = Instant::now();
                                std::thread::sleep(Duration::from_millis(16));
                                continue;
                            }
                        }
                        if has_new_frame || force_redraw {
                            force_redraw = false;
                            let mut occluded = false;
                            let mut device_lost = has_error.load(Ordering::Acquire);
                            let mut frame_ok = false;
                            if let Ok(backbuffer) = swap_chain.GetBuffer::<ID3D11Texture2D>(0) {
                                let (src_rect, dst_rect) =
                                    compute_rects(custom.scaling, vid_w, vid_h, width, height);
                                let use_shader = ColorGradePass::is_grading_active(&custom)
                                    && grade_pass.is_some();

                                if use_shader {
                                    if let Some(ref mut gp) = grade_pass {
                                        if let Ok((stage_tex, stage_srv)) = gp.ensure_stage_texture(
                                            &device,
                                            width.max(1) as u32,
                                            height.max(1) as u32,
                                        ) {
                                            if media_engine
                                                .TransferVideoFrame(
                                                    &stage_tex,
                                                    Some(&src_rect),
                                                    &dst_rect,
                                                    Some(&border),
                                                )
                                                .is_ok()
                                            {
                                                if gp
                                                    .render_srv_to_backbuffer(
                                                        &device,
                                                        &device_ctx,
                                                        &stage_srv,
                                                        &backbuffer,
                                                        width.max(1) as u32,
                                                        height.max(1) as u32,
                                                        &custom,
                                                    )
                                                    .is_ok()
                                                {
                                                    let hr = swap_chain.Present(1, DXGI_PRESENT(0));
                                                    if is_dxgi_device_lost(hr.0) {
                                                        device_lost = true;
                                                    } else {
                                                        frame_ok = true;
                                                        occluded = hr.0 == 0x087A_0001u32 as i32;
                                                        if has_new_frame {
                                                            last_pts = tick_pts;
                                                            last_frame_at = Instant::now();
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else if media_engine
                                    .TransferVideoFrame(
                                        &backbuffer,
                                        Some(&src_rect),
                                        &dst_rect,
                                        Some(&border),
                                    )
                                    .is_ok()
                                {
                                    let hr = swap_chain.Present(1, DXGI_PRESENT(0));
                                    if is_dxgi_device_lost(hr.0) {
                                        device_lost = true;
                                    } else {
                                        frame_ok = true;
                                        occluded = hr.0 == 0x087A_0001u32 as i32;
                                        if has_new_frame {
                                            last_pts = tick_pts;
                                            last_frame_at = Instant::now();
                                        }
                                    }
                                }
                            } else if device.GetDeviceRemovedReason().is_err() {
                                device_lost = true;
                            }

                            if frame_ok {
                                transfer_failures = 0;
                            } else if !paused && has_new_frame {
                                transfer_failures = transfer_failures.saturating_add(1);
                                if transfer_failures >= 15 || device.GetDeviceRemovedReason().is_err() {
                                    device_lost = true;
                                }
                            }

                            // Automatic Dual-GPU / Optimus / TDR DXGI device-lost recovery
                            if device_lost
                                && last_device_rebuild_at.elapsed() >= Duration::from_secs(2)
                            {
                                last_device_rebuild_at = Instant::now();
                                transfer_failures = 0;
                                let resume_pos = {
                                    let t = media_engine.GetCurrentTime();
                                    if t.is_finite() && t > 0.1 {
                                        Some(t)
                                    } else {
                                        None
                                    }
                                };
                                log::warn!("DXGI device lost or MF reset detected; rebuilding D3D11/MediaEngine pipeline");
                                let _ = media_engine.Shutdown();
                                std::thread::sleep(Duration::from_millis(350));
                                let _ = ensure_desktop_host_attached(hwnd, monitor_target);
                                if let Ok((
                                    new_dev,
                                    new_ctx,
                                    new_sc,
                                    new_me,
                                    new_gp,
                                )) = init_pipeline(
                                    width,
                                    height,
                                    cur_muted,
                                    cur_volume,
                                    custom.playback_speed,
                                    resume_pos,
                                ) {
                                    grade_pass = new_gp;
                                    media_engine = new_me;
                                    swap_chain = new_sc;
                                    device_ctx = new_ctx;
                                    device = new_dev;
                                    vid_w = 0;
                                    vid_h = 0;
                                    last_pts = None;
                                    occluded_paused = false;
                                    uncovered_since = None;
                                    force_redraw = true;
                                    last_frame_at = Instant::now();
                                    last_recover_at = Instant::now();
                                    if paused {
                                        let _ = media_engine.Pause();
                                        mf_paused = true;
                                    } else {
                                        mf_paused = false;
                                    }
                                }
                                continue;
                            }
                            if occluded {
                                // Desktop is completely covered: pause MF decoding once without redundant calls
                                if !occluded_paused {
                                    occluded_paused = true;
                                    uncovered_since = None;
                                    if !mf_paused {
                                        let _ = media_engine.Pause();
                                        mf_paused = true;
                                    }
                                }
                                std::thread::sleep(Duration::from_millis(200));
                            }
                        } else {
                            std::thread::sleep(Duration::from_millis(16));
                        }
                    }
                }
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(8)) {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                worker: Some(worker),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow!("Timed out waiting for DLW Engine")),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.cmd_tx.send(DlwEngineCmd::SetPaused(paused));
    }

    pub fn set_muted(&self, muted: bool) {
        let _ = self.cmd_tx.send(DlwEngineCmd::SetMuted(muted));
    }

    pub fn set_volume(&self, volume: u8) {
        let _ = self.cmd_tx.send(DlwEngineCmd::SetVolume(volume));
    }

    pub fn update_customization(&self, custom: WallpaperCustomization) {
        let _ = self.cmd_tx.send(DlwEngineCmd::UpdateCustom(custom));
    }

    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(DlwEngineCmd::Stop);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DlwEngine {
    fn drop(&mut self) {
        self.stop();
    }
}
