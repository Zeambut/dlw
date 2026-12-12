use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

static STARTED: AtomicBool = AtomicBool::new(false);
static AUDIO_LEVEL_BITS: AtomicU32 = AtomicU32::new(0);

/// Returns the current smoothed system audio energy in `0.0..=1.0` (lock-free).
pub fn current_audio_level() -> f32 {
    f32::from_bits(AUDIO_LEVEL_BITS.load(Ordering::Relaxed)).clamp(0.0, 1.0)
}

/// Ensures the background WASAPI loopback capture thread is running.
/// Safe to call repeatedly; spawns at most once per process.
pub fn ensure_started() {
    if STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    std::thread::Builder::new()
        .name("dlw-wasapi-loopback".into())
        .spawn(|| {
            loop {
                if let Err(e) = run_loopback_session() {
                    log::debug!("WASAPI loopback session ended ({e}); retrying in 2s...");
                }
                AUDIO_LEVEL_BITS.store(0.0f32.to_bits(), Ordering::Relaxed);
                std::thread::sleep(Duration::from_secs(2));
            }
        })
        .ok();
}

fn run_loopback_session() -> anyhow::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let result = (|| -> anyhow::Result<()> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;

            let mix_ptr: *mut WAVEFORMATEX = audio_client.GetMixFormat()?;
            if mix_ptr.is_null() {
                return Err(anyhow::anyhow!("GetMixFormat returned null"));
            }

            let wf = *mix_ptr;
            let channels = wf.nChannels.max(1) as usize;
            let bits_per_sample = wf.wBitsPerSample;
            let format_tag = wf.wFormatTag;

            // 50ms shared-mode loopback buffer (100ns units)
            let hns_buffer_duration: i64 = 500_000;
            let init_res = audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                hns_buffer_duration,
                0,
                mix_ptr,
                None,
            );
            CoTaskMemFree(Some(mix_ptr as *const std::ffi::c_void));
            init_res?;

            let capture: IAudioCaptureClient = audio_client.GetService()?;
            audio_client.Start()?;

            let mut smoothed = 0.0f32;
            let mut silent_ticks = 0u32;

            loop {
                std::thread::sleep(Duration::from_millis(16));

                let mut peak_rms = 0.0f32;
                let mut got_packet = false;

                loop {
                    let pkt_len = match capture.GetNextPacketSize() {
                        Ok(n) => n,
                        Err(_) => return Ok(()),
                    };
                    if pkt_len == 0 {
                        break;
                    }

                    let mut data_ptr: *mut u8 = std::ptr::null_mut();
                    let mut num_frames = 0u32;
                    let mut flags = 0u32;
                    if capture
                        .GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
                        .is_err()
                    {
                        return Ok(());
                    }

                    got_packet = true;
                    let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;
                    if !is_silent && !data_ptr.is_null() && num_frames > 0 {
                        let total_samples = (num_frames as usize) * channels;
                        let rms = if bits_per_sample == 32 && (format_tag == 3 || format_tag == 0xFFFE) {
                            let samples =
                                std::slice::from_raw_parts(data_ptr as *const f32, total_samples);
                            let mut sum_sq = 0.0f32;
                            for &s in samples {
                                if s.is_finite() {
                                    sum_sq += s * s;
                                }
                            }
                            (sum_sq / (total_samples.max(1) as f32)).sqrt()
                        } else if bits_per_sample == 16 {
                            let samples =
                                std::slice::from_raw_parts(data_ptr as *const i16, total_samples);
                            let mut sum_sq = 0.0f32;
                            for &s in samples {
                                let f = (s as f32) / 32768.0;
                                sum_sq += f * f;
                            }
                            (sum_sq / (total_samples.max(1) as f32)).sqrt()
                        } else {
                            0.0
                        };

                        // Boost typical music RMS (~0.1-0.35) into expressive 0.0..1.0 curve
                        let boosted = (rms * 3.2).clamp(0.0, 1.0);
                        if boosted > peak_rms {
                            peak_rms = boosted;
                        }
                    }

                    let _ = capture.ReleaseBuffer(num_frames);
                }

                if got_packet {
                    silent_ticks = 0;
                    // Fast attack, smooth release
                    let alpha = if peak_rms > smoothed { 0.45 } else { 0.16 };
                    smoothed = smoothed + (peak_rms - smoothed) * alpha;
                } else {
                    silent_ticks = silent_ticks.saturating_add(1);
                    smoothed *= 0.85;
                    if silent_ticks > 200 && smoothed < 0.001 {
                        smoothed = 0.0;
                    }
                }

                AUDIO_LEVEL_BITS.store(smoothed.to_bits(), Ordering::Relaxed);
            }
        })();

        CoUninitialize();
        result
    }
}
