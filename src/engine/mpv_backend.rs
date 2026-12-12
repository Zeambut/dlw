use crate::model::{MonitorTarget, ScalingMode, WallpaperCustomization};
use crate::windows_desktop::{create_desktop_host_window, destroy_host_window};
use anyhow::{anyhow, Result};
use crossbeam_channel::{unbounded, Sender};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

const MPV_PIPE_PATH: &str = r"\\.\pipe\dlw-mpv-ipc";

enum MpvCmd {
    SetPaused(bool),
    SetMuted(bool),
    SetVolume(u8),
    UpdateCustom(WallpaperCustomization),
    Stop,
}

pub struct MpvBackend {
    cmd_tx: Sender<MpvCmd>,
    worker: Option<JoinHandle<()>>,
}

/// Resolves mpv.exe from user config, alongside DLW.exe, or system PATH.
pub fn resolve_mpv_binary(configured: &str) -> Option<PathBuf> {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_file() {
            return Some(p);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("mpv.exe");
            if local.is_file() {
                return Some(local);
            }
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("mpv.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // Common Windows install locations (e.g. winget shinchiro.mpv, scoop, manual Program Files)
    let mut common_paths = vec![
        PathBuf::from(r"C:\Program Files\MPV Player\mpv.exe"),
        PathBuf::from(r"C:\Program Files\mpv\mpv.exe"),
        PathBuf::from(r"C:\Program Files (x86)\MPV Player\mpv.exe"),
    ];
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        common_paths.push(PathBuf::from(&local).join(r"Microsoft\WinGet\Links\mpv.exe"));
        common_paths.push(PathBuf::from(&local).join(r"Programs\mpv\mpv.exe"));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        common_paths.push(PathBuf::from(&profile).join(r"scoop\shims\mpv.exe"));
    }
    for candidate in common_paths {
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

fn send_mpv_ipc(json_line: &str) {
    if let Ok(mut pipe) = OpenOptions::new().write(true).open(MPV_PIPE_PATH) {
        let _ = pipe.write_all(json_line.as_bytes());
        let _ = pipe.write_all(b"\n");
        let _ = pipe.flush();
    }
}

fn apply_mpv_customization(c: &WallpaperCustomization) {
    let speed = c.playback_speed.clamp(0.25, 2.0);
    let bright = ((c.brightness - 1.0) * 100.0).clamp(-100.0, 100.0);
    let contrast = ((c.contrast - 1.0) * 100.0).clamp(-100.0, 100.0);
    let sat = ((c.saturation - 1.0) * 100.0).clamp(-100.0, 100.0);

    send_mpv_ipc(&format!(
        r#"{{"command": ["set_property", "speed", {speed:.2}]}}"#
    ));
    send_mpv_ipc(&format!(
        r#"{{"command": ["set_property", "brightness", {bright:.1}]}}"#
    ));
    send_mpv_ipc(&format!(
        r#"{{"command": ["set_property", "contrast", {contrast:.1}]}}"#
    ));
    send_mpv_ipc(&format!(
        r#"{{"command": ["set_property", "saturation", {sat:.1}]}}"#
    ));

    match c.scaling {
        ScalingMode::Fill => {
            send_mpv_ipc(r#"{"command": ["set_property", "keepaspect", true]}"#);
            send_mpv_ipc(r#"{"command": ["set_property", "panscan", 1.0]}"#);
        }
        ScalingMode::Fit => {
            send_mpv_ipc(r#"{"command": ["set_property", "keepaspect", true]}"#);
            send_mpv_ipc(r#"{"command": ["set_property", "panscan", 0.0]}"#);
        }
        ScalingMode::Stretch => {
            send_mpv_ipc(r#"{"command": ["set_property", "keepaspect", false]}"#);
            send_mpv_ipc(r#"{"command": ["set_property", "panscan", 0.0]}"#);
        }
    }
}

impl MpvBackend {
    pub fn start(
        mpv_bin: PathBuf,
        video_path: String,
        muted: bool,
        volume: u8,
        custom: WallpaperCustomization,
        monitor_target: MonitorTarget,
    ) -> Result<Self> {
        if !Path::new(&video_path).exists() && !video_path.starts_with("http") {
            return Err(anyhow!("Video file not found: {video_path}"));
        }

        let (cmd_tx, cmd_rx) = unbounded::<MpvCmd>();
        let (ready_tx, ready_rx) = unbounded::<Result<()>>();

        let worker = std::thread::Builder::new()
            .name("dlw-mpv-backend".into())
            .spawn(move || {
                let (hwnd, _w, _h) = match create_desktop_host_window("DlwMpvHost", monitor_target) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                let wid = hwnd.0 as isize;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                let mut cmd = Command::new(&mpv_bin);
                cmd.creation_flags(CREATE_NO_WINDOW)
                    .arg(format!("--wid={wid}"))
                    .arg("--loop-file=inf")
                    .arg("--no-osc")
                    .arg("--no-osd-bar")
                    .arg("--no-input-default-bindings")
                    .arg("--hwdec=auto-safe")
                    .arg("--keep-open=yes")
                    .arg(format!("--speed={:.2}", custom.playback_speed.clamp(0.25, 2.0)))
                    .arg(format!(
                        "--brightness={:.1}",
                        ((custom.brightness - 1.0) * 100.0).clamp(-100.0, 100.0)
                    ))
                    .arg(format!(
                        "--contrast={:.1}",
                        ((custom.contrast - 1.0) * 100.0).clamp(-100.0, 100.0)
                    ))
                    .arg(format!(
                        "--saturation={:.1}",
                        ((custom.saturation - 1.0) * 100.0).clamp(-100.0, 100.0)
                    ))
                    .arg(format!("--volume={volume}"))
                    .arg(if muted { "--mute=yes" } else { "--mute=no" })
                    .arg(format!("--input-ipc-server={MPV_PIPE_PATH}"))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());

                match custom.scaling {
                    ScalingMode::Fill => {
                        cmd.arg("--panscan=1.0");
                    }
                    ScalingMode::Fit => {
                        cmd.arg("--panscan=0.0");
                    }
                    ScalingMode::Stretch => {
                        cmd.arg("--keepaspect=no");
                    }
                }

                cmd.arg(&video_path);

                let mut child: Child = match cmd.spawn() {
                    Ok(c) => {
                        let _ = ready_tx.send(Ok(()));
                        c
                    }
                    Err(e) => {
                        destroy_host_window(hwnd);
                        let _ = ready_tx.send(Err(anyhow!("Failed to launch mpv: {e}")));
                        return;
                    }
                };

                loop {
                    while let Ok(c) = cmd_rx.try_recv() {
                        match c {
                            MpvCmd::SetPaused(paused) => {
                                let val = if paused { "true" } else { "false" };
                                send_mpv_ipc(&format!(
                                    r#"{{"command": ["set_property", "pause", {val}]}}"#
                                ));
                            }
                            MpvCmd::SetMuted(m) => {
                                let val = if m { "true" } else { "false" };
                                send_mpv_ipc(&format!(
                                    r#"{{"command": ["set_property", "mute", {val}]}}"#
                                ));
                            }
                            MpvCmd::SetVolume(vol) => {
                                send_mpv_ipc(&format!(
                                    r#"{{"command": ["set_property", "volume", {vol}]}}"#
                                ));
                            }
                            MpvCmd::UpdateCustom(custom) => {
                                apply_mpv_customization(&custom);
                            }
                            MpvCmd::Stop => {
                                send_mpv_ipc(r#"{"command": ["quit"]}"#);
                                let _ = child.kill();
                                let _ = child.wait();
                                destroy_host_window(hwnd);
                                return;
                            }
                        }
                    }

                    unsafe {
                        let mut msg = MSG::default();
                        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }

                    std::thread::sleep(Duration::from_millis(16));
                }

                let _ = child.kill();
                let _ = child.wait();
                destroy_host_window(hwnd);
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                cmd_tx,
                worker: Some(worker),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow!("Timed out waiting for mpv host initialization")),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.cmd_tx.send(MpvCmd::SetPaused(paused));
    }

    pub fn set_muted(&self, muted: bool) {
        let _ = self.cmd_tx.send(MpvCmd::SetMuted(muted));
    }

    pub fn set_volume(&self, volume: u8) {
        let _ = self.cmd_tx.send(MpvCmd::SetVolume(volume));
    }

    pub fn update_customization(&self, custom: WallpaperCustomization) {
        let _ = self.cmd_tx.send(MpvCmd::UpdateCustom(custom));
    }

    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(MpvCmd::Stop);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MpvBackend {
    fn drop(&mut self) {
        self.stop();
    }
}
