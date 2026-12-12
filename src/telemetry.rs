use crate::model::SystemTelemetry;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

pub struct TelemetryHandle {
    pub data: Arc<Mutex<SystemTelemetry>>,
    pub enabled: Arc<AtomicBool>,
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

impl TelemetryHandle {
    pub fn spawn(initial_enabled: bool) -> Self {
        let data = Arc::new(Mutex::new(SystemTelemetry::default()));
        let enabled = Arc::new(AtomicBool::new(initial_enabled));

        let data_bg = Arc::clone(&data);
        let enabled_bg = Arc::clone(&enabled);

        std::thread::Builder::new()
            .name("dlw-telemetry".into())
            .spawn(move || {
                let mut prev_idle = 0u64;
                let mut prev_total = 0u64;

                loop {
                    if enabled_bg.load(Ordering::Relaxed) {
                        let mut cpu_pct = 0.0f32;
                        unsafe {
                            let mut idle = FILETIME::default();
                            let mut kernel = FILETIME::default();
                            let mut user = FILETIME::default();
                            if GetSystemTimes(
                                Some(&mut idle),
                                Some(&mut kernel),
                                Some(&mut user),
                            )
                            .is_ok()
                            {
                                let idle_u = filetime_to_u64(idle);
                                let total_u = filetime_to_u64(kernel) + filetime_to_u64(user);
                                if prev_total > 0 && total_u > prev_total {
                                    let d_idle = idle_u.saturating_sub(prev_idle) as f64;
                                    let d_total = (total_u - prev_total) as f64;
                                    cpu_pct = (((d_total - d_idle) / d_total) * 100.0)
                                        .clamp(0.0, 100.0)
                                        as f32;
                                }
                                prev_idle = idle_u;
                                prev_total = total_u;
                            }

                            let mut mem = MEMORYSTATUSEX {
                                dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
                                ..Default::default()
                            };
                            let (ram_pct, used_gb, total_gb) =
                                if GlobalMemoryStatusEx(&mut mem).is_ok() {
                                    let total = mem.ullTotalPhys as f64 / 1_073_741_824.0;
                                    let avail = mem.ullAvailPhys as f64 / 1_073_741_824.0;
                                    (
                                        mem.dwMemoryLoad as f32,
                                        (total - avail).max(0.0) as f32,
                                        total as f32,
                                    )
                                } else {
                                    (0.0, 0.0, 0.0)
                                };

                            if let Ok(mut t) = data_bg.lock() {
                                t.cpu_percent = cpu_pct;
                                t.ram_percent = ram_pct;
                                t.ram_used_gb = used_gb;
                                t.ram_total_gb = total_gb;
                            }
                        }
                    }

                    std::thread::sleep(Duration::from_secs(1));
                }
            })
            .ok();

        Self { data, enabled }
    }

    pub fn current(&self) -> SystemTelemetry {
        self.data.lock().map(|d| *d).unwrap_or_default()
    }

    pub fn set_enabled(&self, en: bool) {
        self.enabled.store(en, Ordering::Relaxed);
    }
}
